//! Card-id correlation tags and in-flight deduplication for anonymous machine acquisitions.
use super::*;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

fn short_hash(input: &str) -> String {
    let digest = format!("{:x}", sha2::Sha256::digest(input.as_bytes()));
    digest[..16].to_owned()
}

/// Deterministic tag for an acquire without an explicit `request_id`, matched by CLI card polling.
pub(super) fn anonymous_card_tag(class_id: Option<&str>, region: Option<&str>) -> String {
    format!(
        "a{}",
        short_hash(&format!(
            "anonymous\0{}\0{}",
            class_id.unwrap_or_default(),
            region.unwrap_or_default(),
        ))
    )
}

fn parsed_anonymous_request_tag(request_id: &str) -> Option<&str> {
    let rest = request_id.strip_prefix("machine-")?;
    let (tag, suffix) = rest.split_once('-')?;
    let tag_hex = tag.strip_prefix('a')?;
    (tag_hex.len() == 16
        && tag_hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        && suffix.len() == 32
        && suffix
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
    .then_some(tag)
}

/// Deterministic tag embedded in a machine-acquisition card id so concurrent callers match only
/// their own card. Anonymous kernel-generated ids carry their `a<16hex>` tag so retries keep the
/// exact same card id even across restarts.
pub(super) fn request_card_tag(request_id: &str) -> String {
    if let Some(tag) = parsed_anonymous_request_tag(request_id) {
        return tag.to_owned();
    }
    format!("r{}", short_hash(&format!("request\0{request_id}")))
}

/// Normalizes an acquire purpose to one line of at most 200 characters; blank is `None`.
pub(super) fn normalize_purpose(purpose: Option<&str>) -> Option<String> {
    purpose
        .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|text| !text.is_empty())
        .map(|text| match text.char_indices().nth(200) {
            Some((end, _)) => format!("{}…", &text[..end]),
            None => text,
        })
}

/// Identity of an anonymous acquire (`request_id: None`) for deduplicating against an already-open
/// matching pending owner card.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct AnonymousAcquireKey {
    pub(super) key: String,
    pub(super) room: String,
    pub(super) owner: String,
    pub(super) agent: Option<String>,
    pub(super) raw_class_id: Option<String>,
    pub(super) raw_region: Option<String>,
    pub(super) option_class_id: Option<String>,
    pub(super) option_region: Option<String>,
    pub(super) timeout_s: Option<u64>,
    pub(super) purpose: Option<String>,
    pub(super) logins: Option<Vec<crate::local::MachineLogin>>,
}

struct AnonymousAcquireEntry {
    request_id: String,
    service_request_id: String,
    in_flight: usize,
    card_id: Option<String>,
}

#[derive(Default)]
struct PendingAcquiresState {
    anonymous: BTreeMap<AnonymousAcquireKey, Vec<AnonymousAcquireEntry>>,
    card_tags: BTreeMap<String, (String, usize)>,
    purposes: BTreeMap<String, (String, usize)>,
    /// Latest open owner card id for each `service_request_id`, cleared once settled.
    cards: BTreeMap<String, String>,
}

#[derive(Default)]
pub(in crate::runtime::state) struct PendingAcquires {
    inner: Mutex<PendingAcquiresState>,
}

impl PendingAcquires {
    /// Reuses an existing open pending anonymous acquire matching `key`, or creates a fresh one.
    /// When `join_in_flight` is true (owner approval required), concurrent calls that race before
    /// the card is registered also share the same generated `request_id` so only one card opens.
    pub(super) fn acquire_or_join_anonymous(
        &self,
        runtime: KernelRuntimeState,
        key: AnonymousAcquireKey,
        daemon_id: &str,
        join_in_flight: bool,
    ) -> (String, String, AnonymousAcquireGuard) {
        let mut guard_state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let pending_interactions = &runtime.owned.pending_interactions;
        let entries = guard_state.anonymous.entry(key.clone()).or_default();
        entries.retain(|entry| match &entry.card_id {
            Some(card_id) => pending_interactions.write().contains_key(card_id),
            None => entry.in_flight > 0,
        });
        let matched_idx = entries
            .iter()
            .position(|entry| entry.card_id.is_some())
            .or_else(|| {
                join_in_flight
                    .then(|| entries.iter().position(|entry| entry.in_flight > 0))
                    .flatten()
            });
        let (request_id, service_request_id) = if let Some(index) = matched_idx {
            let entry = &mut entries[index];
            entry.in_flight += 1;
            (entry.request_id.clone(), entry.service_request_id.clone())
        } else {
            let tag = anonymous_card_tag(key.raw_class_id.as_deref(), key.raw_region.as_deref());
            let request_id = format!("machine-{tag}-{:032x}", rand::random::<u128>());
            let service_request_id = choice::service_request_id(daemon_id, &key.key, &request_id);
            entries.push(AnonymousAcquireEntry {
                request_id: request_id.clone(),
                service_request_id: service_request_id.clone(),
                in_flight: 1,
                card_id: None,
            });
            (request_id, service_request_id)
        };
        drop(guard_state);
        (
            request_id,
            service_request_id.clone(),
            AnonymousAcquireGuard {
                runtime,
                key,
                service_request_id,
            },
        )
    }

    /// Associates the opened owner card id with its request so repeated anonymous calls
    /// deduplicate and `machines.status { request_id }` locates the active card directly.
    pub(super) fn record_card(&self, service_request_id: &str, card_id: &str) {
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state
            .cards
            .insert(service_request_id.to_owned(), card_id.to_owned());
        for entries in state.anonymous.values_mut() {
            if let Some(entry) = entries
                .iter_mut()
                .find(|entry| entry.service_request_id == service_request_id)
            {
                entry.card_id = Some(card_id.to_owned());
                return;
            }
        }
    }

    pub(super) fn card_id(&self, service_request_id: &str) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .cards
            .get(service_request_id)
            .cloned()
    }

    pub(super) fn clear_card(&self, service_request_id: &str, card_id: &str) {
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state
            .cards
            .get(service_request_id)
            .is_some_and(|recorded| recorded == card_id)
        {
            state.cards.remove(service_request_id);
        }
    }

    fn release_anonymous(
        &self,
        key: &AnonymousAcquireKey,
        service_request_id: &str,
        card_is_open: impl Fn(&str) -> bool,
    ) {
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let remove_key = if let Some(entries) = state.anonymous.get_mut(key) {
            if let Some(entry) = entries
                .iter_mut()
                .find(|entry| entry.service_request_id == service_request_id)
            {
                entry.in_flight = entry.in_flight.saturating_sub(1);
            }
            entries.retain(|entry| match &entry.card_id {
                Some(card_id) => card_is_open(card_id),
                None => entry.in_flight > 0,
            });
            entries.is_empty()
        } else {
            false
        };
        if remove_key {
            state.anonymous.remove(key);
        }
    }

    pub(super) fn hold_card_tag(
        self: &Arc<Self>,
        service_request_id: &str,
        tag: String,
    ) -> RefCountedSlotGuard {
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state
            .card_tags
            .entry(service_request_id.to_owned())
            .and_modify(|(_, count)| *count += 1)
            .or_insert((tag, 1));
        RefCountedSlotGuard {
            store: Arc::clone(self),
            key: service_request_id.to_owned(),
            kind: SlotKind::CardTag,
        }
    }

    pub(super) fn card_tag(&self, service_request_id: &str) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .card_tags
            .get(service_request_id)
            .map(|(tag, _)| tag.clone())
    }

    pub(super) fn hold_purpose(
        self: &Arc<Self>,
        service_request_id: &str,
        purpose: Option<&str>,
    ) -> Option<RefCountedSlotGuard> {
        let purpose = normalize_purpose(purpose)?;
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state
            .purposes
            .entry(service_request_id.to_owned())
            .and_modify(|(_, count)| *count += 1)
            .or_insert((purpose, 1));
        Some(RefCountedSlotGuard {
            store: Arc::clone(self),
            key: service_request_id.to_owned(),
            kind: SlotKind::Purpose,
        })
    }

    pub(super) fn purpose(&self, service_request_id: &str) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .purposes
            .get(service_request_id)
            .map(|(purpose, _)| purpose.clone())
    }
}

pub(super) struct AnonymousAcquireGuard {
    runtime: KernelRuntimeState,
    key: AnonymousAcquireKey,
    service_request_id: String,
}

impl Drop for AnonymousAcquireGuard {
    fn drop(&mut self) {
        let pending = &self.runtime.owned.pending_interactions;
        self.runtime
            .owned
            .pending_machine_acquires
            .release_anonymous(&self.key, &self.service_request_id, |card_id| {
                pending.write().contains_key(card_id)
            });
    }
}

enum SlotKind {
    CardTag,
    Purpose,
}

pub(super) struct RefCountedSlotGuard {
    store: Arc<PendingAcquires>,
    key: String,
    kind: SlotKind,
}

impl Drop for RefCountedSlotGuard {
    fn drop(&mut self) {
        let mut state = self
            .store
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let map = match self.kind {
            SlotKind::CardTag => &mut state.card_tags,
            SlotKind::Purpose => &mut state.purposes,
        };
        if let Some((_, count)) = map.get_mut(&self.key) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                map.remove(&self.key);
            }
        }
    }
}

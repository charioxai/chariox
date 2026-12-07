//! Kernel-held confirmation input storage for paginated
//! `InspectAppConfirmationInput` reads on `app_view_confirmation` cards.
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// Exact kernel-held pretty JSON for a live `app_view_confirmation` card,
/// allowing read-only paginated inspection of payloads larger than the inline
/// 4,096-byte preview summary.
#[derive(Clone, Default)]
pub(crate) struct AppConfirmationInputStore {
    entries: Arc<Mutex<BTreeMap<String, StoredConfirmationInput>>>,
}

#[derive(Clone)]
pub(crate) struct StoredConfirmationInput {
    pub(crate) owner: String,
    pub(crate) session_id: String,
    pub(crate) bytes: Arc<String>,
}

pub(crate) struct ConfirmationInputGuard {
    store: AppConfirmationInputStore,
    interaction_id: String,
}

impl Drop for ConfirmationInputGuard {
    fn drop(&mut self) {
        self.store.remove(&self.interaction_id);
    }
}

pub(crate) struct ConfirmationInputPage {
    pub(crate) offset: u64,
    pub(crate) total_bytes: u64,
    pub(crate) chunk: String,
    pub(crate) next_offset: Option<u64>,
}

const DEFAULT_PAGE_LIMIT: usize = 16_384;
const MAX_PAGE_LIMIT: usize = 65_536;

impl AppConfirmationInputStore {
    pub(crate) fn insert(
        &self,
        interaction_id: String,
        owner: String,
        session_id: String,
        pretty_json: String,
    ) -> ConfirmationInputGuard {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                interaction_id.clone(),
                StoredConfirmationInput {
                    owner,
                    session_id,
                    bytes: Arc::new(pretty_json),
                },
            );
        ConfirmationInputGuard {
            store: self.clone(),
            interaction_id,
        }
    }

    pub(crate) fn remove(&self, interaction_id: &str) {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(interaction_id);
    }

    pub(crate) fn get(&self, interaction_id: &str) -> Option<StoredConfirmationInput> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(interaction_id)
            .cloned()
    }

    pub(crate) fn read_page(
        text: &str,
        requested_offset: u64,
        requested_limit: Option<u32>,
    ) -> ConfirmationInputPage {
        let total = text.len();
        let limit = requested_limit
            .map(|value| (value as usize).clamp(1, MAX_PAGE_LIMIT))
            .unwrap_or(DEFAULT_PAGE_LIMIT);
        let mut start = (requested_offset as usize).min(total);
        while start < total && !text.is_char_boundary(start) {
            start += 1;
        }
        let mut end = start.saturating_add(limit).min(total);
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == start && start < total {
            end = start + text[start..].chars().next().map_or(0, char::len_utf8);
        }
        let chunk = text[start..end].to_owned();
        let next_offset = (end < total).then_some(end as u64);
        ConfirmationInputPage {
            offset: start as u64,
            total_bytes: total as u64,
            chunk,
            next_offset,
        }
    }
}

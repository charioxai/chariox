//! A device the person signed in with their phone, and a phone that may now do so, are told once in
//! the Inbox of every machine of the person. The connected service keeps what was not yet dismissed;
//! its check-in answer carries a mark that changes with it, so a machine reads the notices only when
//! the mark differs from the last one it read.
use super::*;
use crate::config::PersistedCloudRelayProfile;
use crate::durable_state::{PHONE_SIGN_IN_NOTICE_PREFIX, RETENTION_MS};
use crate::runtime::cloud_api_client::{
    clear_phone_sign_in_notice, end_phone_sign_in, read_phone_sign_in_notices, PhoneSignInNotice,
};

const SIGNED_IN: &str = "signed_in";
const PHONE_ALLOWED: &str = "phone_allowed";

/// The mark of the notices this machine read last; `None` until its first check-in.
pub(crate) type NoticesRead = Arc<tokio::sync::Mutex<Option<Option<String>>>>;

/// What one read of the open notices changes in the Inbox.
#[derive(Debug, PartialEq)]
struct Plan {
    raise: Vec<StoredNotice>,
    clear: Vec<String>,
}

/// The same card on every machine, so a client shows it once. A phone that is allowed again is a
/// new card.
fn card_id(kind: &str, id: &str, at_ms: u64) -> String {
    format!("{PHONE_SIGN_IN_NOTICE_PREFIX}{kind}:{at_ms}:{id}")
}

/// Kind and id of the notice a card tells, as the connected service names it.
fn told_by(card_id: &str) -> Option<(&'static str, &str)> {
    let mut parts = card_id
        .strip_prefix(PHONE_SIGN_IN_NOTICE_PREFIX)?
        .splitn(3, ':');
    let kind = [SIGNED_IN, PHONE_ALLOWED]
        .into_iter()
        .find(|kind| parts.clone().next() == Some(*kind))?;
    Some((kind, parts.nth(2)?))
}

fn worded(key: &str) -> Option<&'static str> {
    let copy = crate::session::runtime_card_copy(cloud_machine::CARD_TYPE, key);
    if copy.is_none() {
        tracing::error!(
            card_type = cloud_machine::CARD_TYPE,
            key,
            "card refused: unregistered wording"
        );
    }
    copy
}

/// "Sign out" on the card of a device that was signed in.
pub(super) fn action(notice: &StoredNotice) -> Option<PersonInboxNoticeAction> {
    if !notice.is_phone_sign_in() || told_by(&notice.card_id)?.0 != SIGNED_IN {
        return None;
    }
    Some(PersonInboxNoticeAction::SignOutDevice {
        label: worded("phone_sign_out_label")?.to_owned(),
    })
}

fn at_ms(at: &str) -> Option<u64> {
    let at = chrono::DateTime::parse_from_rfc3339(at).ok()?;
    u64::try_from(at.timestamp_millis()).ok()
}

/// The card of one notice: its id, when it happened, title and body.
fn card(notice: &PhoneSignInNotice) -> Option<(String, u64, String, String)> {
    let line = cloud_machine::one_line;
    Some(match notice {
        PhoneSignInNotice::SignedIn {
            id,
            device,
            place,
            phone_name,
            signed_in_at,
        } => {
            let at = at_ms(signed_in_at)?;
            let place = match place {
                Some(place) => line(place),
                None => worded("phone_sign_in_place_unknown")?.to_owned(),
            };
            (
                card_id(SIGNED_IN, id, at),
                at,
                worded("phone_signed_in_title")?
                    .replace("{phone}", &line(phone_name))
                    .replace("{device}", &line(device)),
                worded("phone_signed_in_body")?.replace("{place}", &place),
            )
        }
        PhoneSignInNotice::PhoneAllowed {
            id,
            phone_name,
            allowed_at,
        } => {
            let at = at_ms(allowed_at)?;
            (
                card_id(PHONE_ALLOWED, id, at),
                at,
                worded("phone_may_sign_in_title")?.replace("{phone}", &line(phone_name)),
                worded("phone_may_sign_in_body")?.to_owned(),
            )
        }
    })
}

/// What to raise and clear for the open `notices`, given the cards already in the Inbox. A card
/// the person read or dismissed here is not raised again.
fn plan(
    owner_user_id: &str,
    notices: &[PhoneSignInNotice],
    existing_card_ids: &BTreeSet<String>,
    now_ms: u64,
) -> Plan {
    let mut wanted = BTreeSet::new();
    let mut raise = Vec::new();
    for (id, at, title, body) in notices.iter().filter_map(card) {
        if now_ms.saturating_sub(at) > RETENTION_MS {
            continue;
        }
        wanted.insert(id.clone());
        if existing_card_ids.contains(&id) {
            continue;
        }
        raise.push(StoredNotice {
            agent_id: id.clone(),
            card_id: id,
            owner_user_id: owner_user_id.to_owned(),
            session_id: String::new(),
            title,
            body: Some(body),
            link: None,
            priority: PersonInboxPriority::High,
            created_at_ms: at,
            read: false,
            seen_at_ms: None,
            folded: 0,
        });
    }
    let clear = existing_card_ids.difference(&wanted).cloned().collect();
    Plan { raise, clear }
}

/// The notice as an agent leaves it: read, and saying who dismissed or snoozed it. None when the
/// change takes nothing away. A later agent's word replaces the earlier one.
fn set_aside(notice: &StoredNotice, change: &InboxCardChange, agent: &str) -> Option<StoredNotice> {
    let key = match change {
        InboxCardChange::Dismiss {} => "phone_sign_in_dismissed_by",
        InboxCardChange::Snooze { until_ms: Some(_) } => "phone_sign_in_snoozed_by",
        _ => return None,
    };
    let told = notice.body.as_deref()?.lines().next()?;
    let by = worded(key)?.replace("{agent}", &cloud_machine::one_line(agent));
    Some(StoredNotice {
        body: Some(format!("{told}\n{by}")),
        read: true,
        ..notice.clone()
    })
}

/// Reads, snoozes, dismisses or signs out what the cards tell. Signing out waits until the
/// connected service confirms it; a card that has no device to sign out refuses.
pub(crate) async fn set_inbox_card_state(
    runtime_state: &KernelRuntimeState,
    mut request: SetInboxCardStateRequest,
    caller: &KernelCaller,
) -> Result<LocalDaemonResponse, DaemonError> {
    if request.change == (InboxCardChange::SignOut {}) {
        return sign_out(runtime_state, request, caller).await;
    }
    // The notice about a new device is for the person at a device that was there before: the device
    // it tells about cannot take it away or say it was read.
    if caller.let_in_by_phone() {
        let asked = request.card_ids.len();
        request
            .card_ids
            .retain(|card_id| told_by(card_id).is_none());
        let only_these = asked > 0 && request.card_ids.is_empty();
        // Looking at the Inbox marks what is in it. Only a wish to take the notice away is refused.
        if only_these
            && matches!(
                request.change,
                InboxCardChange::Dismiss {} | InboxCardChange::Snooze { .. }
            )
        {
            return Err(refused(
                "This notice stays until the person dismisses it on a device that was signed in before, or on their phone.",
            ));
        }
    } else if caller.is_agent() {
        return set_state_for_agent(runtime_state, request, caller);
    }
    let told = match request.change {
        InboxCardChange::Dismiss {} => OwnedInbox::read(runtime_state, caller, unix_epoch_ms())?
            .phone_sign_ins(&request.card_ids),
        _ => Vec::new(),
    };
    let answer = execute_set_inbox_card_state(runtime_state, request, caller)?;
    if !told.is_empty() {
        let runtime_state = runtime_state.clone();
        tokio::spawn(async move {
            if let Err(error) = runtime_state.clear_told_phone_sign_ins(told).await {
                crate::logging::warn_with_fields(
                    "cloud.phone_sign_in_notices",
                    "the notice was dismissed here and stays on the person's other machines until the next check-in",
                    serde_json::json!({ "error": error.to_string() }),
                );
                // The next check-in reads the notices again and settles what was dismissed here.
                *runtime_state.phone_sign_in_notices_read.lock().await = None;
            }
        });
    }
    Ok(answer)
}

/// An agent of the person may dismiss and snooze these notices too. The person still finds them in
/// the list, with the agent's name, and the connected service keeps telling them: only the person
/// takes one away for good. What an agent reads stays unread.
fn set_state_for_agent(
    runtime_state: &KernelRuntimeState,
    mut request: SetInboxCardStateRequest,
    caller: &KernelCaller,
) -> Result<LocalDaemonResponse, DaemonError> {
    let inbox = OwnedInbox::read(runtime_state, caller, unix_epoch_ms())?;
    let (notices, rest): (Vec<_>, Vec<_>) = request
        .card_ids
        .into_iter()
        .partition(|id| told_by(id).is_some() && inbox.card_owner(id).is_some());
    request.card_ids = rest;
    let change = request.change.clone();
    let answer = execute_set_inbox_card_state(runtime_state, request, caller)?;
    let agent = match runtime_state.agent_named(caller) {
        Some(agent) => agent,
        None => worded("phone_sign_in_agent_unknown")
            .unwrap_or_default()
            .to_owned(),
    };
    let changed: Vec<_> = inbox
        .state
        .notices
        .iter()
        .filter(|notice| notices.contains(&notice.card_id))
        .filter_map(|notice| set_aside(notice, &change, &agent))
        .collect();
    if changed.is_empty() {
        return Ok(answer);
    }
    for notice in changed {
        runtime_state
            .durable_state_store()
            .replace_person_notice(notice)?;
    }
    runtime_state.record_person_inbox_change();
    execute_person_inbox_request(runtime_state, caller)
}

/// A card can have left this machine when the device was signed out on another one. The connected
/// service ends a sign-in once and says yes again, so the person hears that the device is out.
async fn sign_out(
    runtime_state: &KernelRuntimeState,
    mut request: SetInboxCardStateRequest,
    caller: &KernelCaller,
) -> Result<LocalDaemonResponse, DaemonError> {
    let told: Vec<_> = request.card_ids.iter().map(|id| told_by(id)).collect();
    let Some(sign_ins) = told
        .into_iter()
        .map(|told| told.filter(|(kind, _)| *kind == SIGNED_IN))
        .map(|told| told.map(|(_, id)| id.to_owned()))
        .collect::<Option<Vec<_>>>()
    else {
        return Err(refused(
            "Only a card about a device you signed in with your phone can sign it out.",
        ));
    };
    let owner = |user: &str| runtime_state.provider_account_authority_owner_user_id(user);
    if owner(&caller_user_id(caller)) != owner(&runtime_state.kernel_owner_user_id()) {
        return Err(refused("Only the owner of this machine can sign it out."));
    }
    let inbox = OwnedInbox::read(runtime_state, caller, unix_epoch_ms())?;
    let profile = runtime_state.linked_profile().await?;
    for id in sign_ins {
        end_phone_sign_in(profile.clone(), id).await?;
    }
    request
        .card_ids
        .retain(|card_id| inbox.card_owner(card_id).is_some());
    execute_set_inbox_card_state(runtime_state, request, caller)
}

fn told_or_logged(told: Result<(), DaemonError>) -> bool {
    if let Err(error) = &told {
        crate::logging::warn_with_fields(
            "cloud.phone_sign_in_notices",
            "could not read which devices were signed in with a phone; trying again at the next check-in",
            serde_json::json!({ "error": error.to_string() }),
        );
    }
    told.is_ok()
}

impl OwnedInbox {
    /// What those of these cards that are the caller's own and tell of a phone sign-in tell.
    fn phone_sign_ins(&self, card_ids: &[String]) -> Vec<(&'static str, String)> {
        card_ids
            .iter()
            .filter(|card_id| self.card_owner(card_id).is_some())
            .filter_map(|card_id| told_by(card_id))
            .map(|(kind, id)| (kind, id.to_owned()))
            .collect()
    }
}

impl KernelRuntimeState {
    async fn linked_profile(&self) -> Result<PersistedCloudRelayProfile, DaemonError> {
        let config = self.config_snapshot().await;
        crate::runtime::cloud_relay_control::active_cloud_profile(&config)
            .cloned()
            .ok_or_else(|| refused("This machine is not linked to your account any more. Sign the device out in Settings, Machines."))
    }

    async fn clear_told_phone_sign_ins(
        &self,
        told: Vec<(&'static str, String)>,
    ) -> Result<(), DaemonError> {
        let profile = self.linked_profile().await?;
        for (kind, id) in told {
            clear_phone_sign_in_notice(profile.clone(), kind, id).await?;
        }
        Ok(())
    }

    /// This machine checked in and was told `mark`; none means nothing is open. The same mark as
    /// last time asks the connected service nothing. A read that fails is tried at the next check-in.
    pub(crate) fn phone_sign_in_notices_marked(
        &self,
        profile: &PersistedCloudRelayProfile,
        mark: Option<String>,
    ) {
        // Held by a read that is still running: the next check-in compares again.
        let Ok(mut last) = self.phone_sign_in_notices_read.clone().try_lock_owned() else {
            return;
        };
        if last.as_ref() == Some(&mark) {
            return;
        }
        let (runtime_state, profile) = (self.clone(), profile.clone());
        tokio::spawn(async move {
            let told = match &mark {
                Some(_) => runtime_state.tell_phone_sign_ins(profile).await,
                None => runtime_state.reconcile_phone_sign_ins(&[]),
            };
            *last = told_or_logged(told).then_some(mark);
        });
    }

    /// The person changed something about them on this phone. The next check-in compares anew.
    pub(crate) fn phone_sign_in_notices_changed(&self, profile: &PersistedCloudRelayProfile) {
        let (runtime_state, profile) = (self.clone(), profile.clone());
        tokio::spawn(async move {
            let mut last = runtime_state.phone_sign_in_notices_read.lock().await;
            *last = None;
            told_or_logged(runtime_state.tell_phone_sign_ins(profile).await);
        });
    }

    async fn tell_phone_sign_ins(
        &self,
        profile: PersistedCloudRelayProfile,
    ) -> Result<(), DaemonError> {
        let notices = read_phone_sign_in_notices(profile).await?;
        self.reconcile_phone_sign_ins(&notices)?;
        self.clear_told_phone_sign_ins(self.dismissed_phone_sign_ins(&notices)?)
            .await
    }

    /// What the person dismissed here and the connected service still tells: it did not hear of it.
    fn dismissed_phone_sign_ins(
        &self,
        notices: &[PhoneSignInNotice],
    ) -> Result<Vec<(&'static str, String)>, DaemonError> {
        let owner = self.provider_account_authority_owner_user_id(&self.kernel_owner_user_id());
        let now = unix_epoch_ms();
        let store = self.durable_state_store();
        let shown: BTreeSet<_> = store
            .person_inbox_state(&owner, now)?
            .notices
            .into_iter()
            .map(|notice| notice.card_id)
            .collect();
        let kept: BTreeSet<_> = store
            .person_inbox_all_notices(&owner, now)?
            .into_iter()
            .map(|notice| notice.card_id)
            .collect();
        Ok(notices
            .iter()
            .filter_map(card)
            .map(|(card_id, ..)| card_id)
            .filter(|card_id| kept.contains(card_id) && !shown.contains(card_id))
            .filter_map(|card_id| told_by(&card_id).map(|(kind, id)| (kind, id.to_owned())))
            .collect())
    }

    fn reconcile_phone_sign_ins(&self, notices: &[PhoneSignInNotice]) -> Result<(), DaemonError> {
        let owner = self.provider_account_authority_owner_user_id(&self.kernel_owner_user_id());
        let now = unix_epoch_ms();
        let store = self.durable_state_store();
        let existing = store
            .person_inbox_all_notices(&owner, now)?
            .into_iter()
            .filter(StoredNotice::is_phone_sign_in)
            .map(|notice| notice.card_id)
            .collect::<BTreeSet<_>>();
        let plan = plan(&owner, notices, &existing, now);
        if plan.raise.is_empty() && plan.clear.is_empty() {
            return Ok(());
        }
        for card_id in &plan.clear {
            store.remove_person_notice(&owner, card_id)?;
        }
        for notice in plan.raise {
            store.replace_person_notice(notice)?;
        }
        self.record_person_inbox_change();
        Ok(())
    }
}

#[cfg(test)]
#[path = "phone_sign_in_tests.rs"]
mod tests;

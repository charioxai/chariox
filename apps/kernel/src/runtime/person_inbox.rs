//! The person's Inbox on this kernel (docs/NOTIFICATION_CENTER_PLAN.md section 4): every card
//! for the owner, from every Room they own here. A needs-you card is the Room's pending
//! interaction itself, so it closes everywhere when it is answered anywhere; a notice is what an
//! agent sent with `chariox.notify_person` or a kernel alert about a refused workflow start.
//! A workflow card is a run of a workflow the person answers for that is held on a decision; a
//! failed run is status on its workflow row and a subscription that stopped delivering is status on
//! its row, never cards. Read, snooze and mute follow the person to every client.
use crate::durable_state::{PersonInboxState, StoredNotice, WORKFLOW_RELINK_ORIGIN};
use crate::error::DaemonError;
use crate::local::{
    InboxCardChange, LocalDaemonResponse, PersonInboxCard, PersonInboxCardBody, PersonInboxNotice,
    PersonInboxNoticeOrigin, PersonInboxPriority, SetInboxCardStateRequest, SetInboxMuteRequest,
};
use crate::runtime::command::{caller_user_id, KernelCaller};
use crate::runtime::state::calls_runtime::CALL_CARD_TYPE;
use crate::runtime::state::KernelRuntimeState;
use crate::session::{unix_epoch_ms, RuntimeSession, DEFAULT_LOCAL_USER_ID};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) mod cloud_machine;
#[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
mod device;
pub(crate) mod kernel_presence;
mod provider_account;
mod sms;

/// What an agent sends with `chariox.notify_person`.
pub(crate) struct PersonNotice {
    pub(crate) title: String,
    pub(crate) body: Option<String>,
    pub(crate) link: Option<String>,
    pub(crate) priority: PersonInboxPriority,
}

pub(crate) fn execute_person_inbox_request(
    runtime_state: &KernelRuntimeState,
    caller: &KernelCaller,
) -> Result<LocalDaemonResponse, DaemonError> {
    let inbox = OwnedInbox::read(runtime_state, caller, unix_epoch_ms())?;
    Ok(inbox.response())
}

/// Privacy-safe notification counts for the device lock screen (row 1156).
/// Returns only category + count + optional latest timestamp; never includes sender names,
/// message text, phone numbers, room names, or agent details.
pub(crate) fn lock_notification_summaries(
    runtime_state: &KernelRuntimeState,
    caller: &KernelCaller,
    locked_since_ms: Option<u64>,
) -> Vec<crate::local::LockNotificationSummary> {
    use crate::local::{CallEndReason, CallState, LockNotificationKind, LockNotificationSummary};

    let now = unix_epoch_ms();
    let owner = caller_user_id(caller);
    let mut summaries = Vec::new();

    let inbox = OwnedInbox::read(runtime_state, caller, now).ok();

    let sms_unread = runtime_state
        .durable_state_store()
        .sms_unread_count(&owner)
        .unwrap_or(0);
    if sms_unread > 0 {
        let latest_sms_ms = inbox.as_ref().and_then(|owned| {
            owned
                .state
                .notices
                .iter()
                .filter(|notice| sms::is_sms_notice(notice) && !notice.read)
                .map(|notice| notice.created_at_ms)
                .max()
        });
        summaries.push(LockNotificationSummary {
            kind: LockNotificationKind::Messages,
            count: sms_unread,
            latest_at_ms: latest_sms_ms,
        });
    }

    if let Ok(history) = runtime_state.durable_state_store().call_history(None, 32) {
        let mut missed_count = 0u32;
        let mut latest_missed_ms = None::<u64>;
        for call in history {
            if !matches!(
                call.state,
                CallState::Ended {
                    reason: CallEndReason::Missed
                }
            ) {
                continue;
            }
            let event_ms = call.ended_at_ms.unwrap_or(call.started_at_ms);
            if locked_since_ms.is_some_and(|since| event_ms < since) {
                continue;
            }
            missed_count = missed_count.saturating_add(1);
            latest_missed_ms = Some(latest_missed_ms.map_or(event_ms, |prev| prev.max(event_ms)));
        }
        if missed_count > 0 {
            summaries.push(LockNotificationSummary {
                kind: LockNotificationKind::MissedCalls,
                count: missed_count,
                latest_at_ms: latest_missed_ms,
            });
        }
    }

    if let Some(owned) = inbox {
        let is_snoozed = |card_id: &str| {
            owned
                .state
                .snoozes
                .get(card_id)
                .is_some_and(|until| *until > now)
        };
        let mut other_count = 0u32;
        let mut latest_other_ms = None::<u64>;

        for session in &owned.sessions {
            for interaction in session.named_active_interactions() {
                if crate::session::runtime_card_class(interaction.card_type()).is_none()
                    || !interaction_agent_is_live(session, &interaction)
                    || interaction.card_type() == CALL_CARD_TYPE
                    || is_snoozed(interaction.id())
                {
                    continue;
                }
                other_count = other_count.saturating_add(1);
                let ts = interaction.requested_at_ms();
                latest_other_ms = Some(latest_other_ms.map_or(ts, |prev| prev.max(ts)));
            }
        }
        for (_, _, interaction) in &owned.kernel_wide {
            if interaction.card_type() == CALL_CARD_TYPE || is_snoozed(interaction.id()) {
                continue;
            }
            other_count = other_count.saturating_add(1);
            let ts = interaction.requested_at_ms();
            latest_other_ms = Some(latest_other_ms.map_or(ts, |prev| prev.max(ts)));
        }
        for notice in &owned.state.notices {
            if notice.read
                || sms::is_sms_notice(notice)
                || notice_card_type(notice).is_none()
                || is_snoozed(&notice.card_id)
            {
                continue;
            }
            other_count = other_count.saturating_add(1);
            latest_other_ms = Some(
                latest_other_ms.map_or(notice.created_at_ms, |prev| prev.max(notice.created_at_ms)),
            );
        }

        if other_count > 0 {
            summaries.push(LockNotificationSummary {
                kind: LockNotificationKind::Notifications,
                count: other_count,
                latest_at_ms: latest_other_ms,
            });
        }
    }

    summaries
}

/// Filtered `PersonInbox` projection served to the device's own screen while locked:
/// carries ONLY active `incoming_call` cards (with `answer`, `decline`, and `agent_answers`
/// choices, stripping any other card or notice) so incoming calls can render full-screen over
/// the lock screen without exposing private notifications.
pub(crate) fn locked_incoming_call_inbox_response(
    runtime_state: &KernelRuntimeState,
    caller: &KernelCaller,
) -> Result<LocalDaemonResponse, DaemonError> {
    let inbox = OwnedInbox::read(runtime_state, caller, unix_epoch_ms())?;
    let cards = inbox
        .kernel_wide
        .into_iter()
        .filter(|(_, _, interaction)| interaction.card_type() == CALL_CARD_TYPE)
        .map(|(session_id, _, mut interaction)| {
            interaction.retain_choices(|choice| {
                matches!(choice.id(), "answer" | "decline" | "agent_answers")
            });
            let card_id = interaction.id().to_owned();
            PersonInboxCard {
                card_id,
                session_id,
                snoozed_until_ms: None,
                body: PersonInboxCardBody::NeedsYou {
                    interaction: Box::new(interaction),
                },
            }
        })
        .collect();
    Ok(LocalDaemonResponse::PersonInbox {
        cards,
        mutes: Vec::new(),
    })
}

pub(crate) fn execute_set_inbox_card_state(
    runtime_state: &KernelRuntimeState,
    request: SetInboxCardStateRequest,
    caller: &KernelCaller,
) -> Result<LocalDaemonResponse, DaemonError> {
    let now = unix_epoch_ms();
    let inbox = OwnedInbox::read(runtime_state, caller, now)?;
    if let InboxCardChange::Snooze {
        until_ms: Some(until),
    } = request.change
    {
        if until <= now {
            return Err(refused("A snooze ends in the future. Pick a later time."));
        }
    }
    let mut by_owner = BTreeMap::<String, Vec<String>>::new();
    let mut dismiss_interactions = Vec::<(String, String)>::new();
    for card_id in request.card_ids {
        let owner = match (inbox.card_owner(&card_id), &request.change) {
            (Some((owner, CardKind::Notice)), _) => owner,
            (Some((owner, CardKind::NeedsYou { .. })), InboxCardChange::Snooze { .. }) => owner,
            (Some((_, CardKind::NeedsYou { .. })), InboxCardChange::Read { .. }) => {
                return Err(refused(
                    "A needs-you card is not marked read: it leaves when it is answered.",
                ))
            }
            (
                Some((
                    _,
                    CardKind::NeedsYou {
                        session_id,
                        has_choices: false,
                    },
                )),
                InboxCardChange::Dismiss {},
            ) => {
                dismiss_interactions.push((session_id, card_id));
                continue;
            }
            (Some((_, CardKind::NeedsYou { .. })), InboxCardChange::Dismiss {}) => {
                return Err(refused(
                    "A needs-you card leaves when it is answered or dismissed in its decision.",
                ))
            }
            (None, _) => {
                return Err(refused(format!(
                    "No card {card_id} in your Inbox. Read the Inbox again and pick a card from it."
                )))
            }
        };
        by_owner.entry(owner).or_default().push(card_id);
    }
    for (session_id, interaction_id) in dismiss_interactions {
        runtime_state.dismiss_choiceless_interaction(&session_id, &interaction_id, caller)?;
    }
    let store = runtime_state.durable_state_store();
    for (owner, card_ids) in by_owner {
        store.set_person_inbox_card_state(&owner, card_ids, request.change.clone(), now)?;
    }
    runtime_state.record_person_inbox_change();
    execute_person_inbox_request(runtime_state, caller)
}

/// A mute quiets one agent's notices: they arrive read. Its needs-you cards still show, because
/// the agent waits for an answer.
pub(crate) fn execute_set_inbox_mute(
    runtime_state: &KernelRuntimeState,
    request: SetInboxMuteRequest,
    caller: &KernelCaller,
) -> Result<LocalDaemonResponse, DaemonError> {
    if request.origin.agent_id == WORKFLOW_RELINK_ORIGIN {
        return Err(refused("Snooze this kernel notice to hide it for a while."));
    }
    let user = caller_user_id(caller);
    let session = runtime_state
        .list_session_health_snapshots()
        .into_iter()
        .find(|session| {
            session.id() == request.origin.session_id
                && runtime_state.acts_for_room_owner(session, &user)
        })
        .ok_or_else(|| {
            refused(format!(
                "No Room {} of yours on this kernel. Mute an agent of a Room you own.",
                request.origin.session_id
            ))
        })?;
    runtime_state.durable_state_store().set_person_inbox_mute(
        session.owner_user_id(),
        request.origin,
        request.muted,
    )?;
    runtime_state.record_person_inbox_change();
    execute_person_inbox_request(runtime_state, caller)
}

/// Stores a notice from an agent of `session` for the Room's owner; a guest's agent has no
/// person to notify here, because a card in someone else's Room stays in that Room.
pub(crate) fn notify_person(
    runtime_state: &KernelRuntimeState,
    session: &RuntimeSession,
    agent_id: &str,
    agent_owner_user_id: &str,
    notice: PersonNotice,
) -> Result<String, DaemonError> {
    if !runtime_state.acts_for_room_owner(session, agent_owner_user_id) {
        return Err(refused(
            "chariox.notify_person notifies the Room's owner; a guest's agent cannot use it. Ask in the Room instead.",
        ));
    }
    let title = notice.title.trim();
    if title.is_empty() || title.contains('\n') {
        return Err(refused(
            "The title is one line of text. Put details in body.",
        ));
    }
    let created_at_ms = unix_epoch_ms();
    let stored = runtime_state
        .durable_state_store()
        .record_person_notice(StoredNotice {
            card_id: format!("notice_{created_at_ms}_{:016x}", rand::random::<u64>()),
            owner_user_id: session.owner_user_id().to_owned(),
            session_id: session.id().to_owned(),
            agent_id: agent_id.to_owned(),
            title: title.to_owned(),
            body: notice.body.filter(|body| !body.trim().is_empty()),
            link: notice.link.filter(|link| !link.trim().is_empty()),
            priority: notice.priority,
            created_at_ms,
            read: false,
            folded: 0,
        })?;
    runtime_state.record_person_inbox_change();
    Ok(stored.card_id)
}

enum CardKind {
    NeedsYou {
        session_id: String,
        has_choices: bool,
    },
    Notice,
}

/// The caller's Rooms on this kernel and the stored Inbox state of their owners. A subscription
/// that stopped delivering is status on its row (`health`), not a card.
struct OwnedInbox {
    sessions: Vec<RuntimeSession>,
    kernel_wide: Vec<(String, String, crate::session::RuntimeInteraction)>,
    state: PersonInboxState,
}

impl OwnedInbox {
    fn read(
        runtime_state: &KernelRuntimeState,
        caller: &KernelCaller,
        now_ms: u64,
    ) -> Result<Self, DaemonError> {
        let user = caller_user_id(caller);
        let show_relink = runtime_state.can_read_workflow_relink_notice(caller);
        let sessions = runtime_state
            .list_session_health_snapshots()
            .into_iter()
            .filter(|session| runtime_state.acts_for_room_owner(session, &user))
            .collect::<Vec<_>>();
        let kernel_wide = runtime_state.open_kernel_wide_inbox_interactions(&user);
        let room_owners = sessions
            .iter()
            .map(|session| (session.id(), session.owner_user_id().to_string()))
            .collect::<BTreeMap<_, _>>();
        let account_owner = runtime_state.provider_account_authority_owner_user_id(&user);
        let mut owners = room_owners.values().cloned().collect::<BTreeSet<_>>();
        owners.insert(account_owner.clone());
        // SMS belongs to the Messages user even when provider accounts map to the local owner.
        owners.insert(user.clone());
        for (_, owner, _) in &kernel_wide {
            owners.insert(owner.clone());
        }
        // The repair notice is also visible to the Room's owner after re-link, until retry.
        if show_relink || !sessions.is_empty() {
            owners.insert(DEFAULT_LOCAL_USER_ID.to_string());
        }
        let mut state = PersonInboxState::default();
        let mut cleared_stale = false;
        for owner in owners {
            let owned = runtime_state
                .durable_state_store()
                .person_inbox_state(&owner, now_ms)?;
            for notice in owned.notices {
                if provider_account::is_sign_in_notice(&notice)
                    && !provider_account::notice_still_applies(runtime_state, &notice)
                {
                    let _ = runtime_state
                        .durable_state_store()
                        .remove_person_notice(&notice.owner_user_id, &notice.card_id);
                    cleared_stale = true;
                    continue;
                }
                let room_owner = room_owners.get(notice.session_id.as_str());
                let keep = room_owner == Some(&owner)
                    || (owner == user && sms::action(&notice).is_some())
                    || (owner == account_owner
                        && (provider_account::action(&notice).is_some()
                            || notice.is_machine_notice()
                            || notice.is_usage_alert_account()))
                    || (notice.is_workflow_relink() && (show_relink || room_owner.is_some()));
                if keep {
                    state.notices.push(notice);
                }
            }
            state.snoozes.extend(owned.snoozes);
            state.mutes.extend(
                owned
                    .mutes
                    .into_iter()
                    .filter(|origin| room_owners.get(origin.session_id.as_str()) == Some(&owner)),
            );
        }
        if cleared_stale {
            runtime_state.record_person_inbox_change();
        }
        state.mutes.sort();
        Ok(Self {
            sessions,
            kernel_wide,
            state,
        })
    }

    fn card_owner(&self, card_id: &str) -> Option<(String, CardKind)> {
        if let Some(notice) = self
            .state
            .notices
            .iter()
            .find(|notice| notice.card_id == card_id && notice_card_type(notice).is_some())
        {
            return Some((notice.owner_user_id.clone(), CardKind::Notice));
        }
        if let Some((session_id, owner, interaction)) = self
            .kernel_wide
            .iter()
            .find(|(_, _, interaction)| interaction.id() == card_id)
        {
            return Some((
                owner.clone(),
                CardKind::NeedsYou {
                    session_id: session_id.clone(),
                    has_choices: !interaction.choices().is_empty(),
                },
            ));
        }
        self.sessions.iter().find_map(|session| {
            let interaction =
                session
                    .named_active_interactions()
                    .into_iter()
                    .find(|interaction| {
                        interaction.id() == card_id
                            && interaction_agent_is_live(session, interaction)
                    })?;
            Some((
                session.owner_user_id().to_owned(),
                CardKind::NeedsYou {
                    session_id: session.id().to_owned(),
                    has_choices: !interaction.choices().is_empty(),
                },
            ))
        })
    }

    /// High-priority notices first, then newest first.
    fn response(self) -> LocalDaemonResponse {
        let snoozed = |card_id: &str| self.state.snoozes.get(card_id).copied();
        let mut cards = self
            .sessions
            .iter()
            .flat_map(|session| {
                session
                    .named_active_interactions()
                    .into_iter()
                    .filter(|interaction| {
                        crate::session::runtime_card_class(interaction.card_type()).is_some()
                            && interaction_agent_is_live(session, interaction)
                    })
                    .map(|interaction| PersonInboxCard {
                        card_id: interaction.id().to_owned(),
                        session_id: session.id().to_owned(),
                        snoozed_until_ms: snoozed(interaction.id()),
                        body: PersonInboxCardBody::NeedsYou {
                            interaction: Box::new(interaction),
                        },
                    })
            })
            .collect::<Vec<_>>();
        cards.extend(
            self.kernel_wide
                .into_iter()
                .map(|(session_id, _, interaction)| {
                    let card_id = interaction.id().to_owned();
                    let snoozed_until_ms = snoozed(&card_id);
                    PersonInboxCard {
                        card_id,
                        session_id,
                        snoozed_until_ms,
                        body: PersonInboxCardBody::NeedsYou {
                            interaction: Box::new(interaction),
                        },
                    }
                }),
        );
        cards.extend(self.state.notices.iter().filter_map(|notice| {
            let card_type = notice_card_type(notice)?;
            let action = provider_account::action(notice).or_else(|| sms::action(notice));
            let room = self
                .sessions
                .iter()
                .find(|session| session.id() == notice.session_id);
            let agent_name = room.and_then(|session| session.agent_display_name(&notice.agent_id));
            let title = folded_title(notice, agent_name.as_deref());
            let body = folded_body(notice);
            Some(PersonInboxCard {
                card_id: notice.card_id.clone(),
                session_id: notice.session_id.clone(),
                snoozed_until_ms: snoozed(&notice.card_id),
                body: PersonInboxCardBody::Notice(PersonInboxNotice {
                    card_type: card_type.to_owned(),
                    agent_id: notice.agent_id.clone(),
                    agent_name,
                    title,
                    body,
                    origin: if provider_account::is_sign_in_notice(notice)
                        || sms::is_sms_notice(notice)
                        || notice.is_machine_notice()
                    {
                        PersonInboxNoticeOrigin::Kernel
                    } else {
                        PersonInboxNoticeOrigin::Agent
                    },
                    link: action.is_none().then(|| notice.link.clone()).flatten(),
                    action,
                    priority: notice.priority,
                    created_at_ms: notice.created_at_ms,
                    read: notice.read,
                    folded: notice.folded,
                }),
            })
        }));
        cards.sort_by(|left, right| {
            sort_key(right)
                .cmp(&sort_key(left))
                .then_with(|| left.card_id.cmp(&right.card_id))
        });
        LocalDaemonResponse::PersonInbox {
            cards,
            mutes: self.state.mutes,
        }
    }
}

fn interaction_agent_is_live(
    session: &RuntimeSession,
    interaction: &crate::session::RuntimeInteraction,
) -> bool {
    let Some(agent_id) = interaction
        .agent_id()
        .or_else(|| interaction.related_agent_id())
    else {
        return true;
    };
    session
        .agents()
        .iter()
        .any(|agent| agent.id() == agent_id && !agent.archived())
}

fn notice_card_type(notice: &StoredNotice) -> Option<&'static str> {
    if notice.is_workflow_relink()
        || notice.is_workflow_start_refusal()
        || notice.is_kernel_notice()
        || notice.is_copied_account_advisory()
    {
        return None;
    }
    let card_type = if provider_account::is_sign_in_notice(notice) {
        provider_account::action(notice)?;
        "provider_sign_in_notice_origin_kernel"
    } else if sms::is_sms_notice(notice) {
        sms::action(notice)?;
        sms::CARD_TYPE
    } else if notice.is_machine_notice() {
        cloud_machine::CARD_TYPE
    } else if !notice.session_id.is_empty() || notice.is_usage_alert_account() {
        "notify_person_notice_origin_agent"
    } else {
        return None;
    };
    if crate::session::runtime_card_class(card_type).is_none() {
        tracing::error!(
            card_type,
            notice_id = notice.card_id,
            "card refused: unregistered type"
        );
        return None;
    }
    Some(card_type)
}

/// A folded card names the origin and the count; a single notice keeps its own title.
fn folded_title(notice: &StoredNotice, agent_name: Option<&str>) -> String {
    if notice.folded == 0 {
        return notice.title.clone();
    }
    format!(
        "{} sent {} more notifications",
        agent_name.unwrap_or("An agent"),
        notice.folded
    )
}

/// The latest notice of a folded card is what its body shows.
fn folded_body(notice: &StoredNotice) -> Option<String> {
    if notice.folded == 0 {
        return notice.body.clone();
    }
    Some(format!("Latest: {}", notice.title))
}

fn sort_key(card: &PersonInboxCard) -> (bool, u64) {
    match &card.body {
        PersonInboxCardBody::NeedsYou { interaction } => (false, interaction.requested_at_ms()),
        PersonInboxCardBody::Notice(notice) => (
            notice.priority == PersonInboxPriority::High,
            notice.created_at_ms,
        ),
    }
}

fn refused(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "person_inbox",
        message: message.into(),
    }
}

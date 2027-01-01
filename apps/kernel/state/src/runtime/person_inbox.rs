// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The person's Inbox on this kernel (docs/NOTIFICATION_CENTER_PLAN.md sections 4 and 17):
//! every card for the owner, from every Room, assistant, App, or kernel service on this kernel.
//! A needs-you card is the pending interaction itself, so it closes everywhere when answered
//! anywhere; an App notification clears everywhere when handled in the App on any machine; a
//! notice records `seen_at_ms` when the Notification Center opens (24 h seen / 7 d unseen).
use crate::agent::AgentRole;
use crate::durable_state::{PersonInboxState, StoredNotice, WORKFLOW_RELINK_ORIGIN};
use crate::error::DaemonError;
use crate::local::{
    AppNotificationRule, AppNotificationRuleEntry, InboxCardChange, LocalDaemonResponse,
    PersonInboxCard, PersonInboxCardBody, PersonInboxCardOriginInfo, PersonInboxCardOriginKind,
    PersonInboxDelivery, PersonInboxItemTarget, PersonInboxNotice, PersonInboxNoticeAction,
    PersonInboxNoticeOrigin, PersonInboxPriority, SetAppNotificationRuleRequest,
    SetInboxCardStateRequest, SetInboxMuteRequest, BUILTIN_MAIL_APP_ID, BUILTIN_MESSAGES_APP_ID,
    BUILTIN_PHONE_APP_ID,
};
use crate::runtime::command::{caller_user_id, KernelCaller};
use crate::runtime::state::calls_runtime::CALL_CARD_TYPE;
use crate::runtime::state::KernelRuntimeState;
use crate::session::{unix_epoch_ms, RuntimeInteraction, RuntimeSession, DEFAULT_LOCAL_USER_ID};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub mod app;
pub mod cloud_machine;
pub mod device;
pub mod kernel_presence;
pub mod listing;
pub mod phone;
pub mod phone_sign_in;
pub mod provider_account;
#[cfg(any(test, feature = "test-support"))]
pub use provider_account::reconcile_claude_setup_token_expiry_notices;
pub mod low_space;
pub mod saving_stopped;
pub mod slice_updated;
pub mod sms;
pub mod startup_recovery;
pub use sms::text_link_for_thread;

/// What an agent sends with `chariox.notify_person`.
pub struct PersonNotice {
    pub title: String,
    pub body: Option<String>,
    pub link: Option<String>,
    pub priority: PersonInboxPriority,
}

impl KernelRuntimeState {
    pub fn effective_app_notification_rule(
        &self,
        owner_user_id: &str,
        app_id: &str,
    ) -> AppNotificationRule {
        let authority_owner = self.provider_account_authority_owner_user_id(owner_user_id);
        let store = self.durable_state_store();
        let now = unix_epoch_ms();
        if let Ok(state) = store.person_inbox_state(&authority_owner, now) {
            if let Some(rule) = state.app_rules.get(app_id) {
                return *rule;
            }
        }
        if authority_owner != owner_user_id {
            if let Ok(state) = store.person_inbox_state(owner_user_id, now) {
                if let Some(rule) = state.app_rules.get(app_id) {
                    return *rule;
                }
            }
        }
        AppNotificationRule::default_for_app(app_id)
    }
}

pub fn execute_person_inbox_request(
    runtime_state: &KernelRuntimeState,
    caller: &KernelCaller,
) -> Result<LocalDaemonResponse, DaemonError> {
    let inbox = OwnedInbox::read(runtime_state, caller, unix_epoch_ms())?;
    Ok(inbox.response())
}

/// Privacy-safe notification counts for the device lock screen (row 1156).
/// Returns only category + count + optional latest timestamp; never includes sender names,
/// message text, phone numbers, room names, or agent details.
pub fn lock_notification_summaries(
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
                    || crate::runtime::state::calls_runtime::is_call_card(interaction.card_type())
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
            if crate::runtime::state::calls_runtime::is_call_card(interaction.card_type())
                || is_snoozed(interaction.id())
            {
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
/// carries ONLY active live call cards (`incoming_call` and `call_hand_over`, stripped of
/// private reasons and restricted to locked-answerable choices) so call screens can render
/// full-screen over the lock screen without exposing private notifications or call details.
pub fn locked_call_inbox_response(
    runtime_state: &KernelRuntimeState,
    caller: &KernelCaller,
) -> Result<LocalDaemonResponse, DaemonError> {
    let inbox = OwnedInbox::read(runtime_state, caller, unix_epoch_ms())?;
    let cards = inbox
        .kernel_wide
        .iter()
        .filter_map(|(session_id, _, interaction)| {
            let mut interaction =
                crate::runtime::state::calls_runtime::call_card_while_locked(interaction.clone())?;
            // The reason may name the person's account, and its settings page needs the unlocked phone.
            if interaction.card_type() == CALL_CARD_TYPE {
                if let Some(call) = interaction.call().cloned() {
                    if let Some(unavailable) = &call.agent_unavailable {
                        let reason =
                            if unavailable.remedy == Some(crate::local::CallAgentRemedy::Wifi) {
                                unavailable.reason.clone()
                            } else {
                                crate::runtime::state::calls_runtime::card_copy(
                                    CALL_CARD_TYPE,
                                    "agent_unavailable",
                                    &[],
                                )
                            };
                        interaction = interaction.with_call(crate::local::CallCard {
                            agent_unavailable: Some(crate::local::CallAgentUnavailable {
                                reason,
                                remedy: None,
                            }),
                            ..call
                        });
                    }
                }
            }
            let card_id = interaction.id().to_owned();
            let origin = inbox.interaction_origin(None, &interaction);
            Some(PersonInboxCard {
                card_id,
                session_id: session_id.clone(),
                snoozed_until_ms: None,
                origin,
                delivery: PersonInboxDelivery::BannerAndSound,
                body: PersonInboxCardBody::NeedsYou {
                    interaction: Box::new(interaction),
                },
            })
        })
        .collect();
    Ok(LocalDaemonResponse::PersonInbox {
        cards,
        mutes: Vec::new(),
        app_rules: Vec::new(),
    })
}

pub fn execute_set_inbox_card_state(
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
            (Some((_, CardKind::NeedsYou { .. })), InboxCardChange::Seen {}) => {
                return Err(refused(
                    "A needs-you card is not marked seen: it leaves when it is answered.",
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
            (
                Some((_, CardKind::NeedsYou { .. })),
                InboxCardChange::Dismiss {} | InboxCardChange::SignOut {},
            ) => {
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
        if runtime_state.change_saving_stopped_card(&card_id, &request.change, now)
            || runtime_state
                .owned
                .low_space_card
                .change(&card_id, &request.change, now)
            || runtime_state
                .owned
                .startup_recovery_cards
                .change(&card_id, &request.change, now)
        {
            continue;
        }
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
pub fn execute_set_inbox_mute(
    runtime_state: &KernelRuntimeState,
    request: SetInboxMuteRequest,
    caller: &KernelCaller,
) -> Result<LocalDaemonResponse, DaemonError> {
    if request.origin.agent_id == WORKFLOW_RELINK_ORIGIN {
        return Err(refused("Snooze this kernel notice to hide it for a while."));
    }
    let user = caller_user_id(caller);
    let session = runtime_state
        .list_inbox_session_snapshots()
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

/// Sets one App's durable notification rule (`banner_and_sound`, `center_only`, or `off`).
pub fn execute_set_app_notification_rule(
    runtime_state: &KernelRuntimeState,
    request: SetAppNotificationRuleRequest,
    caller: &KernelCaller,
) -> Result<LocalDaemonResponse, DaemonError> {
    let app_id = request.app_id.trim();
    if app_id.is_empty()
        || app_id.len() > 128
        || app_id
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(refused(
            "Choose an App by its app_id (for example builtin:phone, builtin:messages, or com.chariox.mail).",
        ));
    }
    let user = caller_user_id(caller);
    let account_owner = runtime_state.provider_account_authority_owner_user_id(&user);
    runtime_state
        .durable_state_store()
        .set_app_notification_rule(&account_owner, app_id, request.rule)?;
    runtime_state.record_person_inbox_change();
    execute_person_inbox_request(runtime_state, caller)
}

/// Stores a notice from an agent of `session` for the Room's owner; a guest's agent has no
/// person to notify here, because a card in someone else's Room stays in that Room.
pub fn notify_person(
    runtime_state: &KernelRuntimeState,
    session: &RuntimeSession,
    agent_id: &str,
    agent_owner_user_id: &str,
    notice: PersonNotice,
) -> Result<String, DaemonError> {
    store_notice(
        runtime_state,
        session,
        agent_id,
        agent_owner_user_id,
        notice,
        "notice_",
    )
}

pub use crate::durable_state::CALL_SUMMARY_NOTICE_PREFIX;

/// Tells the person how an agent's call went. The card's id names the call, so that it goes with the call.
pub fn notify_person_of_call(
    runtime_state: &KernelRuntimeState,
    session: &RuntimeSession,
    agent_id: &str,
    agent_owner_user_id: &str,
    call_id: &str,
    notice: PersonNotice,
) -> Result<String, DaemonError> {
    store_notice(
        runtime_state,
        session,
        agent_id,
        agent_owner_user_id,
        notice,
        &format!("{CALL_SUMMARY_NOTICE_PREFIX}{call_id}:"),
    )
}

fn store_notice(
    runtime_state: &KernelRuntimeState,
    session: &RuntimeSession,
    agent_id: &str,
    agent_owner_user_id: &str,
    notice: PersonNotice,
    card_id_prefix: &str,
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
            card_id: format!(
                "{card_id_prefix}{created_at_ms}_{:016x}",
                rand::random::<u64>()
            ),
            owner_user_id: session.owner_user_id().to_owned(),
            session_id: session.id().to_owned(),
            agent_id: agent_id.to_owned(),
            title: title.to_owned(),
            body: notice.body.filter(|body| !body.trim().is_empty()),
            link: notice.link.filter(|link| !link.trim().is_empty()),
            priority: notice.priority,
            created_at_ms,
            read: false,
            seen_at_ms: None,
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
    kernel_id: String,
    sessions: Vec<RuntimeSession>,
    kernel_wide: Vec<(String, String, RuntimeInteraction)>,
    installed_apps: BTreeMap<String, String>,
    installation_apps: BTreeMap<String, (String, String)>,
    state: PersonInboxState,
}

impl OwnedInbox {
    fn read(
        runtime_state: &KernelRuntimeState,
        caller: &KernelCaller,
        now_ms: u64,
    ) -> Result<Self, DaemonError> {
        let kernel_id = runtime_state.provider_login_kernel_id();
        let user = caller_user_id(caller);
        let show_relink = runtime_state.can_read_workflow_relink_notice(caller);
        let mut sessions = runtime_state
            .list_inbox_session_snapshots()
            .into_iter()
            .filter(|session| runtime_state.acts_for_room_owner(session, &user))
            .collect::<Vec<_>>();
        // A decision an agent holds is that agent's to do. The person's Inbox takes it when it
        // reaches them, or while the panel its card stands in is hidden.
        let held = runtime_state.cards_left_to_agents(sessions.iter());
        for session in &mut sessions {
            for id in &held {
                session.remove_active_interaction(id);
            }
        }
        let kernel_wide = runtime_state.open_kernel_wide_inbox_interactions(&user);
        let room_owners = sessions
            .iter()
            .map(|session| (session.id(), session.owner_user_id().to_string()))
            .collect::<BTreeMap<_, _>>();
        let account_owner = runtime_state.provider_account_authority_owner_user_id(&user);
        let mut owners = room_owners.values().cloned().collect::<BTreeSet<_>>();
        owners.insert(account_owner.clone());
        // SMS, missed calls, and App notices belong to the person even when provider accounts map to the local owner.
        owners.insert(user.clone());
        for (_, owner, _) in &kernel_wide {
            owners.insert(owner.clone());
        }
        // The repair notice is also visible to the Room's owner after re-link, until retry.
        if show_relink || !sessions.is_empty() {
            owners.insert(DEFAULT_LOCAL_USER_ID.to_string());
        }
        let mut installed_apps = BTreeMap::<String, String>::new();
        let mut installation_apps = BTreeMap::<String, (String, String)>::new();
        let store = runtime_state.durable_state_store();
        for owner in &owners {
            let mut cursor: Option<String> = None;
            loop {
                let Ok(page) = store.list_app_installations(owner, cursor.as_deref(), 100) else {
                    break;
                };
                for inst in page.installations {
                    if let Some(active) = &inst.active {
                        let display_name = active
                            .release
                            .display_name
                            .clone()
                            .filter(|name| !name.trim().is_empty())
                            .unwrap_or_else(|| fallback_app_display_name(&inst.app_id));
                        installed_apps
                            .entry(inst.app_id.clone())
                            .or_insert_with(|| display_name.clone());
                        installation_apps.insert(
                            inst.installation_id.clone(),
                            (inst.app_id.clone(), display_name),
                        );
                    }
                }
                match page.next_cursor {
                    Some(next) if cursor.as_deref() != Some(next.as_str()) => cursor = Some(next),
                    _ => break,
                }
            }
        }
        let config_snapshot = runtime_state.config_projection_snapshot();
        provider_account::reconcile_claude_setup_token_expiry_notices(
            runtime_state,
            &config_snapshot,
            &account_owner,
            now_ms,
        );
        let mut state = PersonInboxState::default();
        let mut cleared_stale = false;
        let mut authority_app_rules = BTreeMap::<String, AppNotificationRule>::new();
        for owner in owners {
            // A dismissed one too: when the account breaks again, that is news.
            for notice in store.person_inbox_all_notices(&owner, now_ms)? {
                if provider_account::is_sign_in_notice(&notice)
                    && !provider_account::notice_still_applies(runtime_state, &notice)
                {
                    let _ = store.remove_person_notice(&notice.owner_user_id, &notice.card_id);
                    cleared_stale = true;
                }
            }
            let owned = store.person_inbox_state(&owner, now_ms)?;
            for notice in owned.notices {
                let room_owner = room_owners.get(notice.session_id.as_str());
                let keep = room_owner == Some(&owner)
                    || ((owner == user || owner == account_owner)
                        && (sms::action(&notice).is_some()
                            || phone::action(&notice).is_some()
                            || app::action(&notice).is_some()
                            || is_host_app_notify(&notice)))
                    || (owner == user && notice.is_app_notice())
                    || (owner == account_owner
                        && (provider_account::action(&notice).is_some()
                            || notice.is_machine_notice()
                            || notice.is_usage_alert_account()
                            || notice.is_app_notice()))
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
            if owner == account_owner {
                authority_app_rules.extend(owned.app_rules);
            } else {
                for (app_id, rule) in owned.app_rules {
                    state.app_rules.entry(app_id).or_insert(rule);
                }
            }
        }
        state.app_rules.extend(authority_app_rules);
        runtime_state.observe_startup_recovery_notices();
        if let Some(notice) = runtime_state.saving_stopped_notice(&account_owner) {
            state.notices.push(notice);
        } else {
            runtime_state
                .owned
                .low_space_card
                .include(&account_owner, &mut state, now_ms);
        }
        runtime_state
            .owned
            .startup_recovery_cards
            .include(&account_owner, &mut state, now_ms);
        if cleared_stale {
            runtime_state.record_person_inbox_change();
        }
        state.mutes.sort();
        Ok(Self {
            kernel_id,
            sessions,
            kernel_wide,
            installed_apps,
            installation_apps,
            state,
        })
    }

    fn effective_app_rule(&self, app_id: &str) -> AppNotificationRule {
        self.state
            .app_rules
            .get(app_id)
            .copied()
            .unwrap_or_else(|| AppNotificationRule::default_for_app(app_id))
    }

    fn host_app_notify_target(&self, notice: &StoredNotice) -> Option<(String, String, String)> {
        if !notice.session_id.is_empty() {
            return None;
        }
        let installation_id = notice.agent_id.strip_prefix("app-notify:")?.trim();
        if installation_id.is_empty() {
            return None;
        }
        if let Some((app_id, display_name)) = self.installation_apps.get(installation_id) {
            return Some((
                installation_id.to_owned(),
                app_id.clone(),
                display_name.clone(),
            ));
        }
        let fallback_id = format!("install:{installation_id}");
        let display_name = notice
            .title
            .split_once(": ")
            .map(|(prefix, _)| prefix.trim())
            .filter(|prefix| !prefix.is_empty() && prefix.len() <= 40 && !prefix.contains('\n'))
            .map(str::to_owned)
            .unwrap_or_else(|| installation_id.to_owned());
        Some((installation_id.to_owned(), fallback_id, display_name))
    }

    fn effective_host_app_notify_rule(
        &self,
        installation_id: &str,
        app_id: &str,
    ) -> AppNotificationRule {
        if let Some(rule) = self.state.app_rules.get(app_id) {
            return *rule;
        }
        let install_key = format!("install:{installation_id}");
        if install_key != app_id {
            if let Some(rule) = self.state.app_rules.get(&install_key) {
                return *rule;
            }
        }
        AppNotificationRule::default_for_app(app_id)
    }

    fn is_origin_muted(&self, session_id: &str, agent_id: &str) -> bool {
        self.state
            .mutes
            .iter()
            .any(|origin| origin.session_id == session_id && origin.agent_id == agent_id)
    }

    fn card_owner(&self, card_id: &str) -> Option<(String, CardKind)> {
        if let Some(notice) = self.state.notices.iter().find(|notice| {
            notice.card_id == card_id
                && notice_card_type(notice).is_some()
                && !self.notice_suppressed_by_app_rule(notice)
        }) {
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

    fn notice_suppressed_by_app_rule(&self, notice: &StoredNotice) -> bool {
        if phone::is_phone_notice(notice) {
            return self.effective_app_rule(BUILTIN_PHONE_APP_ID) == AppNotificationRule::Off;
        }
        if sms::is_sms_notice(notice) {
            return self.effective_app_rule(BUILTIN_MESSAGES_APP_ID) == AppNotificationRule::Off;
        }
        if let Some(payload) = app::decode(notice) {
            return self.effective_app_rule(&payload.app_id) == AppNotificationRule::Off;
        }
        if let Some((installation_id, app_id, _)) = self.host_app_notify_target(notice) {
            return self.effective_host_app_notify_rule(&installation_id, &app_id)
                == AppNotificationRule::Off;
        }
        false
    }

    fn interaction_origin(
        &self,
        session: Option<&RuntimeSession>,
        interaction: &RuntimeInteraction,
    ) -> PersonInboxCardOriginInfo {
        if interaction.call().is_some() {
            let call_id = interaction
                .id()
                .strip_prefix("call-ring-")
                .or_else(|| interaction.id().strip_prefix("call-hand-over-"))
                .map(str::to_owned);
            return PersonInboxCardOriginInfo {
                kind: PersonInboxCardOriginKind::App,
                label: "Phone".to_owned(),
                app_id: Some(BUILTIN_PHONE_APP_ID.to_owned()),
                app_name: Some("Phone".to_owned()),
                agent_id: None,
                agent_name: None,
                room_title: None,
                item_target: Some(PersonInboxItemTarget::OpenPhone {
                    kernel_id: self.kernel_id.clone(),
                    call_id,
                }),
            };
        }
        if let Some(frame) = interaction.app_confirmation() {
            return PersonInboxCardOriginInfo {
                kind: PersonInboxCardOriginKind::App,
                label: frame.app_name.clone(),
                app_id: Some(frame.app_id.clone()),
                app_name: Some(frame.app_name.clone()),
                agent_id: None,
                agent_name: None,
                room_title: None,
                item_target: Some(PersonInboxItemTarget::OpenApp {
                    kernel_id: self.kernel_id.clone(),
                    app_id: frame.app_id.clone(),
                    item_id: None,
                    item_data: None,
                }),
            };
        }
        let installation_id = interaction
            .folder_request()
            .map(|req| req.installation_id.as_str())
            .or_else(|| interaction.installation_id());
        if let Some(installation_id) = installation_id {
            if let Some((app_id, display_name)) = self.installation_apps.get(installation_id) {
                return PersonInboxCardOriginInfo {
                    kind: PersonInboxCardOriginKind::App,
                    label: display_name.clone(),
                    app_id: Some(app_id.clone()),
                    app_name: Some(display_name.clone()),
                    agent_id: None,
                    agent_name: None,
                    room_title: None,
                    item_target: Some(PersonInboxItemTarget::OpenApp {
                        kernel_id: self.kernel_id.clone(),
                        app_id: app_id.clone(),
                        item_id: None,
                        item_data: None,
                    }),
                };
            }
        }
        if let Some(install) = interaction.app_install() {
            if let Some(app_id) = install
                .review
                .get("app_id")
                .or_else(|| install.review.get("appId"))
                .and_then(serde_json::Value::as_str)
            {
                let display_name = install
                    .review
                    .get("display_name")
                    .or_else(|| install.review.get("displayName"))
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| fallback_app_display_name(app_id));
                return PersonInboxCardOriginInfo {
                    kind: PersonInboxCardOriginKind::App,
                    label: display_name.clone(),
                    app_id: Some(app_id.to_owned()),
                    app_name: Some(display_name),
                    agent_id: None,
                    agent_name: None,
                    room_title: None,
                    item_target: Some(PersonInboxItemTarget::OpenApp {
                        kernel_id: self.kernel_id.clone(),
                        app_id: app_id.to_owned(),
                        item_id: None,
                        item_data: None,
                    }),
                };
            }
        }
        if let Some(session) = session {
            let agent_id = interaction
                .agent_id()
                .or_else(|| interaction.related_agent_id())
                .map(str::to_owned);
            let agent = agent_id
                .as_deref()
                .and_then(|id| session.agents().iter().find(|a| a.id() == id));
            let room_title = session_display_title(session);
            let agent_name = interaction.asker_name().map(str::to_owned).or_else(|| {
                agent_id
                    .as_deref()
                    .and_then(|id| session.agent_display_name(id))
            });
            if let Some(assistant) = session.assistant() {
                let label = assistant_origin_label(&assistant.name);
                return PersonInboxCardOriginInfo {
                    kind: PersonInboxCardOriginKind::Assistant,
                    label: label.clone(),
                    app_id: None,
                    app_name: None,
                    agent_id,
                    agent_name: Some(label),
                    room_title: Some(room_title),
                    item_target: Some(PersonInboxItemTarget::OpenAssistant {
                        session_id: Some(session.id().to_owned()),
                    }),
                };
            }
            if agent.is_some_and(|a| a.is_metaagent() || a.role() == AgentRole::Meta) {
                return PersonInboxCardOriginInfo {
                    kind: PersonInboxCardOriginKind::Assistant,
                    label: "Assistant".to_owned(),
                    app_id: None,
                    app_name: None,
                    agent_id,
                    agent_name: agent_name.or_else(|| Some("Assistant".to_owned())),
                    room_title: Some(room_title),
                    item_target: Some(PersonInboxItemTarget::OpenAssistant {
                        session_id: Some(session.id().to_owned()),
                    }),
                };
            }
            let label = match (agent_name.as_deref(), room_title.as_str()) {
                (Some(agent_label), room_label)
                    if !agent_label.is_empty() && !room_label.is_empty() =>
                {
                    format!("{agent_label} · {room_label}")
                }
                (Some(agent_label), _) if !agent_label.is_empty() => agent_label.to_owned(),
                (_, room_label) if !room_label.is_empty() => room_label.to_owned(),
                _ => "Agent".to_owned(),
            };
            return PersonInboxCardOriginInfo {
                kind: PersonInboxCardOriginKind::RoomAgent,
                label,
                app_id: None,
                app_name: None,
                agent_id: agent_id.clone(),
                agent_name,
                room_title: Some(room_title),
                item_target: Some(PersonInboxItemTarget::OpenRoom {
                    session_id: session.id().to_owned(),
                    agent_id,
                }),
            };
        }
        let asker = interaction
            .asker_name()
            .map(str::trim)
            .filter(|name| !name.is_empty());
        PersonInboxCardOriginInfo {
            kind: PersonInboxCardOriginKind::Chariox,
            label: asker.unwrap_or("Chariox").to_owned(),
            app_id: None,
            app_name: None,
            agent_id: None,
            agent_name: asker.map(str::to_owned),
            room_title: None,
            item_target: None,
        }
    }

    fn notice_origin_and_delivery(
        &self,
        notice: &StoredNotice,
        action: Option<&PersonInboxNoticeAction>,
        room: Option<&RuntimeSession>,
        agent_name: Option<&str>,
        snoozed_until_ms: Option<u64>,
    ) -> Option<(PersonInboxCardOriginInfo, PersonInboxDelivery)> {
        if phone::is_phone_notice(notice) {
            let rule = self.effective_app_rule(BUILTIN_PHONE_APP_ID);
            if rule == AppNotificationRule::Off {
                return None;
            }
            let item_target = match action {
                Some(PersonInboxNoticeAction::OpenPhone {
                    kernel_id, call_id, ..
                }) => Some(PersonInboxItemTarget::OpenPhone {
                    kernel_id: kernel_id.clone(),
                    call_id: Some(call_id.clone()),
                }),
                _ => Some(PersonInboxItemTarget::OpenPhone {
                    kernel_id: self.kernel_id.clone(),
                    call_id: None,
                }),
            };
            let delivery = if !notice.read
                && snoozed_until_ms.is_none()
                && rule == AppNotificationRule::BannerAndSound
            {
                PersonInboxDelivery::BannerAndSound
            } else {
                PersonInboxDelivery::CenterOnly
            };
            return Some((
                PersonInboxCardOriginInfo {
                    kind: PersonInboxCardOriginKind::App,
                    label: "Phone".to_owned(),
                    app_id: Some(BUILTIN_PHONE_APP_ID.to_owned()),
                    app_name: Some("Phone".to_owned()),
                    agent_id: None,
                    agent_name: None,
                    room_title: None,
                    item_target,
                },
                delivery,
            ));
        }
        if sms::is_sms_notice(notice) {
            let rule = self.effective_app_rule(BUILTIN_MESSAGES_APP_ID);
            if rule == AppNotificationRule::Off {
                return None;
            }
            let item_target = match action {
                Some(PersonInboxNoticeAction::OpenMessages {
                    kernel_id,
                    thread_id,
                    ..
                }) => Some(PersonInboxItemTarget::OpenMessages {
                    kernel_id: kernel_id.clone(),
                    thread_id: thread_id.clone(),
                }),
                _ => None,
            };
            let delivery = if !notice.read
                && snoozed_until_ms.is_none()
                && rule == AppNotificationRule::BannerAndSound
            {
                PersonInboxDelivery::BannerAndSound
            } else {
                PersonInboxDelivery::CenterOnly
            };
            return Some((
                PersonInboxCardOriginInfo {
                    kind: PersonInboxCardOriginKind::App,
                    label: "Messages".to_owned(),
                    app_id: Some(BUILTIN_MESSAGES_APP_ID.to_owned()),
                    app_name: Some("Messages".to_owned()),
                    agent_id: None,
                    agent_name: None,
                    room_title: None,
                    item_target,
                },
                delivery,
            ));
        }
        if let Some(payload) = app::decode(notice) {
            let rule = self.effective_app_rule(&payload.app_id);
            if rule == AppNotificationRule::Off {
                return None;
            }
            let display_name = self
                .installed_apps
                .get(&payload.app_id)
                .cloned()
                .unwrap_or(payload.display_name);
            let delivery = if !notice.read
                && snoozed_until_ms.is_none()
                && rule == AppNotificationRule::BannerAndSound
            {
                PersonInboxDelivery::BannerAndSound
            } else {
                PersonInboxDelivery::CenterOnly
            };
            return Some((
                PersonInboxCardOriginInfo {
                    kind: PersonInboxCardOriginKind::App,
                    label: display_name.clone(),
                    app_id: Some(payload.app_id.clone()),
                    app_name: Some(display_name),
                    agent_id: None,
                    agent_name: None,
                    room_title: None,
                    item_target: Some(PersonInboxItemTarget::OpenApp {
                        kernel_id: payload.kernel_id,
                        app_id: payload.app_id,
                        item_id: payload.item_id,
                        item_data: payload.item_data,
                    }),
                },
                delivery,
            ));
        }
        if let Some((installation_id, app_id, display_name)) = self.host_app_notify_target(notice) {
            let rule = self.effective_host_app_notify_rule(&installation_id, &app_id);
            if rule == AppNotificationRule::Off {
                return None;
            }
            let delivery = if !notice.read
                && snoozed_until_ms.is_none()
                && rule == AppNotificationRule::BannerAndSound
            {
                PersonInboxDelivery::BannerAndSound
            } else {
                PersonInboxDelivery::CenterOnly
            };
            return Some((
                PersonInboxCardOriginInfo {
                    kind: PersonInboxCardOriginKind::App,
                    label: display_name.clone(),
                    app_id: Some(app_id.clone()),
                    app_name: Some(display_name),
                    agent_id: Some(notice.agent_id.clone()),
                    agent_name: None,
                    room_title: None,
                    item_target: Some(PersonInboxItemTarget::OpenApp {
                        kernel_id: self.kernel_id.clone(),
                        app_id,
                        item_id: None,
                        item_data: None,
                    }),
                },
                delivery,
            ));
        }
        if provider_account::is_sign_in_notice(notice) {
            let item_target = match action {
                Some(PersonInboxNoticeAction::ProviderSignIn {
                    kernel_id,
                    provider,
                    account_profile,
                    ..
                }) => Some(PersonInboxItemTarget::OpenAccounts {
                    kernel_id: kernel_id.clone(),
                    provider: provider.clone(),
                    account_profile: account_profile.clone(),
                }),
                _ => None,
            };
            let delivery = if !notice.read && snoozed_until_ms.is_none() {
                PersonInboxDelivery::BannerAndSound
            } else {
                PersonInboxDelivery::CenterOnly
            };
            return Some((
                PersonInboxCardOriginInfo {
                    kind: PersonInboxCardOriginKind::Chariox,
                    label: "Chariox".to_owned(),
                    app_id: None,
                    app_name: None,
                    agent_id: None,
                    agent_name: None,
                    room_title: None,
                    item_target,
                },
                delivery,
            ));
        }
        if notice.is_machine_notice()
            || notice.is_usage_alert_account()
            || notice.session_id.is_empty()
        {
            let delivery = if !notice.read && snoozed_until_ms.is_none() {
                PersonInboxDelivery::BannerAndSound
            } else {
                PersonInboxDelivery::CenterOnly
            };
            return Some((
                PersonInboxCardOriginInfo {
                    kind: PersonInboxCardOriginKind::Chariox,
                    label: "Chariox".to_owned(),
                    app_id: None,
                    app_name: None,
                    agent_id: None,
                    agent_name: None,
                    room_title: None,
                    item_target: None,
                },
                delivery,
            ));
        }
        let muted = self.is_origin_muted(&notice.session_id, &notice.agent_id);
        let agent =
            room.and_then(|session| session.agents().iter().find(|a| a.id() == notice.agent_id));
        let room_title = room.map(session_display_title);
        if let Some(assistant) = room.and_then(|session| session.assistant()) {
            let assistant_delivery = if !notice.read && snoozed_until_ms.is_none() && !muted {
                PersonInboxDelivery::BannerAndSound
            } else {
                PersonInboxDelivery::CenterOnly
            };
            let label = assistant_origin_label(&assistant.name);
            return Some((
                PersonInboxCardOriginInfo {
                    kind: PersonInboxCardOriginKind::Assistant,
                    label: label.clone(),
                    app_id: None,
                    app_name: None,
                    agent_id: Some(notice.agent_id.clone()),
                    agent_name: Some(label),
                    room_title,
                    item_target: Some(PersonInboxItemTarget::OpenAssistant {
                        session_id: Some(notice.session_id.clone()),
                    }),
                },
                assistant_delivery,
            ));
        }
        if agent.is_some_and(|a| a.is_metaagent() || a.role() == AgentRole::Meta) {
            let assistant_delivery = if !notice.read && snoozed_until_ms.is_none() && !muted {
                PersonInboxDelivery::BannerAndSound
            } else {
                PersonInboxDelivery::CenterOnly
            };
            return Some((
                PersonInboxCardOriginInfo {
                    kind: PersonInboxCardOriginKind::Assistant,
                    label: "Assistant".to_owned(),
                    app_id: None,
                    app_name: None,
                    agent_id: Some(notice.agent_id.clone()),
                    agent_name: agent_name
                        .map(str::to_owned)
                        .or_else(|| Some("Assistant".to_owned())),
                    room_title,
                    item_target: Some(PersonInboxItemTarget::OpenAssistant {
                        session_id: Some(notice.session_id.clone()),
                    }),
                },
                assistant_delivery,
            ));
        }
        let delivery = if !notice.read && snoozed_until_ms.is_none() && !muted {
            PersonInboxDelivery::BannerAndSound
        } else {
            PersonInboxDelivery::CenterOnly
        };
        let label = match (agent_name, room_title.as_deref()) {
            (Some(agent_label), Some(room_label))
                if !agent_label.is_empty() && !room_label.is_empty() =>
            {
                format!("{agent_label} · {room_label}")
            }
            (Some(agent_label), _) if !agent_label.is_empty() => agent_label.to_owned(),
            (_, Some(room_label)) if !room_label.is_empty() => room_label.to_owned(),
            _ => "Agent".to_owned(),
        };
        Some((
            PersonInboxCardOriginInfo {
                kind: PersonInboxCardOriginKind::RoomAgent,
                label,
                app_id: None,
                app_name: None,
                agent_id: Some(notice.agent_id.clone()),
                agent_name: agent_name.map(str::to_owned),
                room_title,
                item_target: Some(PersonInboxItemTarget::OpenRoom {
                    session_id: notice.session_id.clone(),
                    agent_id: Some(notice.agent_id.clone()),
                }),
            },
            delivery,
        ))
    }

    fn build_app_rules(&self) -> Vec<AppNotificationRuleEntry> {
        let mut names = BTreeMap::<String, String>::new();
        names.insert(BUILTIN_PHONE_APP_ID.to_owned(), "Phone".to_owned());
        names.insert(BUILTIN_MESSAGES_APP_ID.to_owned(), "Messages".to_owned());
        for (app_id, display_name) in &self.installed_apps {
            names.insert(app_id.clone(), display_name.clone());
        }
        for app_id in self.state.app_rules.keys() {
            names
                .entry(app_id.clone())
                .or_insert_with(|| fallback_app_display_name(app_id));
        }
        let mut entries = names
            .into_iter()
            .map(|(app_id, display_name)| {
                let rule = self.effective_app_rule(&app_id);
                AppNotificationRuleEntry {
                    app_id,
                    display_name,
                    rule,
                }
            })
            .collect::<Vec<_>>();
        entries.sort_by(|left, right| {
            app_rule_sort_rank(&left.app_id)
                .cmp(&app_rule_sort_rank(&right.app_id))
                .then_with(|| left.display_name.cmp(&right.display_name))
                .then_with(|| left.app_id.cmp(&right.app_id))
        });
        entries
    }

    /// High-priority notices first, then newest first.
    fn response(self) -> LocalDaemonResponse {
        let (cards, mutes, app_rules) = self.into_parts();
        LocalDaemonResponse::PersonInbox {
            cards,
            mutes,
            app_rules,
        }
    }

    fn into_parts(
        self,
    ) -> (
        Vec<PersonInboxCard>,
        Vec<crate::local::PersonInboxOrigin>,
        Vec<crate::local::AppNotificationRuleEntry>,
    ) {
        let snoozed = |card_id: &str| self.state.snoozes.get(card_id).copied();
        let app_rules = self.build_app_rules();
        let mut cards = self
            .sessions
            .iter()
            .flat_map(|session| {
                session
                    .named_active_interactions()
                    .into_iter()
                    .filter(|interaction| {
                        needs_you_card(interaction)
                            && interaction_agent_is_live(session, interaction)
                    })
                    .map(|interaction| {
                        let snoozed_until_ms = snoozed(interaction.id());
                        let origin = self.interaction_origin(Some(session), &interaction);
                        let delivery = if snoozed_until_ms.is_some() {
                            PersonInboxDelivery::CenterOnly
                        } else {
                            PersonInboxDelivery::BannerAndSound
                        };
                        PersonInboxCard {
                            card_id: interaction.id().to_owned(),
                            session_id: session.id().to_owned(),
                            snoozed_until_ms,
                            origin,
                            delivery,
                            body: PersonInboxCardBody::NeedsYou {
                                interaction: Box::new(interaction),
                            },
                        }
                    })
            })
            .collect::<Vec<_>>();
        cards.extend(self.kernel_wide.iter().map(|(session_id, _, interaction)| {
            let card_id = interaction.id().to_owned();
            let snoozed_until_ms = snoozed(&card_id);
            let origin = self.interaction_origin(None, interaction);
            let delivery = if snoozed_until_ms.is_some() {
                PersonInboxDelivery::CenterOnly
            } else {
                PersonInboxDelivery::BannerAndSound
            };
            PersonInboxCard {
                card_id,
                session_id: session_id.clone(),
                snoozed_until_ms,
                origin,
                delivery,
                body: PersonInboxCardBody::NeedsYou {
                    interaction: Box::new(interaction.clone()),
                },
            }
        }));
        cards.extend(self.state.notices.iter().filter_map(|notice| {
            let card_type = notice_card_type(notice)?;
            let action = provider_account::action(notice)
                .or_else(|| sms::action(notice))
                .or_else(|| phone::action(notice))
                .or_else(|| app::action(notice))
                .or_else(|| device_action(notice, &self.kernel_id))
                .or_else(|| phone_sign_in::action(notice));
            let room = self
                .sessions
                .iter()
                .find(|session| session.id() == notice.session_id);
            let agent_name = room.and_then(|session| session.agent_display_name(&notice.agent_id));
            let snoozed_until_ms = snoozed(&notice.card_id);
            let (origin, delivery) = self.notice_origin_and_delivery(
                notice,
                action.as_ref(),
                room,
                agent_name.as_deref(),
                snoozed_until_ms,
            )?;
            let title = folded_title(notice, agent_name.as_deref());
            let body = folded_body(notice);
            Some(PersonInboxCard {
                card_id: notice.card_id.clone(),
                session_id: notice.session_id.clone(),
                snoozed_until_ms,
                origin,
                delivery,
                body: PersonInboxCardBody::Notice(PersonInboxNotice {
                    card_type: card_type.to_owned(),
                    agent_id: notice.agent_id.clone(),
                    agent_name,
                    title,
                    body,
                    origin: if provider_account::is_sign_in_notice(notice)
                        || sms::is_sms_notice(notice)
                        || phone::is_phone_notice(notice)
                        || app::is_app_notice(notice)
                        || is_host_app_notify(notice)
                        || notice.is_machine_notice()
                        || notice.is_app_notice()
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
                    seen_at_ms: notice.seen_at_ms,
                    folded: notice.folded,
                }),
            })
        }));
        cards.sort_by(|left, right| {
            sort_key(right)
                .cmp(&sort_key(left))
                .then_with(|| left.card_id.cmp(&right.card_id))
        });
        (cards, self.state.mutes, app_rules)
    }
}

fn app_rule_sort_rank(app_id: &str) -> u8 {
    match app_id {
        BUILTIN_PHONE_APP_ID => 0,
        BUILTIN_MESSAGES_APP_ID => 1,
        BUILTIN_MAIL_APP_ID => 2,
        _ => 3,
    }
}

fn fallback_app_display_name(app_id: &str) -> String {
    match app_id {
        BUILTIN_PHONE_APP_ID => "Phone".to_owned(),
        BUILTIN_MESSAGES_APP_ID => "Messages".to_owned(),
        BUILTIN_MAIL_APP_ID => "Mail".to_owned(),
        other => other.to_owned(),
    }
}

fn assistant_origin_label(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        "Assistant".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn session_display_title(session: &RuntimeSession) -> String {
    if let Some(alias) = session
        .alias()
        .map(str::trim)
        .filter(|alias| !alias.is_empty())
    {
        return alias.to_owned();
    }
    let workspace = session.workspace_id().trim();
    if let Some(leaf) = std::path::Path::new(workspace)
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        return leaf.to_owned();
    }
    session.id().to_owned()
}

/// Whether an open interaction is a card the person's Inbox lists as needing them. The person's
/// cards source (row 1223) fires for the same cards.
pub fn needs_you_card(interaction: &RuntimeInteraction) -> bool {
    crate::session::runtime_card_class(interaction.card_type()).is_some()
}

fn interaction_agent_is_live(session: &RuntimeSession, interaction: &RuntimeInteraction) -> bool {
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

/// What a card about this machine's own device offers. Off Linux nothing raises one.
#[cfg(any(
    all(target_os = "linux", not(chariox_device_unsupported)),
    test,
    feature = "test-support"
))]
use device::action as device_action;
#[cfg(not(any(
    all(target_os = "linux", not(chariox_device_unsupported)),
    test,
    feature = "test-support"
)))]
fn device_action(_notice: &StoredNotice, _kernel_id: &str) -> Option<PersonInboxNoticeAction> {
    None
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
    } else if phone::is_phone_notice(notice) {
        phone::action(notice)?;
        phone::CARD_TYPE
    } else if app::is_app_notice(notice) {
        app::action(notice)?;
        app::CARD_TYPE
    } else if notice.is_machine_notice() {
        cloud_machine::CARD_TYPE
    } else if !notice.session_id.is_empty()
        || notice.is_usage_alert_account()
        || notice.is_app_notice()
        || is_host_app_notify(notice)
    {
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

fn is_host_app_notify(notice: &StoredNotice) -> bool {
    notice.session_id.is_empty() && notice.agent_id.starts_with("app-notify:")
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

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Startup-recovery notices kept in memory when optional state files could not be read at start
//! (rows 2904 and 2906). Raised once per start for the kernel's owner and cleared automatically
//! once the unreadable file is repaired or moved aside.
use super::*;
use crate::durable_state::KERNEL_PRESENCE_NOTICE_PREFIX;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

#[derive(Debug)]
struct Warning {
    notice: StoredNotice,
    dismissed: bool,
    snoozed_until_ms: Option<u64>,
}

#[derive(Debug, Default)]
struct Cards {
    room_terminals: Option<Warning>,
    provider_accounts: Option<Warning>,
}

#[derive(Debug, Default)]
pub struct StartupRecoveryCards {
    active: AtomicBool,
    cards: Mutex<Cards>,
}

impl StartupRecoveryCards {
    fn sync_slot(
        slot: &mut Option<Warning>,
        kernel_id: &str,
        owner: &str,
        kind: &str,
        title: &str,
        body: Option<&str>,
        now_ms: u64,
    ) -> bool {
        match body {
            None => slot.take().is_some(),
            Some(sentence) => {
                if let Some(existing) = slot.as_ref() {
                    if existing.notice.owner_user_id == owner {
                        return false;
                    }
                }
                let agent_id = format!("{KERNEL_PRESENCE_NOTICE_PREFIX}{kernel_id}");
                *slot = Some(Warning {
                    notice: StoredNotice {
                        card_id: format!("{agent_id}:{kind}:{now_ms}"),
                        owner_user_id: owner.to_owned(),
                        session_id: String::new(),
                        agent_id,
                        title: title.to_owned(),
                        body: Some(sentence.to_owned()),
                        link: None,
                        priority: PersonInboxPriority::High,
                        created_at_ms: now_ms,
                        read: false,
                        seen_at_ms: None,
                        folded: 0,
                    },
                    dismissed: false,
                    snoozed_until_ms: None,
                });
                true
            }
        }
    }

    pub(super) fn include(&self, owner: &str, inbox: &mut PersonInboxState, now_ms: u64) {
        if !self.active.load(Ordering::Acquire) {
            return;
        }
        let cards = self.cards.lock().unwrap_or_else(PoisonError::into_inner);
        for warning in [
            cards.room_terminals.as_ref(),
            cards.provider_accounts.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if warning.dismissed || warning.notice.owner_user_id != owner {
                continue;
            }
            if let Some(until) = warning.snoozed_until_ms.filter(|until| *until > now_ms) {
                inbox.snoozes.insert(warning.notice.card_id.clone(), until);
            }
            inbox.notices.push(warning.notice.clone());
        }
    }

    pub(super) fn change(&self, id: &str, change: &InboxCardChange, now_ms: u64) -> bool {
        if !self.active.load(Ordering::Acquire) {
            return false;
        }
        let mut cards = self.cards.lock().unwrap_or_else(PoisonError::into_inner);
        let cards = &mut *cards;
        for warning in [
            cards.room_terminals.as_mut(),
            cards.provider_accounts.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            if warning.notice.card_id != id {
                continue;
            }
            match change {
                InboxCardChange::Read { read } => warning.notice.read = *read,
                InboxCardChange::Seen {} => {
                    warning.notice.seen_at_ms.get_or_insert(now_ms);
                }
                InboxCardChange::Snooze { until_ms } => warning.snoozed_until_ms = *until_ms,
                InboxCardChange::Dismiss {} => warning.dismissed = true,
                InboxCardChange::SignOut {} => return false,
            }
            return true;
        }
        false
    }
}

impl KernelRuntimeState {
    /// Synchronizes in-memory Inbox notices for unreadable saved terminals (row 2904) and
    /// unreadable saved provider accounts (row 2906). Raised once per start and cleared
    /// automatically once the underlying file recovers.
    pub fn observe_startup_recovery_notices(&self) {
        let terminals_degraded = self.owned.room_terminals.recovery_notice().is_some();
        let accounts_degraded = self.provider_account_profile_registry().is_unreadable();
        if !terminals_degraded
            && !accounts_degraded
            && !self
                .owned
                .startup_recovery_cards
                .active
                .load(Ordering::Acquire)
        {
            return;
        }
        if terminals_degraded {
            self.owned.room_terminals.retry_pending_recovery();
        }
        if accounts_degraded {
            let _ = self
                .provider_account_profile_registry()
                .try_reload_if_unreadable();
        }
        let terminal_title = crate::session::runtime_card_copy(
            "notify_person_notice_origin_agent",
            "room_terminals_unreadable_title",
        )
        .unwrap_or("Some saved terminals could not be loaded");
        let terminal_body = self.owned.room_terminals.recovery_notice().map(|fallback| {
            crate::session::runtime_card_copy(
                "notify_person_notice_origin_agent",
                "room_terminals_unreadable_body",
            )
            .unwrap_or(fallback)
        });
        let accounts_title = crate::session::runtime_card_copy(
            "notify_person_notice_origin_agent",
            "provider_accounts_unreadable_title",
        )
        .unwrap_or("Saved provider accounts could not be read");
        let accounts_body = self
            .provider_account_profile_registry()
            .unreadable_notice()
            .map(|fallback| {
                crate::session::runtime_card_copy(
                    "notify_person_notice_origin_agent",
                    "provider_accounts_unreadable_body",
                )
                .unwrap_or(fallback)
            });
        let owner = self.provider_account_authority_owner_user_id(&self.kernel_owner_user_id());
        let kernel_id = self.provider_login_kernel_id();
        let now = unix_epoch_ms();
        let mut cards = self
            .owned
            .startup_recovery_cards
            .cards
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let cards_ref = &mut *cards;
        let changed = StartupRecoveryCards::sync_slot(
            &mut cards_ref.room_terminals,
            &kernel_id,
            &owner,
            "room_terminals_unreadable",
            terminal_title,
            terminal_body,
            now,
        ) | StartupRecoveryCards::sync_slot(
            &mut cards_ref.provider_accounts,
            &kernel_id,
            &owner,
            "provider_accounts_unreadable",
            accounts_title,
            accounts_body,
            now,
        );
        self.owned.startup_recovery_cards.active.store(
            cards_ref.room_terminals.is_some() || cards_ref.provider_accounts.is_some(),
            Ordering::Release,
        );
        drop(cards);
        if changed {
            self.record_person_inbox_change();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_profile::{
        ProviderAccountProfileRegistry, PROVIDER_ACCOUNTS_CLOSED_NOTICE,
        PROVIDER_ACCOUNTS_UNREADABLE_CODE,
    };
    use crate::app::{DaemonApp, KernelSessionService};
    use crate::config::DaemonConfig;
    use crate::local::{
        ListProviderAccountProfilesRequest, LocalDaemonRequest, PersonInboxCardBody,
        PersonInboxNoticeOrigin, SetInboxCardStateRequest,
    };
    use crate::runtime::command::KernelCaller;
    use crate::runtime::provider_account_control::execute_provider_account_request;
    use crate::session::DEFAULT_LOCAL_USER_ID;
    use crate::test_support::TestWorktree;
    use chariox_kernel_base::transport::kernel_protocol::map_kernel_error;

    fn runtime_from_app(app: DaemonApp) -> KernelRuntimeState {
        let config_projection = app.config_projection_store();
        let session_store = app.session_state_store();
        let agent_store = app.agents().clone();
        let attachment_store = app.attachments().clone();
        let provider_store = app.providers().clone();
        let provider_process_tracking = app.provider_process_tracking_store();
        let slice_store = app.slices();
        let session_projection = app.session_state_projection_store();
        let provider_run_projection = app.provider_run_projection_store();
        let operational_history_store = app.operational_history_store();
        let durable_state_store = app.durable_state_store();
        let prompt_state_owner = app.prompt_state_owner();
        let active_turns = app.active_turn_store();
        let prompt_activity = app.prompt_activity_store();
        let prompt_workspace_claims = app.prompt_workspace_claim_store();
        let structured_output_records = app.structured_output_record_store();
        let terminal_stream = app.terminal_stream_store();
        let workflow_design_events = app.workflow_design_event_store();
        let metaagent_events = app.metaagent_event_store();
        let workspace_coordinator = app.workspace_coordinator();
        KernelRuntimeState::new_with_owned_state(
            Arc::new(tokio::sync::Mutex::new(app)),
            config_projection,
            session_store,
            agent_store,
            attachment_store,
            provider_store,
            provider_process_tracking,
            slice_store,
            session_projection,
            provider_run_projection,
            operational_history_store,
            durable_state_store,
            prompt_state_owner,
            active_turns,
            prompt_activity,
            prompt_workspace_claims,
            structured_output_records,
            terminal_stream,
            workflow_design_events,
            metaagent_events,
            workspace_coordinator,
        )
    }

    fn startup_recovery_cards(
        runtime: &KernelRuntimeState,
        caller: &KernelCaller,
    ) -> Vec<PersonInboxCard> {
        let LocalDaemonResponse::PersonInbox { cards, .. } =
            execute_person_inbox_request(runtime, caller).unwrap()
        else {
            panic!("expected PersonInbox response");
        };
        cards
            .into_iter()
            .filter(|card| {
                card.card_id.contains(":room_terminals_unreadable:")
                    || card.card_id.contains(":provider_accounts_unreadable:")
            })
            .collect()
    }

    #[tokio::test]
    async fn row2904_unreadable_terminal_surfaces_inbox_notice_once_and_clears_on_repair() {
        let root = TestWorktree::new("r2904-inbox-notice");
        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path =
            Some(root.path().join("kernel/state.db").display().to_string());
        let room_id = {
            let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
            let (session, _) = KernelSessionService::new(&mut app)
                .create_session(root.session_request())
                .unwrap();
            config = app.config.clone();
            session.id().to_owned()
        };
        let terminals_root = config.private_runtime_state_root().join("room-terminals");
        std::fs::create_dir_all(&terminals_root).unwrap();
        let bad_path = terminals_root.join("term-bad.json");
        std::fs::write(&bad_path, b"{\"terminal_id\": \"term-bad\", broken").unwrap();

        let runtime = runtime_from_app(DaemonApp::bootstrap(config.clone()).unwrap());
        let owner = KernelCaller::default();
        let guest = KernelCaller {
            user_id: Some("guest-user".to_owned()),
            ..KernelCaller::default()
        };

        let owner_cards = startup_recovery_cards(&runtime, &owner);
        assert_eq!(
            owner_cards.len(),
            1,
            "owner sees one terminal recovery notice"
        );
        let card_id = owner_cards[0].card_id.clone();
        let PersonInboxCardBody::Notice(notice) = &owner_cards[0].body else {
            panic!("expected Notice card");
        };
        assert_eq!(notice.origin, PersonInboxNoticeOrigin::Kernel);
        let expected_notice = runtime
            .owned
            .room_terminals
            .recovery_notice()
            .expect("terminal service must report degraded notice");
        assert_eq!(notice.body.as_deref(), Some(expected_notice));
        assert!(
            startup_recovery_cards(&runtime, &guest).is_empty(),
            "guest must not see machine startup recovery notice"
        );

        // Repeated Inbox reads keep the single card rather than duplicating it.
        let again = startup_recovery_cards(&runtime, &owner);
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].card_id, card_id);

        // Repairing the damaged file removes the notice automatically on the next Inbox read.
        let repaired = serde_json::to_vec(&serde_json::json!({
            "terminal_id": "term-bad",
            "scope": "room",
            "session_id": room_id,
            "title": "restored terminal",
            "program": "sh",
            "working_directory": "/tmp",
            "cols": 80,
            "rows": 24,
            "opened_by": { "kind": "user" },
            "command": null,
            "user_interacted": false,
            "created_at_ms": 100,
            "ended": null,
            "scrollback_text": "ok",
            "screen_text": "ok"
        }))
        .unwrap();
        std::fs::write(&bad_path, repaired).unwrap();
        assert!(
            startup_recovery_cards(&runtime, &owner).is_empty(),
            "notice must clear automatically once the damaged file is repaired"
        );

        // In a fresh start with a damaged file, dismissing the notice keeps it dismissed for that start.
        std::fs::write(&bad_path, b"broken again").unwrap();
        drop(runtime);
        let runtime2 = runtime_from_app(DaemonApp::bootstrap(config).unwrap());
        let cards2 = startup_recovery_cards(&runtime2, &owner);
        assert_eq!(cards2.len(), 1);
        execute_set_inbox_card_state(
            &runtime2,
            SetInboxCardStateRequest {
                card_ids: vec![cards2[0].card_id.clone()],
                change: InboxCardChange::Dismiss {},
            },
            &owner,
        )
        .unwrap();
        assert!(
            startup_recovery_cards(&runtime2, &owner).is_empty(),
            "dismissed notice must stay hidden for the rest of this start"
        );
    }

    #[tokio::test]
    async fn row2906_unreadable_accounts_surfaces_inbox_notice_and_bare_client_refusal() {
        let root = TestWorktree::new("r2906-inbox-notice");
        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path =
            Some(root.path().join("kernel/state.db").display().to_string());
        let accounts_path = {
            let app = DaemonApp::bootstrap(config.clone()).unwrap();
            config = app.config.clone();
            config.account_profile_registry_path()
        };
        let backup_path = root.path().join("healthy-provider-accounts.json");
        {
            let seed = ProviderAccountProfileRegistry::open(&backup_path).unwrap();
            seed.migrate_effective_defaults(DEFAULT_LOCAL_USER_ID, root.path())
                .unwrap();
        }
        std::fs::write(&accounts_path, b"not valid json").unwrap();

        let runtime = runtime_from_app(DaemonApp::bootstrap(config).unwrap());
        let owner = KernelCaller::default();
        let guest = KernelCaller {
            user_id: Some("guest-user".to_owned()),
            ..KernelCaller::default()
        };

        let owner_cards = startup_recovery_cards(&runtime, &owner);
        assert_eq!(
            owner_cards.len(),
            1,
            "owner sees one provider accounts notice"
        );
        let PersonInboxCardBody::Notice(notice) = &owner_cards[0].body else {
            panic!("expected Notice card");
        };
        assert_eq!(notice.origin, PersonInboxNoticeOrigin::Kernel);
        assert_eq!(
            notice.body.as_deref(),
            Some(PROVIDER_ACCOUNTS_CLOSED_NOTICE)
        );
        assert!(startup_recovery_cards(&runtime, &guest).is_empty());

        // Real client account request returns the bare sentence under its typed error code.
        let err = execute_provider_account_request(
            &runtime,
            DEFAULT_LOCAL_USER_ID,
            LocalDaemonRequest::ListProviderAccountProfiles(ListProviderAccountProfilesRequest {
                provider: None,
            }),
        )
        .await
        .expect_err("accounts request must refuse while unreadable");
        let wire = map_kernel_error(&err);
        assert_eq!(wire.code, PROVIDER_ACCOUNTS_UNREADABLE_CODE);
        assert_eq!(wire.message, PROVIDER_ACCOUNTS_CLOSED_NOTICE);

        // Restoring the file makes the client request succeed and clears the Inbox notice.
        let before_seq = runtime.person_inbox_change_sequence();
        std::fs::copy(&backup_path, &accounts_path).unwrap();
        let listed = execute_provider_account_request(
            &runtime,
            DEFAULT_LOCAL_USER_ID,
            LocalDaemonRequest::ListProviderAccountProfiles(ListProviderAccountProfilesRequest {
                provider: None,
            }),
        )
        .await
        .expect("accounts request must recover automatically once file is restored");
        assert!(matches!(
            listed,
            LocalDaemonResponse::ProviderAccountProfilesListed { .. }
        ));
        assert!(
            runtime.person_inbox_change_sequence() > before_seq,
            "clearing the recovery notice must notify open Inbox clients"
        );
        assert!(startup_recovery_cards(&runtime, &owner).is_empty());
    }

    #[test]
    fn startup_recovery_card_copy_is_registered() {
        let registry: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../../docs/runtime-card-types.json"
        ))
        .unwrap();
        let copy = registry
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["type"] == "notify_person_notice_origin_agent")
            .map(|entry| &entry["copy"])
            .expect("notify_person_notice_origin_agent is registered");
        for key in [
            "room_terminals_unreadable_title",
            "room_terminals_unreadable_body",
            "provider_accounts_unreadable_title",
            "provider_accounts_unreadable_body",
        ] {
            let expected = copy[key]
                .as_str()
                .unwrap_or_else(|| panic!("{key} must be registered in runtime-card-types.json"));
            assert_eq!(
                crate::session::runtime_card_copy("notify_person_notice_origin_agent", key),
                Some(expected)
            );
        }
    }
}

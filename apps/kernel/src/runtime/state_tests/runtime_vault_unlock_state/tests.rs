// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

fn resolution(
    choice_id: Option<&str>,
    reply: Option<&str>,
) -> super::super::PendingInteractionResolution {
    super::super::PendingInteractionResolution {
        status: "answered",
        choice_id: choice_id.map(ToOwned::to_owned),
        reply: reply.map(ToOwned::to_owned),
        files: Vec::new(),
        withdrawn: false,
        site_login: false,
    }
}

// An unlocked Vault raises no card: managing it returns its state, and extending it is the
// agent's own action that returns the new state.
#[tokio::test]
async fn managing_an_unlocked_vault_raises_no_card_and_returns_its_state() {
    let workspace = crate::test_support::TestWorktree::new("vault-manage-no-card");
    let private_state = crate::test_support::TestWorktree::new("vault-manage-no-card-state");
    let path = private_state.path().join("vault.json");
    crate::secret::create_chariox_encrypted_vault_for_test(&path, "test passphrase").unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = path.display().to_string();
    let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request())
        .unwrap();
    let state = super::super::workflow_prompt_queue_owned_state::tests::runtime_state_from_app(app);
    for (action, expected) in [
        (None, "status"),
        (Some("status"), "status"),
        (Some("extend"), "extended_30m"),
        (Some("extend_60m"), "extended_60m"),
    ] {
        crate::secret::unlock_chariox_encrypted_vault(
            &path,
            "test passphrase",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        let managed = state
            .manage_credential_vault(session.id(), agent.id(), action)
            .await
            .unwrap_or_else(|error| panic!("{action:?}: {error}"));
        assert_eq!(managed.action, expected);
        assert!(managed.status.unlocked, "{action:?}");
        assert!(
            state
                .owned
                .session_store
                .get_session(session.id())
                .unwrap()
                .active_interaction_for_agent(agent.id())
                .is_none(),
            "{action:?} raised a card"
        );
    }
    let refused = state
        .manage_credential_vault(session.id(), agent.id(), Some("dance"))
        .await
        .expect_err("an unknown action is refused");
    assert!(
        refused.to_string().contains("unsupported vault action"),
        "{refused}"
    );
    crate::secret::lock_chariox_encrypted_vault(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
}

// A session created before this kernel was enrolled is owned by `local`;
// after a restart its Vault decision must still be answered by the person
// the kernel is enrolled for, and by nobody else.
// VUI-2: an unlock somewhere else answers the open card "unlocked" and names where.
#[tokio::test]
async fn an_unlock_elsewhere_answers_the_open_card_as_unlocked_naming_where() {
    let workspace = crate::test_support::TestWorktree::new("vault-unlocked-elsewhere");
    let private_state = crate::test_support::TestWorktree::new("vault-unlocked-elsewhere-state");
    let path = private_state.path().join("vault.json");
    crate::secret::create_chariox_encrypted_vault_for_test(&path, "test passphrase").unwrap();
    crate::secret::lock_chariox_encrypted_vault(&path).unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = path.display().to_string();
    let mut app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request())
        .unwrap();
    let state = super::super::workflow_prompt_queue_owned_state::tests::runtime_state_from_app(app);
    let card = vault_passphrase_interaction(
        &requester(None, None),
        agent.id(),
        "vault-unlock-test",
        &config.user_config.credential_vault,
    );
    let answer = state
        .create_terminal_credential_interaction(session.id(), card.clone())
        .unwrap();
    state
        .owned
        .settle_vault_unlocked(
            session.id(),
            card.id(),
            crate::local::VaultUnlockSurface::VaultWindow,
        )
        .unwrap();
    let resolution = answer.await.unwrap();
    assert_eq!(
        (
            resolution.status,
            resolution.choice_id.as_deref(),
            resolution.reply.as_deref()
        ),
        ("answered", Some("unlocked"), Some("vault_window"))
    );
    assert!(state
        .owned
        .session_store
        .get_session(session.id())
        .unwrap()
        .active_interaction_for_agent(agent.id())
        .is_none());
    std::fs::remove_file(&path).unwrap();
}

// An agent's Vault tool waits on the card for the whole tool budget. When nobody answers in
// time the card stays open in the Room; the call says so, and the card still unlocks later.
#[tokio::test(start_paused = true)]
async fn a_vault_tool_waits_its_budget_and_leaves_the_card_open_for_the_person() {
    let workspace = crate::test_support::TestWorktree::new("vault-tool-budget");
    let private_state = crate::test_support::TestWorktree::new("vault-tool-budget-state");
    let path = private_state.path().join("vault.json");
    crate::secret::create_chariox_encrypted_vault_for_test(&path, "test passphrase").unwrap();
    crate::secret::lock_chariox_encrypted_vault(&path).unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.unlock_policy =
        crate::config::CredentialVaultUnlockPolicy::Ttl;
    config.user_config.credential_vault.path = path.display().to_string();
    let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request())
        .unwrap();
    let state = super::super::workflow_prompt_queue_owned_state::tests::runtime_state_from_app(app);
    let card_of = |state: &KernelRuntimeState| {
        state
            .owned
            .session_store
            .get_session(session.id())
            .unwrap()
            .active_interaction_for_agent(agent.id())
            .cloned()
    };
    for operation in ["vault_use_env", "vault_write_file", "vault_copy"] {
        let call = state.ensure_vault_unlocked_for_agent(session.id(), agent.id(), operation);
        tokio::pin!(call);
        tokio::select! {
            result = &mut call => panic!("{operation} must wait for the person: {:?}", result.err()),
            () = tokio::time::sleep(std::time::Duration::from_secs(61)) => {},
        }
        assert!(card_of(&state).is_some(), "{operation} shows the card");
        let refusal = tokio::time::timeout(std::time::Duration::from_secs(230), &mut call)
            .await
            .expect("the call ends within its tool budget")
            .expect_err("an unanswered unlock does not open the Vault");
        let message = refusal.to_string();
        assert!(
            message.contains("The Vault is locked")
                && message.contains("unlock card is open in this Room")
                && message.contains("again"),
            "{operation}: {message}"
        );
        assert!(
            card_of(&state).is_some(),
            "{operation} leaves the card open"
        );
    }
    // One card served all three calls, and it still unlocks the Vault.
    let card = card_of(&state).unwrap();
    state
        .resolve_terminal_runtime_interaction(
            session.id(),
            card.id(),
            "passphrase",
            Some("test passphrase"),
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
        )
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !crate::secret::chariox_encrypted_vault_status(&path)
            .unwrap()
            .unlocked
            || card_of(&state).is_some()
        {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the open card unlocks the Vault after its callers gave up");
    let _ = state
        .ensure_vault_unlocked_for_agent(session.id(), agent.id(), "vault_use_env")
        .await
        .expect("the next call finds the Vault unlocked");
    crate::secret::lock_chariox_encrypted_vault(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
}

// The kernel withdrawing the card (it stops, or the Room ends) is not the person's cancel:
// what waited on the card stays to ask again.
#[test]
fn a_withdrawn_unlock_card_is_not_a_cancel() {
    let card = unlock_card(crate::config::CredentialVaultUnlockPolicy::Ttl);
    let withdrawn = super::super::PendingInteractionResolution {
        status: "timed_out",
        choice_id: None,
        reply: None,
        withdrawn: false,
        files: Vec::new(),
        site_login: false,
    };
    assert!(matches!(
        vault_unlock_answer(&card, withdrawn, "test"),
        Err(DaemonError::VaultUnlock {
            code: "vault_unlock_card_closed",
            retryable: true,
            ..
        })
    ));
    assert!(matches!(
        vault_unlock_answer(&card, resolution(Some("cancel"), None), "test"),
        Err(DaemonError::VaultUnlock {
            code: "vault_unlock_declined",
            ..
        })
    ));
}

// The card belongs to the Room, not to the turn that first needed the Vault: the end of that
// turn leaves it waiting for the person.
#[tokio::test]
async fn the_unlock_card_outlives_the_turn_that_raised_it() {
    let workspace = crate::test_support::TestWorktree::new("vault-card-turn");
    let private_state = crate::test_support::TestWorktree::new("vault-card-turn-state");
    let path = private_state.path().join("vault.json");
    crate::secret::create_chariox_encrypted_vault_for_test(&path, "test passphrase").unwrap();
    crate::secret::lock_chariox_encrypted_vault(&path).unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = path.display().to_string();
    let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request())
        .unwrap();
    let state = super::super::workflow_prompt_queue_owned_state::tests::runtime_state_from_app(app);
    let room = state.owned.session_store.get_session(session.id()).unwrap();
    state
        .owned
        .prompt_state_owner
        .submit_prepared_prompt(
            &room,
            crate::session::PromptQueueItem::new(
                "turn-needing-the-vault",
                "attachment-1",
                agent.id(),
                "use the Vault",
                crate::session::PromptStatus::Running,
            ),
            false,
        )
        .unwrap();
    let (active, _) = state
        .owned
        .prompt_state_owner
        .state_parts(&room, agent.id());
    assert!(active.is_some(), "the agent is in a turn");
    state
        .owned
        .mirror_prompt_owner_agent_state(session.id(), agent.id())
        .unwrap();
    let call = {
        let (state, session_id, agent_id) = (
            state.clone(),
            session.id().to_owned(),
            agent.id().to_owned(),
        );
        tokio::spawn(async move {
            state
                .ensure_vault_unlocked_for_agent(&session_id, &agent_id, "vault_use_env")
                .await
                .map(drop)
        })
    };
    let card = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(card) = state
                .owned
                .session_store
                .get_session(session.id())
                .unwrap()
                .active_interaction_for_agent(agent.id())
                .cloned()
            {
                return card;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the use raises the Room's card");
    let lifetime = state
        .owned
        .pending_interactions
        .write()
        .get(card.id())
        .and_then(|pending| pending.agent_lifetime.clone())
        .expect("the card names its agent");
    assert_eq!(
        (
            lifetime.prompt_id,
            lifetime.provider_run_id,
            lifetime.native_turn_id
        ),
        (None, None, None),
        "the card is not bound to the agent's turn"
    );
    call.abort();
    std::fs::remove_file(&path).unwrap();
}

// Vault "ask every time": two Rooms each have an agent start waiting on its own unlock
// card. A "just this once" unlock serves exactly one of those starts, whether the owner
// answers one card or unlocks once from a window; the other Room's card stays open.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_once_unlock_serves_one_room_and_leaves_the_other_rooms_card_open() {
    let workspace_a = crate::test_support::TestWorktree::new("vault-once-room-a");
    let workspace_b = crate::test_support::TestWorktree::new("vault-once-room-b");
    let private_state = crate::test_support::TestWorktree::new("vault-once-rooms-state");
    let path = private_state.path().join("vault.json");
    crate::secret::create_chariox_encrypted_vault_for_test(&path, "test passphrase").unwrap();
    crate::secret::lock_chariox_encrypted_vault(&path).unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = path.display().to_string();
    config.user_config.credential_vault.unlock_policy =
        crate::config::CredentialVaultUnlockPolicy::Always;
    let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
    let (room_a, agent_a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace_a.session_request())
        .unwrap();
    let (room_b, agent_b) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace_b.session_request())
        .unwrap();
    let state = super::super::workflow_prompt_queue_owned_state::tests::runtime_state_from_app(app);
    let owner = room_a.owner_user_id().to_owned();
    let rooms = [
        (room_a.id().to_owned(), agent_a.id().to_owned()),
        (room_b.id().to_owned(), agent_b.id().to_owned()),
    ];
    // An agent start in a Room that needs the Vault.
    let start = |room: usize| {
        let state = state.clone();
        let (session_id, agent_id) = rooms[room].clone();
        tokio::spawn(async move {
            state
                .ensure_vault_unlocked_for_agent(&session_id, &agent_id, "launch provider")
                .await
        })
    };
    let card = |room: usize| {
        let (session_id, agent_id) = &rooms[room];
        state
            .owned
            .session_store
            .get_session(session_id)
            .unwrap()
            .active_interaction_for_agent(agent_id)
            .map(|card| card.id().to_owned())
    };
    let open_card = |room: usize| async move {
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            loop {
                if let Some(id) = card(room) {
                    return id;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the Room shows its unlock card")
    };
    let settle = || tokio::time::sleep(std::time::Duration::from_millis(500));
    let mut wrong = Vec::new();

    // 1. The owner answers Room A's card with "Just this once".
    let mut starts = [start(0), start(1)];
    let card_a = open_card(0).await;
    open_card(1).await;
    state
        .resolve_terminal_runtime_interaction(
            &rooms[0].0,
            &card_a,
            "unlock_once",
            Some("test passphrase"),
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
        )
        .await
        .unwrap();
    let guard_a = tokio::time::timeout(std::time::Duration::from_secs(20), &mut starts[0])
        .await
        .expect("Room A's start goes on after its card is answered")
        .unwrap()
        .expect("Room A's start has the Vault");
    settle().await;
    if starts[1].is_finished() {
        wrong.push("card answer: Room A's \"once\" let Room B's start go on too".to_owned());
    }
    if card(1).is_none() {
        wrong.push("card answer: Room A's \"once\" closed Room B's card".to_owned());
    }
    drop(guard_a);
    settle().await;
    if starts[1].is_finished() {
        starts[1] = start(1);
    }

    // 2. Both Rooms wait again; the owner unlocks once from a window (the staging probe's
    //    `UnlockCredentialVault { duration: once, surface: terminal }`).
    starts[0] = start(0);
    open_card(0).await;
    open_card(1).await;
    state
        .unlock_credential_vault_for_owner(
            &owner,
            crate::local::UnlockCredentialVaultRequest {
                passphrase: crate::local::VaultPassphrase::new("test passphrase"),
                duration: crate::local::VaultUnlockDuration::Once,
                surface: crate::local::VaultUnlockSurface::Terminal,
            },
        )
        .await
        .unwrap();
    settle().await;
    let still_asking = (0..2).filter(|&room| card(room).is_some()).count();
    let mut waiting = Vec::new();
    let mut went_on = 0;
    for (room, start) in starts.into_iter().enumerate() {
        if start.is_finished() {
            // The guard of a start that has the Vault stays held until both are counted.
            waiting.push((room, None, Some(start.await.unwrap())));
        } else {
            waiting.push((room, Some(start), None));
        }
    }
    for (_, _, result) in &waiting {
        if matches!(result, Some(Ok(_))) {
            went_on += 1;
        }
    }
    if (went_on, still_asking) != (1, 1) {
        wrong.push(format!(
            "window unlock: one \"once\" unlock gave the Vault to {went_on} of 2 Rooms' \
                 starts and left {still_asking} of 2 cards open (expected 1 and 1)"
        ));
    }

    for (room, start, result) in waiting {
        drop(result);
        let Some(start) = start else { continue };
        if let Some(id) = card(room) {
            let _ = state
                .resolve_terminal_runtime_interaction(
                    &rooms[room].0,
                    &id,
                    "cancel",
                    None,
                    Some(crate::session::DEFAULT_LOCAL_USER_ID),
                )
                .await;
        }
        let _ = tokio::time::timeout(std::time::Duration::from_secs(20), start).await;
    }
    let _ = crate::secret::lock_chariox_encrypted_vault(&path);
    std::fs::remove_file(&path).unwrap();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[tokio::test(start_paused = true)]
async fn wrong_passphrase_retry_cases() {
    // PCD-04: a wrong passphrase asks again in a card that says so; the agent's operation waits and then goes on.
    {
        eprintln!("case: a_wrong_passphrase_asks_again_instead_of_failing_the_agents_operation");
        wrong_passphrase_retry(false).await;
    }
    {
        eprintln!("case: a_wrong_passphrase_keeps_the_card_open_past_the_tool_budget");
        wrong_passphrase_retry(true).await;
    }
}

// PCD-04: clients never see the card leave while the passphrase is checked; the refusal arrives in the same card.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wrong_passphrase_keeps_one_card_on_screen() {
    let workspace = crate::test_support::TestWorktree::new("vault-one-card");
    let private_state = crate::test_support::TestWorktree::new("vault-one-card-state");
    let path = private_state.path().join("vault.json");
    crate::secret::create_chariox_encrypted_vault_for_test(&path, "test passphrase").unwrap();
    crate::secret::lock_chariox_encrypted_vault(&path).unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = path.display().to_string();
    let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request())
        .unwrap();
    let state = super::super::workflow_prompt_queue_owned_state::tests::runtime_state_from_app(app);
    let (session_id, agent_id) = (session.id().to_owned(), agent.id().to_owned());
    let asking = {
        let (state, session_id, agent_id) = (state.clone(), session_id.clone(), agent_id.clone());
        tokio::spawn(async move {
            state
                .ensure_vault_unlocked_for_agent(&session_id, &agent_id, "runtime_tool_test")
                .await
                .map(|_| ())
        })
    };
    let visible = {
        let (state, session_id, agent_id) = (state.clone(), session_id.clone(), agent_id.clone());
        move || {
            state
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap()
                .active_interactions()
                .iter()
                .filter(|card| card.agent_id() == Some(agent_id.as_str()))
                .cloned()
                .collect::<Vec<_>>()
        }
    };
    let first = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            if let Some(card) = visible().pop() {
                return card;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the Vault card is on screen");
    let sampling = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let sampler = {
        let (visible, sampling) = (visible.clone(), sampling.clone());
        tokio::spawn(async move {
            let mut seen: Vec<Vec<(String, bool, usize)>> = Vec::new();
            while sampling.load(std::sync::atomic::Ordering::SeqCst) {
                let now = visible()
                    .iter()
                    .map(|card| {
                        (
                            card.id().to_owned(),
                            card.message()
                                .starts_with("That is not the Vault passphrase"),
                            card.message().lines().count(),
                        )
                    })
                    .collect::<Vec<_>>();
                if seen.last() != Some(&now) {
                    seen.push(now);
                }
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
            seen
        })
    };
    let answer = |passphrase: &'static str| {
        let (state, session_id, id) = (state.clone(), session_id.clone(), first.id().to_owned());
        async move {
            state
                .resolve_terminal_runtime_interaction(
                    &session_id,
                    &id,
                    "unlock_kernel",
                    Some(passphrase),
                    Some(crate::session::DEFAULT_LOCAL_USER_ID),
                )
                .await
        }
    };
    answer("not the passphrase").await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !visible().pop().is_some_and(|card| {
            card.message()
                .starts_with("That is not the Vault passphrase")
        }) {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the refusal shows in the card");
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    sampling.store(false, std::sync::atomic::Ordering::SeqCst);
    let seen = sampler.await.unwrap();
    assert!(
        seen.iter().all(|cards| cards.len() == 1),
        "a client saw no card or two cards: {seen:?}"
    );
    assert!(
        seen.iter().all(|cards| cards[0].0 == first.id()),
        "the refusal came in another card: {seen:?}"
    );
    assert!(
        seen.iter()
            .all(|cards| cards[0].2 == first.message().lines().count()),
        "the refusal changed the card's line count, so the card moves: {seen:?}"
    );
    assert_eq!(visible().len(), 1);
    assert!(!asking.is_finished(), "the agent's operation still waits");
    answer("test passphrase").await.unwrap();
    asking
        .await
        .unwrap()
        .expect("the right passphrase after a wrong one still unlocks");
    assert!(visible().is_empty(), "the unlock closes the card");
    assert!(
        crate::secret::chariox_encrypted_vault_status(&path)
            .unwrap()
            .unlocked
    );
    std::fs::remove_file(&path).unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_expired_vault_wait_ignores_a_queued_answer() {
    let workspace = crate::test_support::TestWorktree::new("vault-queued-answer");
    let mut app =
        crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request())
        .unwrap();
    let state = super::super::workflow_prompt_queue_owned_state::tests::runtime_state_from_app(app);
    let config = state
        .owned
        .config_projection
        .snapshot()
        .user_config
        .credential_vault;
    let interaction = vault_passphrase_interaction(
        &state.vault_requester(session.id(), agent.id()),
        agent.id(),
        "vault-unlock-test",
        &config,
    );
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(1);
    let waiting = state.await_vault_interaction_until(
        session.id(),
        interaction.clone(),
        "runtime_tool_test",
        "vault unlock",
        Some(deadline),
    );
    tokio::pin!(waiting);
    tokio::select! {
        result = &mut waiting => panic!("must await a reply: {result:?}"),
        () = async {
            loop {
                if state.owned.session_store.get_session(session.id()).unwrap()
                    .active_interaction_for_agent(agent.id()).is_some() { break }
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        } => {}
    }
    // Hold the waiter unpolled while the owner reply is queued after its budget.
    tokio::time::advance(std::time::Duration::from_secs(2)).await;
    state
        .resolve_terminal_runtime_interaction(
            session.id(),
            interaction.id(),
            "passphrase",
            Some("fixture reply"),
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
        )
        .await
        .unwrap();
    let resolution = waiting.await.unwrap();
    assert_eq!(resolution.status, "timed_out");
    assert!(
        resolution.reply.is_none(),
        "an expired waiter must discard the queued passphrase"
    );
}

#[tokio::test]
async fn joined_vault_unlock_cases() {
    // Two agents of one Room need the locked Vault: the second joins the first one's card, and
    // the card's end answers both.
    {
        eprintln!("case: a_second_use_in_the_room_joins_the_open_card");
        joined_vault_unlock(true).await;
    }
    {
        eprintln!("case: a_cancelled_card_refuses_every_use_that_joined_it");
        joined_vault_unlock(false).await;
    }
}

async fn joined_vault_unlock(unlock: bool) {
    let workspace = crate::test_support::TestWorktree::new("vault-room-join");
    let private_state = crate::test_support::TestWorktree::new("vault-room-join-state");
    let path = private_state.path().join("vault.json");
    crate::secret::create_chariox_encrypted_vault_for_test(&path, "test passphrase").unwrap();
    crate::secret::lock_chariox_encrypted_vault(&path).unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = path.display().to_string();
    let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
    let (session, first_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request())
        .unwrap();
    let second_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(crate::agent::CreateAgentRequest::new(
            session.id(),
            "dev-stub",
        ))
        .unwrap();
    let state = super::super::workflow_prompt_queue_owned_state::tests::runtime_state_from_app(app);
    let cards = || {
        state
            .owned
            .session_store
            .get_session(session.id())
            .unwrap()
            .active_interactions()
            .iter()
            .filter(|card| card.id().starts_with("vault-unlock-"))
            .cloned()
            .collect::<Vec<_>>()
    };
    let use_vault = |agent_id: String| {
        let state = state.clone();
        let session_id = session.id().to_owned();
        tokio::spawn(async move {
            state
                .ensure_vault_unlocked_for_agent(&session_id, &agent_id, "vault_generate")
                .await
                .map(drop)
        })
    };
    let first = use_vault(first_agent.id().to_owned());
    let card = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(card) = cards().into_iter().next() {
                return card;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the first use raises the Room's card");
    let second = use_vault(second_agent.id().to_owned());
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(
        cards()
            .iter()
            .map(|card| card.id().to_owned())
            .collect::<Vec<_>>(),
        vec![card.id().to_owned()],
        "the second use joins the open card"
    );
    assert!(!first.is_finished() && !second.is_finished());
    let (choice, reply) = if unlock {
        ("passphrase", Some("test passphrase"))
    } else {
        ("cancel", None)
    };
    state
        .resolve_terminal_runtime_interaction(
            session.id(),
            card.id(),
            choice,
            reply,
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
        )
        .await
        .unwrap();
    for call in [first, second] {
        let result = tokio::time::timeout(std::time::Duration::from_secs(10), call)
            .await
            .expect("the card's end answers every use that joined it")
            .unwrap();
        if unlock {
            result.expect("both uses go on after the unlock");
        } else {
            assert!(matches!(
                result,
                Err(DaemonError::VaultUnlock {
                    code: "vault_unlock_declined",
                    ..
                })
            ));
        }
    }
    assert!(cards().is_empty());
    assert_eq!(
        crate::secret::chariox_encrypted_vault_status(&path)
            .unwrap()
            .unlocked,
        unlock
    );
    crate::secret::lock_chariox_encrypted_vault(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
}

async fn wrong_passphrase_retry(expire: bool) {
    let workspace = crate::test_support::TestWorktree::new("vault-wrong-passphrase");
    let private_state = crate::test_support::TestWorktree::new("vault-wrong-passphrase-state");
    let path = private_state.path().join("vault.json");
    crate::secret::create_chariox_encrypted_vault_for_test(&path, "test passphrase").unwrap();
    crate::secret::lock_chariox_encrypted_vault(&path).unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = path.display().to_string();
    let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request())
        .unwrap();
    let state = super::super::workflow_prompt_queue_owned_state::tests::runtime_state_from_app(app);
    let (session_id, agent_id) = (session.id().to_owned(), agent.id().to_owned());
    let started = tokio::time::Instant::now();
    let asking = {
        let (state, session_id, agent_id) = (state.clone(), session_id.clone(), agent_id.clone());
        tokio::spawn(async move {
            state
                .ensure_vault_unlocked_for_agent(&session_id, &agent_id, "runtime_tool_test")
                .await
                .map(|_| ())
        })
    };
    let next_card = |refused: bool| {
        let (state, session_id, agent_id) = (state.clone(), session_id.clone(), agent_id.clone());
        async move {
            tokio::time::timeout(std::time::Duration::from_secs(20), async {
                loop {
                    if let Some(card) = state
                        .owned
                        .session_store
                        .get_session(&session_id)
                        .unwrap()
                        .active_interaction_for_agent(&agent_id)
                        .cloned()
                        .filter(|card| {
                            !refused
                                || card
                                    .message()
                                    .starts_with("That is not the Vault passphrase")
                        })
                    {
                        return card;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the Vault card is on screen")
        }
    };
    let answer = |card: &crate::session::RuntimeInteraction, passphrase: &'static str| {
        let choice = card
            .choices()
            .iter()
            .find(|choice| {
                choice.vault_unlock() == Some(crate::local::VaultUnlockDuration::UntilKernelStops)
            })
            .expect("a duration choice")
            .id()
            .to_owned();
        let (state, session_id, id) = (state.clone(), session_id.clone(), card.id().to_owned());
        async move {
            state
                .resolve_terminal_runtime_interaction(
                    &session_id,
                    &id,
                    &choice,
                    Some(passphrase),
                    Some(crate::session::DEFAULT_LOCAL_USER_ID),
                )
                .await
                .unwrap()
        }
    };
    let first = next_card(false).await;
    tokio::time::advance(std::time::Duration::from_secs(200)).await;
    answer(&first, "not the passphrase").await;
    let again = next_card(true).await;
    assert_eq!(again.id(), first.id(), "the refusal shows in the same card");
    assert!(
        again
            .message()
            .starts_with("That is not the Vault passphrase"),
        "{}",
        again.message()
    );
    assert!(!asking.is_finished(), "the agent's operation still waits");
    if expire {
        let result = tokio::time::timeout_at(started + std::time::Duration::from_secs(281), asking)
            .await
            .expect("the operation settles before its provider tool deadline")
            .unwrap();
        assert!(
            matches!(&result, Err(error) if is_vault_unlock_card_open(error)),
            "{result:?}"
        );
        let open = next_card(true).await;
        assert_eq!(open.id(), first.id(), "the card stays open for the person");
        answer(&open, "test passphrase").await;
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            while !crate::secret::chariox_encrypted_vault_status(&path)
                .unwrap()
                .unlocked
            {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("a later answer still unlocks the Vault");
        crate::secret::lock_chariox_encrypted_vault(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        return;
    }
    answer(&again, "test passphrase").await;
    asking
        .await
        .unwrap()
        .expect("the right passphrase lets it go on");
    assert!(
        crate::secret::chariox_encrypted_vault_status(&path)
            .unwrap()
            .unlocked
    );
    std::fs::remove_file(&path).unwrap();
}

#[tokio::test]
async fn vault_decision_of_a_pre_enrollment_session_is_answered_by_the_enrolled_owner() {
    let workspace = crate::test_support::TestWorktree::new("vault-legacy-owner");
    let private_state = crate::test_support::TestWorktree::new("vault-legacy-owner-state");
    let path = private_state.path().join("vault.json");
    crate::secret::create_chariox_encrypted_vault_for_test(&path, "test passphrase").unwrap();
    crate::secret::lock_chariox_encrypted_vault(&path).unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = path.display().to_string();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: "enrolled-owner".to_string(),
        ..Default::default()
    });
    let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request())
        .unwrap();
    assert_eq!(
        session.owner_user_id(),
        crate::session::DEFAULT_LOCAL_USER_ID
    );
    let state = super::super::workflow_prompt_queue_owned_state::tests::runtime_state_from_app(app);
    let call = state.manage_credential_vault_unlock(session.id(), agent.id());
    tokio::pin!(call);
    let interaction = tokio::select! {
        result = &mut call => panic!("unlock must await reply: {result:?}"),
        result = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let snapshot = state.owned.session_store.get_session(session.id()).unwrap();
                if let Some(interaction) = snapshot.active_interaction_for_agent(agent.id()) {
                    break interaction.clone();
                }
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        }) => result.expect("unlock interaction"),
    };
    assert!(interaction.id().starts_with("vault-unlock-"));
    let answer = |caller: &str| {
        state.owned.resolve_runtime_interaction(
            session.id(),
            interaction.id(),
            "cancel",
            None,
            Some(caller),
            false,
        )
    };
    let refused = answer("intruder").expect_err("another identity cannot answer");
    assert!(
        refused.to_string().contains("Only the operation owner"),
        "{refused}"
    );
    answer("enrolled-owner").expect("the enrolled owner answers the pre-enrollment decision");
    let _ = call.await;
    std::fs::remove_file(&path).unwrap();
}

fn unlock_card(
    policy: crate::config::CredentialVaultUnlockPolicy,
) -> crate::session::RuntimeInteraction {
    let config = crate::config::UserCredentialVaultConfig {
        unlock_policy: policy,
        ..Default::default()
    };
    vault_passphrase_interaction(
        &requester(None, None),
        "agent-1",
        "vault-unlock-test",
        &config,
    )
}

#[test]
fn vault_unlock_card_offers_every_duration_with_the_passphrase_inline() {
    let interaction = unlock_card(crate::config::CredentialVaultUnlockPolicy::Ttl);
    let ids = interaction
        .choices()
        .iter()
        .map(|choice| choice.id())
        .collect::<Vec<_>>();
    assert_eq!(ids.first(), Some(&"unlock_once"));
    assert!(ids.contains(&"unlock_kernel"), "{ids:?}");
    assert_eq!(ids.last(), Some(&"cancel"));
    assert!(interaction
        .choice("cancel")
        .unwrap()
        .vault_unlock()
        .is_none());
    assert_eq!(
        interaction.choice("unlock_kernel").unwrap().vault_unlock(),
        Some(crate::local::VaultUnlockDuration::UntilKernelStops)
    );
    let custom_choice = interaction
        .custom_choice()
        .expect("vault passphrase prompt should expose secret input");
    assert_eq!(custom_choice.id(), "passphrase");
    assert_eq!(
        custom_choice.input_kind(),
        crate::session::RuntimeInteractionInputKind::Secret
    );
}

#[test]
fn the_unlock_policy_only_preselects_a_duration() {
    use crate::config::CredentialVaultUnlockPolicy::{Always, KernelInit, Ttl};
    for (policy, preselected) in [
        (Always, "unlock_once"),
        (KernelInit, "unlock_kernel"),
        (Ttl, "unlock_30m"),
    ] {
        let interaction = unlock_card(policy);
        let primary = interaction
            .choices()
            .iter()
            .filter(|choice| {
                choice.style() == Some(crate::session::RuntimeInteractionChoiceStyle::Primary)
            })
            .map(|choice| choice.id())
            .collect::<Vec<_>>();
        assert_eq!(primary, vec![preselected], "{policy:?}");
        assert_eq!(
            interaction.choices().len(),
            unlock_card(Ttl).choices().len(),
            "the policy must not change what is offered"
        );
    }
}

#[test]
fn vault_unlock_answer_takes_the_passphrase_and_the_chosen_duration() {
    let interaction = unlock_card(crate::config::CredentialVaultUnlockPolicy::Ttl);
    let (passphrase, duration) = vault_unlock_answer(
        &interaction,
        resolution(Some("unlock_kernel"), Some("correct horse battery staple")),
        "test",
    )
    .expect("a duration choice with the passphrase unlocks");
    assert_eq!(passphrase.as_str(), "correct horse battery staple");
    assert_eq!(
        duration,
        crate::local::VaultUnlockDuration::UntilKernelStops
    );

    // The terminal answers with the typed passphrase alone: the preselected duration.
    let (_, duration) = vault_unlock_answer(
        &interaction,
        resolution(Some("passphrase"), Some("typed")),
        "test",
    )
    .expect("a typed passphrase unlocks for the preselected duration");
    assert_eq!(
        duration,
        crate::local::VaultUnlockDuration::Minutes { minutes: 30 }
    );

    for (choice, reply) in [
        (Some("cancel"), Some("cancel")),
        (Some("passphrase"), None),
        (Some("unlock_kernel"), None),
        (None, None),
    ] {
        assert!(
            vault_unlock_answer(&interaction, resolution(choice, reply), "test").is_err(),
            "{choice:?} must not unlock"
        );
    }
}

#[test]
fn a_passphrase_change_asks_the_person_through_secret_prompts() {
    for step in [
        VaultPassphraseChangeStep::Current,
        VaultPassphraseChangeStep::New,
        VaultPassphraseChangeStep::Repeat,
    ] {
        let interaction =
            vault_passphrase_change_interaction(&requester(None, None), "agent-1", step);
        assert_eq!(
            interaction
                .choices()
                .iter()
                .map(|choice| choice.id())
                .collect::<Vec<_>>(),
            vec!["cancel"]
        );
        let custom_choice = interaction
            .custom_choice()
            .expect("each change step should take secret input");
        assert_eq!(custom_choice.id(), "passphrase");
        assert_eq!(
            custom_choice.input_kind(),
            crate::session::RuntimeInteractionInputKind::Secret
        );
    }
    let error = vault_secret_from_resolution(resolution(Some("cancel"), Some("cancel")), "test")
        .expect_err("cancel should stop the change");
    assert!(matches!(
        error,
        DaemonError::LocalTransport { message, .. }
            if message == "Chariox vault passphrase change was cancelled"
    ));
}

fn requester(agent: Option<&str>, room: Option<&str>) -> VaultRequester {
    VaultRequester {
        agent: agent.map(str::to_owned),
        room: room.map(str::to_owned),
    }
}

#[test]
fn vault_prompts_name_alias_and_room_never_ids() {
    let agent_id = "agent-bfd2428adc43df51a0ffd9d68bcb09b7";
    for (agent, room) in [
        (None, None),
        (Some("Reviewer"), None),
        (None, Some("Launch room")),
        (Some("Reviewer"), Some("Launch room")),
    ] {
        let requester = requester(agent, room);
        let mut interactions = vec![vault_passphrase_interaction(
            &requester,
            agent_id,
            "vault-unlock-test",
            &crate::config::UserCredentialVaultConfig::default(),
        )];
        for step in [
            VaultPassphraseChangeStep::Current,
            VaultPassphraseChangeStep::New,
            VaultPassphraseChangeStep::Repeat,
        ] {
            interactions.push(vault_passphrase_change_interaction(
                &requester, agent_id, step,
            ));
        }
        for interaction in &interactions {
            let text = format!(
                "{} {}",
                interaction.title().unwrap_or_default(),
                interaction.message()
            );
            assert!(
                !["agent-", "runtime_tool_", "case-preserving", "`"]
                    .iter()
                    .any(|internal| text.contains(internal))
                    && !text
                        .split(|c: char| !c.is_ascii_hexdigit())
                        .any(|run| run.len() >= 16),
                "raw id or internal wording in: {text}"
            );
            if let Some(room) = room {
                assert!(text.contains(room), "room name missing in: {text}");
            }
        }
        if let Some(agent) = agent {
            assert!(interactions[0].message().contains(agent));
        }
    }
}

#[test]
fn the_chosen_duration_decides_the_lease() {
    use crate::local::VaultUnlockDuration::{Minutes, Once, UntilKernelStops};
    use crate::secret::VaultUnlockLease;
    let config = crate::config::UserCredentialVaultConfig::default();
    assert_eq!(Once.lease(&config, true), VaultUnlockLease::Operation);
    assert_eq!(Once.lease(&config, false), VaultUnlockLease::SingleUse);
    assert_eq!(
        UntilKernelStops.lease(&config, true),
        VaultUnlockLease::KernelShutdown
    );
    assert_eq!(
        Minutes { minutes: 30 }.lease(&config, true),
        VaultUnlockLease::TtlMinutes(30)
    );
    assert_eq!(
        Minutes { minutes: u64::MAX }.lease(&config, true),
        VaultUnlockLease::TtlMinutes(config.max_ttl_minutes)
    );
}

#[tokio::test]
async fn vault_prompt_goes_to_the_named_agent_else_the_focus_agent() {
    let root = std::env::temp_dir().join(format!(
        "chariox-vault-prompt-agent-{}-{:032x}",
        std::process::id(),
        rand::random::<u128>()
    ));
    std::fs::create_dir_all(&root).expect("test root should be created");
    let root_path = root.to_string_lossy().to_string();
    let mut app = crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(crate::session::CreateSessionRequest::new(
            &root_path, &root_path,
        ))
        .expect("session should be created");
    let (unfocused, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(crate::session::CreateSessionRequest::new(
            &root_path, &root_path,
        ))
        .expect("second session should be created");
    app.sessions_mut()
        .set_focused_agent(unfocused.id(), None)
        .expect("focus should clear");
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(crate::agent::CreateAgentRequest::new(
            session.id(),
            "dev-stub",
        ))
        .expect("agent should be created");
    crate::app::KernelSessionService::new(&mut app)
        .focus_agent(session.id(), agent.id())
        .expect("agent should take focus");
    let state = super::super::workflow_prompt_queue_owned_state::tests::runtime_state_from_app(app);

    assert_eq!(
        state
            .vault_prompt_agent(session.id(), Some("agent-9"), "test")
            .await
            .expect("named agent"),
        "agent-9"
    );
    assert_eq!(
        state
            .vault_prompt_agent(session.id(), None, "test")
            .await
            .expect("focus agent"),
        agent.id()
    );
    let error = state
        .vault_prompt_agent(unfocused.id(), None, "test")
        .await
        .expect_err("a session without a focus agent cannot show the popup");
    assert!(matches!(
        error,
        DaemonError::LocalTransport { message, .. }
            if message.contains("no agent to show its unlock card")
    ));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn unavailable_vault_unlock_resolution_is_retryable_closed_not_declined() {
    let interaction = super::vault_passphrase_interaction(
        &super::VaultRequester {
            agent: Some("Builder".into()),
            room: Some("Work".into()),
        },
        "agent-1",
        "vault-unlock-unavailable-test",
        &crate::config::UserCredentialVaultConfig::default(),
    );
    let error = super::vault_unlock_answer(
        &interaction,
        super::super::PendingInteractionResolution {
            status: "unavailable",
            choice_id: None,
            reply: None,
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        },
        "test",
    )
    .expect_err("unavailable closure must fail retryably");
    assert!(
        matches!(
            error,
            DaemonError::VaultUnlock {
                code: "vault_unlock_card_closed",
                retryable: true,
                ..
            }
        ),
        "expected retryable vault_unlock_card_closed, got {error:?}"
    );
}

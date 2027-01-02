// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::test_support::TestTempDir;

#[test]
fn row3419_claude_account_mode_defaults_to_standard_and_parses_clean_names() {
    assert_eq!(ClaudeAccountMode::default(), ClaudeAccountMode::Standard);
    assert_eq!(ClaudeAccountMode::Standard.provider_id(), "claude-p");
    assert_eq!(
        ClaudeAccountMode::Interactive.provider_id(),
        "claude-headless"
    );
    assert_eq!(ClaudeAccountMode::Standard.label(), "Standard");
    assert_eq!(ClaudeAccountMode::Interactive.label(), "Interactive");
    assert_eq!(
        ClaudeAccountMode::parse("standard").unwrap(),
        ClaudeAccountMode::Standard
    );
    assert_eq!(
        ClaudeAccountMode::parse("INTERACTIVE").unwrap(),
        ClaudeAccountMode::Interactive
    );
    let err = ClaudeAccountMode::parse("headless")
        .unwrap_err()
        .to_string();
    assert!(err.contains("standard") && err.contains("interactive"));
    assert!(
        !err.to_ascii_lowercase().contains("-p"),
        "error must not expose -p: {err}"
    );
}

#[test]
fn row3419_claude_account_mode_persists_resolves_per_turn_and_syncs_across_machines() {
    let dir_a = TestTempDir::new("row3419-mode-a");
    let dir_b = TestTempDir::new("row3419-mode-b");
    let reg_a = ProviderAccountProfileRegistry::open(dir_a.join("accounts.json")).unwrap();
    let reg_b = ProviderAccountProfileRegistry::open(dir_b.join("accounts.json")).unwrap();

    // Create a Claude account on A (missing claude_mode => Standard).
    let created_a = reg_a.create_managed("owner-1", "claude", "Work").unwrap();
    reg_a
        .update_observation(
            "owner-1",
            "claude",
            &created_a.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("work@example.com".into()),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(created_a.claude_mode, None);
    assert_eq!(
        reg_a.claude_mode_for_account("owner-1", &created_a.profile_id),
        ClaudeAccountMode::Standard
    );
    // Old stored values (`claude-headless`, `claude-p`, `claude`) all follow the account.
    for stored in ["claude", "claude-p", "claude-headless"] {
        assert_eq!(
            reg_a.resolve_claude_launch_provider("owner-1", stored, &created_a.profile_id),
            "claude-p"
        );
    }

    // Set Interactive on A with everywhere = true.
    let (updated_a, pending) = reg_a
        .set_claude_mode_with_propagation(
            "owner-1",
            "claude",
            &created_a.profile_id,
            ClaudeAccountMode::Interactive,
            true,
            "kernel-a",
            1_000,
        )
        .unwrap();
    assert_eq!(updated_a.claude_mode, Some(ClaudeAccountMode::Interactive));
    let pending = pending.expect("everywhere=true must queue cross-machine update");
    for stored in ["claude", "claude-p", "claude-headless"] {
        assert_eq!(
            reg_a.resolve_claude_launch_provider("owner-1", stored, &created_a.profile_id),
            "claude-headless"
        );
    }
    // Non-Claude providers are never rewritten.
    assert_eq!(
        reg_a.resolve_claude_launch_provider("owner-1", "codex", "default"),
        "codex"
    );

    // Non-Claude account refuses set_claude_mode.
    let codex = reg_a.create_managed("owner-1", "codex", "Codex").unwrap();
    assert!(reg_a
        .set_claude_mode_with_propagation(
            "owner-1",
            "codex",
            &codex.profile_id,
            ClaudeAccountMode::Interactive,
            false,
            "kernel-a",
            1_001,
        )
        .is_err());

    // Create a matching account on B and apply remote update.
    let created_b = reg_b.create_managed("owner-1", "claude", "Work").unwrap();
    reg_b
        .update_observation(
            "owner-1",
            "claude",
            &created_b.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("work@example.com".into()),
            None,
            None,
            None,
        )
        .unwrap();
    let outcome = reg_b
        .apply_remote_claude_mode(
            "owner-1",
            "kernel-b",
            &pending.identity,
            pending.claude_mode,
            pending.stamp.clone(),
        )
        .unwrap();
    assert_eq!(outcome, RemoteAccountRenameOutcome::Applied);
    assert_eq!(
        reg_b.claude_mode_for_account("owner-1", &created_b.profile_id),
        ClaudeAccountMode::Interactive
    );

    // Stale remote stamp is ignored (LWW convergence).
    let stale_stamp = AccountLabelStamp {
        logical_ms: 500,
        counter: 0,
        origin_kernel_id: "kernel-c".into(),
        op_id: "op-stale".into(),
    };
    let stale_outcome = reg_b
        .apply_remote_claude_mode(
            "owner-1",
            "kernel-b",
            &pending.identity,
            ClaudeAccountMode::Standard,
            stale_stamp,
        )
        .unwrap();
    assert_eq!(stale_outcome, RemoteAccountRenameOutcome::Superseded);
    assert_eq!(
        reg_b.claude_mode_for_account("owner-1", &created_b.profile_id),
        ClaudeAccountMode::Interactive
    );

    // Reload from disk: persisted claude_mode survives restart without rewriting other fields.
    let reloaded_a = ProviderAccountProfileRegistry::open(dir_a.join("accounts.json")).unwrap();
    assert_eq!(
        reloaded_a.claude_mode_for_account("owner-1", &created_a.profile_id),
        ClaudeAccountMode::Interactive
    );
}

#[test]
fn row3419_claude_mode_persist_failure_rolls_back_in_memory_state() {
    let dir = TestTempDir::new("row3419-mode-rollback");
    let reg = ProviderAccountProfileRegistry::open(dir.join("accounts.json")).unwrap();
    let created = reg.create_managed("owner-1", "claude", "Work").unwrap();
    reg.update_observation(
        "owner-1",
        "claude",
        &created.profile_id,
        ProviderAccountAuthState::Authenticated,
        Some("work@example.com".into()),
        None,
        None,
        None,
    )
    .unwrap();

    // 1. set_claude_mode_with_propagation rolls back when disk persist fails.
    FAIL_ACCOUNT_PROFILE_REGISTRY_PARENT_SYNC_ONCE.with(|flag| flag.set(true));
    assert!(reg
        .set_claude_mode_with_propagation(
            "owner-1",
            "claude",
            &created.profile_id,
            ClaudeAccountMode::Interactive,
            true,
            "kernel-a",
            2_000,
        )
        .is_err());
    assert_eq!(
        reg.claude_mode_for_account("owner-1", &created.profile_id),
        ClaudeAccountMode::Standard,
        "failed local persist must not leave in-memory claude_mode mutated"
    );
    assert!(
        reg.pending_claude_mode_updates().unwrap().is_empty(),
        "failed local persist must not leave pending_claude_mode_updates mutated"
    );

    // Succeed once so we have a valid pending update + identity to test remote & delivery rollback.
    let (_, pending) = reg
        .set_claude_mode_with_propagation(
            "owner-1",
            "claude",
            &created.profile_id,
            ClaudeAccountMode::Interactive,
            true,
            "kernel-a",
            2_001,
        )
        .unwrap();
    let pending = pending.expect("pending update created");

    // 2. record_pending_claude_mode_delivery rolls back when disk persist fails.
    FAIL_ACCOUNT_PROFILE_REGISTRY_PARENT_SYNC_ONCE.with(|flag| flag.set(true));
    assert!(reg
        .record_pending_claude_mode_delivery(&pending.stamp.op_id, &["kernel-b".into()], true)
        .is_err());
    assert_eq!(
        reg.pending_claude_mode_updates().unwrap().len(),
        1,
        "failed delivery persist must not drop pending update from memory"
    );

    // 3. apply_remote_claude_mode rolls back when disk persist fails.
    let newer_stamp = AccountLabelStamp {
        logical_ms: 9_999,
        counter: 1,
        origin_kernel_id: "kernel-b".into(),
        op_id: "op-remote-rollback".into(),
    };
    FAIL_ACCOUNT_PROFILE_REGISTRY_PARENT_SYNC_ONCE.with(|flag| flag.set(true));
    assert!(reg
        .apply_remote_claude_mode(
            "owner-1",
            "kernel-a",
            &pending.identity,
            ClaudeAccountMode::Standard,
            newer_stamp,
        )
        .is_err());
    assert_eq!(
        reg.claude_mode_for_account("owner-1", &created.profile_id),
        ClaudeAccountMode::Interactive,
        "failed remote persist must not leave in-memory claude_mode mutated"
    );
}

#[test]
fn row3419_startup_preserves_interactive_for_existing_claude_headless_accounts_and_survives_rollback(
) {
    let dir = TestTempDir::new("row3419-startup-preserve");
    let state_path = dir.join("state.db");
    let worktree = crate::test_support::TestWorktree::new("row3419-startup-wt");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(state_path.display().to_string());

    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let (acc_interactive, acc_standard, acc_both, acc_empty, session_id);
    {
        // Pre-upgrade state: 4 Claude accounts with no claude_mode set yet, and existing agents.
        let mut app = crate::app::DaemonApp::bootstrap(config.clone()).expect("initial boot");
        let reg = app.provider_account_profiles().clone();
        acc_interactive = reg
            .create_managed(owner, "claude", "Interactive Only")
            .unwrap();
        acc_standard = reg
            .create_managed(owner, "claude", "Standard Only")
            .unwrap();
        acc_both = reg.create_managed(owner, "claude", "Mixed Modes").unwrap();
        acc_empty = reg.create_managed(owner, "claude", "No Agents").unwrap();
        for acc in [&acc_interactive, &acc_standard, &acc_both, &acc_empty] {
            assert_eq!(acc.claude_mode, None);
        }

        let (session, _) = app
            .create_session(worktree.session_request())
            .expect("create room");
        session_id = session.id().to_string();

        app.spawn_agent(
            crate::agent::CreateAgentRequest::new(&session_id, "claude-headless")
                .with_alias("ag-int")
                .with_account_profile(acc_interactive.profile_id.clone()),
        )
        .expect("spawn interactive agent");
        app.spawn_agent(
            crate::agent::CreateAgentRequest::new(&session_id, "claude-p")
                .with_alias("ag-std")
                .with_account_profile(acc_standard.profile_id.clone()),
        )
        .expect("spawn standard agent");
        app.spawn_agent(
            crate::agent::CreateAgentRequest::new(&session_id, "claude-headless")
                .with_alias("ag-both-int")
                .with_account_profile(acc_both.profile_id.clone()),
        )
        .expect("spawn mixed interactive agent");
        app.spawn_agent(
            crate::agent::CreateAgentRequest::new(&session_id, "claude-p")
                .with_alias("ag-both-std")
                .with_account_profile(acc_both.profile_id.clone()),
        )
        .expect("spawn mixed standard agent");
    }

    // Upgrade boot: accounts with existing claude-headless agents must become Interactive automatically.
    let app = crate::app::DaemonApp::bootstrap(config.clone()).expect("upgrade boot");
    let reg = app.provider_account_profiles().clone();
    assert_eq!(
        reg.claude_mode_for_account(owner, &acc_interactive.profile_id),
        ClaudeAccountMode::Interactive,
        "account with existing Interactive (claude-headless) agents must stay Interactive"
    );
    assert_eq!(
        reg.claude_mode_for_account(owner, &acc_standard.profile_id),
        ClaudeAccountMode::Standard,
        "account with only Standard (claude-p) agents must stay Standard"
    );
    assert_eq!(
        reg.claude_mode_for_account(owner, &acc_both.profile_id),
        ClaudeAccountMode::Interactive,
        "account with both Interactive and Standard agents must stay Interactive so Interactive agents do not switch silently"
    );
    assert_eq!(
        reg.claude_mode_for_account(owner, &acc_empty.profile_id),
        ClaudeAccountMode::Standard,
        "account with no agents must stay Standard"
    );

    // Rollback compatibility: persisted accounts.json must still parse under pre-Row-3419 schema
    // (no claude_mode field), and persisted agents must keep their original provider ids untouched.
    #[derive(serde::Deserialize)]
    struct OldAccountEntry {
        profile_id: String,
        provider: String,
    }
    #[derive(serde::Deserialize)]
    struct OldRegistryDoc {
        profiles: Vec<OldAccountEntry>,
    }
    let raw_accounts = std::fs::read_to_string(config.account_profile_registry_path())
        .expect("read persisted accounts.json");
    let parsed_old: OldRegistryDoc = serde_json::from_str(&raw_accounts)
        .expect("old kernel must parse accounts.json on rollback");
    for expected_id in [
        &acc_interactive.profile_id,
        &acc_standard.profile_id,
        &acc_both.profile_id,
        &acc_empty.profile_id,
    ] {
        assert!(
            parsed_old
                .profiles
                .iter()
                .any(|p| &p.profile_id == expected_id && p.provider == "claude"),
            "old kernel must still see Claude account {expected_id} after rollback"
        );
    }
    let agents = app.agents().list_agents();
    assert_eq!(
        agents
            .iter()
            .find(|a| a.alias() == Some("ag-int"))
            .map(|a| a.provider()),
        Some("claude-headless"),
        "existing claude-headless agent must keep claude-headless on disk for rollback"
    );
    assert_eq!(
        agents
            .iter()
            .find(|a| a.alias() == Some("ag-std"))
            .map(|a| a.provider()),
        Some("claude-p"),
        "existing claude-p agent must keep claude-p on disk for rollback"
    );

    // Explicit user choice of Standard on acc_interactive must NOT be overwritten on a later restart.
    reg.set_claude_mode_with_propagation(
        owner,
        "claude",
        &acc_interactive.profile_id,
        ClaudeAccountMode::Standard,
        false,
        "kernel-a",
        5_000,
    )
    .expect("explicitly switch account to Standard");
    drop(app);

    let app_restarted =
        crate::app::DaemonApp::bootstrap(config).expect("restart after explicit Standard");
    assert_eq!(
        app_restarted
            .provider_account_profiles()
            .claude_mode_for_account(owner, &acc_interactive.profile_id),
        ClaudeAccountMode::Standard,
        "explicit Standard choice must survive restart even when legacy claude-headless agent exists"
    );
}

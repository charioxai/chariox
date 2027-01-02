// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn row3288_fixture() -> (
    crate::test_support::TestTempDir,
    ProviderAccountProfileRegistry,
) {
    let root = crate::test_support::TestTempDir::new("row3288-accounts");
    let registry = ProviderAccountProfileRegistry::open(root.join("provider-accounts.json"))
        .expect("open registry");
    (root, registry)
}

#[test]
fn row3288_same_email_local_part_different_domains_uses_full_email() {
    let (_root, registry) = row3288_fixture();
    let first = registry.create_managed("owner-a", "codex", "").unwrap();
    let second = registry.create_managed("owner-a", "codex", "").unwrap();
    assert_eq!(first.label, "chatgpt1");
    assert_eq!(second.label, "chatgpt2");

    let first = registry
        .update_observation(
            "owner-a",
            "codex",
            &first.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("alice@one.example".into()),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(first.label, "alice");

    let second = registry
        .update_observation(
            "owner-a",
            "codex",
            &second.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("alice@two.example".into()),
            None,
            None,
            None,
        )
        .unwrap();
    let first_after = registry.get("owner-a", "codex", &first.profile_id).unwrap();
    assert_eq!(
        first_after.label, "alice@one.example",
        "existing automatic-identity account must disambiguate to full email on cross-domain collision"
    );
    assert_eq!(
        second.label, "alice@two.example",
        "second account with same local-part at different domain must use full email"
    );
}

#[test]
fn row3288_copied_account_keeps_plain_name_without_machine_suffix() {
    assert_eq!(
        account_copy::format_copied_account_label(Some("alice"), Some("macbook"), "codex"),
        "alice"
    );
    assert_eq!(
        account_copy::format_copied_account_label(Some("Work"), Some("laptop"), "claude"),
        "Work"
    );
}

#[test]
fn row3288_claude_setup_token_keeps_provider_account_id_and_identity() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestTempDir::new("row3288-claude-setup-token");
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("CHARIOX_HOME", home.join(".chariox"));
    let mut config = crate::config::DaemonConfig::for_tests();
    let vault = home.join("fixture-vault");
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault.display().to_string();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault,
        "fixture-pass",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();

    let registry = ProviderAccountProfileRegistry::open(home.join("provider-accounts.json"))
        .expect("open registry");
    let profile = registry.create_managed("owner-a", "claude", "").unwrap();
    let claude_dir = {
        let doc = registry.read_document().unwrap();
        let stored =
            resolve_stored_profile(&doc, "owner-a", "claude", &profile.profile_id).unwrap();
        let ProviderAccountLocator::Claude {
            claude_config_dir, ..
        } = &stored.locator
        else {
            panic!("expected Claude locator");
        };
        claude_config_dir.clone()
    };
    fs::create_dir_all(&claude_dir).unwrap();
    fs::write(
        claude_dir.join(".claude.json"),
        r#"{"oauthAccount":{"accountUuid":"11111111-2222-3333-4444-555555555555","emailAddress":"alice@one.example"}}"#,
    )
    .unwrap();

    registry
        .update_observation(
            "owner-a",
            "claude",
            &profile.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("alice@one.example".into()),
            Some("Max".into()),
            None,
            None,
        )
        .unwrap();

    // Register a Chariox Vault credential (setup token) for this Claude profile.
    crate::provider::store_provider_account_credential(
        &config,
        "owner-a",
        "claude",
        &profile.profile_id,
        "sk-ant-oat01-SYNTHETIC-row3288-identity-check",
        false,
    )
    .unwrap();

    // Simulates setup-token verification calling update_observation with identity_summary = None.
    let updated = registry
        .update_observation(
            "owner-a",
            "claude",
            &profile.profile_id,
            ProviderAccountAuthState::Authenticated,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        updated.identity_summary.as_deref(),
        Some("alice@one.example"),
        "setup token verification must preserve known Claude identity_summary"
    );
    assert_eq!(
        updated.plan.as_deref(),
        Some("Max"),
        "setup token verification must preserve known Claude plan"
    );
    assert_eq!(updated.label, "alice");
    let doc = registry.read_document().unwrap();
    let stored = resolve_stored_profile(&doc, "owner-a", "claude", &profile.profile_id).unwrap();
    assert_eq!(
        stored.provider_account_id.as_deref(),
        Some("11111111-2222-3333-4444-555555555555"),
        "setup token must not wipe Claude provider_account_id"
    );
    crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
}

#[test]
fn row3288_legacy_entries_migrate_on_load_leaving_explicit_names_untouched() {
    let root = crate::test_support::TestTempDir::new("row3288-legacy-migration");
    let path = root.join("provider-accounts.json");
    let mk_profile = |provider: &str,
                      profile_id: &str,
                      label: &str,
                      label_source: Option<ProviderAccountLabelSource>,
                      identity_summary: Option<&str>,
                      source_machine_label: Option<&str>,
                      source_account_label: Option<&str>| {
        let locator = match provider {
            "codex" => ProviderAccountLocator::Codex {
                codex_home: root.join(profile_id),
            },
            "claude" => ProviderAccountLocator::Claude {
                claude_config_dir: root.join(profile_id),
                ambient_default: Some(false),
            },
            "antigravity" => ProviderAccountLocator::Antigravity {
                gemini_dir: root.join(profile_id),
            },
            _ => unreachable!(),
        };
        let mut public = new_public_profile(
            "owner-a",
            provider,
            profile_id,
            label,
            ProviderAccountProfileOrigin::CharioxCreated,
            false,
        );
        public.auth_state = ProviderAccountAuthState::Authenticated;
        public.identity_summary = identity_summary.map(str::to_string);
        StoredProviderAccountProfile {
            public,
            locator,
            provider_account_id: None,
            antigravity_account_id: None,
            label_source,
            materialized_replica: false,
            pending_native_validation: false,
            legacy_unpinned_replica: false,
            replica_previous_default_profile_id: None,
            replica_root_identity: None,
            managed_context_replica: None,
            transferred_from: source_machine_label.map(|machine| TransferredAccountOrigin {
                source_kernel_id: "kernel-src".into(),
                source_profile_id: format!("src-{profile_id}"),
                source_account_label: source_account_label.map(str::to_string),
                source_machine_label: Some(machine.to_string()),
            }),
            local_credential_source: None,
            signed_in_once: Some(true),
            lineage_id: None,
            label_stamp: None,
        }
    };

    let doc = RegistryDocument {
        profiles: vec![
            mk_profile(
                "antigravity",
                "copy-41a700be0000",
                "Copied account 41a700be",
                Some(ProviderAccountLabelSource::AutomaticAlias),
                None,
                Some("macbook"),
                None,
            ),
            mk_profile(
                "antigravity",
                "copy-99aabbcc0000",
                "Linked account 99aabbcc",
                None,
                Some("carol@example.test"),
                Some("macbook"),
                None,
            ),
            mk_profile(
                "claude",
                "copy-112233440000",
                "Claude copy",
                Some(ProviderAccountLabelSource::AutomaticAlias),
                None,
                Some("macbook"),
                None,
            ),
            mk_profile(
                "codex",
                "copy-556677880000",
                "alice (macbook)",
                Some(ProviderAccountLabelSource::AutomaticIdentity),
                Some("alice@one.example"),
                Some("macbook"),
                Some("alice"),
            ),
            mk_profile(
                "codex",
                "codex-auto-legacy",
                "codex-1",
                Some(ProviderAccountLabelSource::AutomaticAlias),
                None,
                None,
                None,
            ),
            mk_profile(
                "claude",
                "explicit-chosen",
                "Work (Primary)",
                Some(ProviderAccountLabelSource::Explicit),
                Some("boss@company.example"),
                Some("Primary"),
                Some("Work"),
            ),
        ],
        ..RegistryDocument::default()
    };
    fs::write(&path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();

    let registry = ProviderAccountProfileRegistry::open(&path).unwrap();
    assert_eq!(
        registry
            .get("owner-a", "antigravity", "copy-41a700be0000")
            .unwrap()
            .label,
        "antigravity1"
    );
    assert_eq!(
        registry
            .get("owner-a", "antigravity", "copy-99aabbcc0000")
            .unwrap()
            .label,
        "carol"
    );
    assert_eq!(
        registry
            .get("owner-a", "claude", "copy-112233440000")
            .unwrap()
            .label,
        "claude1"
    );
    assert_eq!(
        registry
            .get("owner-a", "codex", "copy-556677880000")
            .unwrap()
            .label,
        "alice"
    );
    assert_eq!(
        registry
            .get("owner-a", "codex", "codex-auto-legacy")
            .unwrap()
            .label,
        "chatgpt1"
    );
    assert_eq!(
        registry
            .get("owner-a", "claude", "explicit-chosen")
            .unwrap()
            .label,
        "Work (Primary)",
        "person-chosen explicit name must remain untouched on migration"
    );
}

#[test]
fn row3288_offline_machine_two_renames_out_of_order_and_clock_skew_converge() {
    let root = crate::test_support::TestTempDir::new("row3288-offline-renames");
    let path_a = root.join("machine-a.json");
    let path_b = root.join("machine-b.json");
    let path_c = root.join("machine-c.json");

    let reg_a = ProviderAccountProfileRegistry::open(&path_a).unwrap();
    let reg_b = ProviderAccountProfileRegistry::open(&path_b).unwrap();
    let reg_c = ProviderAccountProfileRegistry::open(&path_c).unwrap();

    // Seed the same real account across three machines via shared provider_account_id & email.
    let acct_a = reg_a.create_managed("owner-a", "claude", "").unwrap();
    reg_a
        .update_observation(
            "owner-a",
            "claude",
            &acct_a.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("alice@one.example".into()),
            None,
            None,
            None,
        )
        .unwrap();

    // Machine B has the SAME account with a person-chosen explicit name ("Laptop Alice"),
    // PLUS two distinct accounts that MUST NEVER be touched:
    // 1. Same email local-part at a different domain (`alice@two.example`)
    // 2. Different account that happens to have the same label ("Work")
    let acct_b_same = reg_b
        .create_managed("owner-a", "claude", "Laptop Alice")
        .unwrap();
    let acct_b_diff_domain = reg_b.create_managed("owner-a", "claude", "").unwrap();
    let acct_b_same_label = reg_b
        .create_managed("owner-a", "claude", "SharedName")
        .unwrap();
    reg_b
        .update_observation(
            "owner-a",
            "claude",
            &acct_b_same.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("alice@one.example".into()),
            None,
            None,
            None,
        )
        .unwrap();
    reg_b
        .update_observation(
            "owner-a",
            "claude",
            &acct_b_diff_domain.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("alice@two.example".into()),
            None,
            None,
            None,
        )
        .unwrap();
    reg_b
        .update_observation(
            "owner-a",
            "claude",
            &acct_b_same_label.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("other@three.example".into()),
            None,
            None,
            None,
        )
        .unwrap();

    // Machine C also holds the same account.
    let acct_c_same = reg_c.create_managed("owner-a", "claude", "").unwrap();
    reg_c
        .update_observation(
            "owner-a",
            "claude",
            &acct_c_same.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("alice@one.example".into()),
            None,
            None,
            None,
        )
        .unwrap();

    // Machine A performs TWO renames while Machine B is offline.
    let (renamed1, pending1) = reg_a
        .rename_with_everywhere(
            "owner-a",
            "claude",
            &acct_a.profile_id,
            "RenameOne",
            true,
            "kernel-a",
            10_000,
        )
        .unwrap();
    assert_eq!(renamed1.label, "RenameOne");
    let pending1 = pending1.expect("everywhere rename must queue a pending rename");

    let (renamed2, pending2) = reg_a
        .rename_with_everywhere(
            "owner-a",
            "claude",
            &acct_a.profile_id,
            "RenameTwo",
            true,
            "kernel-a",
            10_000, // Same millisecond wall clock: HLC counter must still advance strictly!
        )
        .unwrap();
    assert_eq!(renamed2.label, "RenameTwo");
    let pending2 = pending2.expect("second everywhere rename must queue a pending rename");
    assert!(
        pending2.stamp > pending1.stamp,
        "later rename must have strictly greater HLC stamp even in same millisecond"
    );

    // Persisted open rename supersedes the older one and survives a restart of Machine A.
    drop(reg_a);
    let reg_a = ProviderAccountProfileRegistry::open(&path_a).unwrap();
    let persisted = reg_a.pending_account_renames().unwrap();
    assert_eq!(
        persisted.len(),
        1,
        "second rename must supersede first in pending queue"
    );
    assert_eq!(persisted[0].label, "RenameTwo");

    // Machine B comes back online and receives RenameTwo FIRST, then RenameOne OUT OF ORDER.
    let out2 = reg_b
        .apply_remote_rename(
            "owner-a",
            "kernel-b",
            &pending2.identity,
            &pending2.label,
            pending2.stamp.clone(),
        )
        .unwrap();
    assert_eq!(out2, RemoteAccountRenameOutcome::Applied);
    assert_eq!(
        reg_b
            .get("owner-a", "claude", &acct_b_same.profile_id)
            .unwrap()
            .label,
        "RenameTwo",
        "everywhere must replace a locally chosen Explicit name for the SAME account"
    );
    assert_eq!(
        reg_b
            .get("owner-a", "claude", &acct_b_diff_domain.profile_id)
            .unwrap()
            .label,
        "alice@two.example",
        "different domain with same email local-part must NEVER be touched"
    );
    assert_eq!(
        reg_b
            .get("owner-a", "claude", &acct_b_same_label.profile_id)
            .unwrap()
            .label,
        "SharedName",
        "unrelated account must NEVER be touched"
    );

    // Out-of-order earlier RenameOne arrives late at B: must be ignored (`Superseded`).
    let out1 = reg_b
        .apply_remote_rename(
            "owner-a",
            "kernel-b",
            &pending1.identity,
            &pending1.label,
            pending1.stamp.clone(),
        )
        .unwrap();
    assert_eq!(out1, RemoteAccountRenameOutcome::Superseded);
    assert_eq!(
        reg_b
            .get("owner-a", "claude", &acct_b_same.profile_id)
            .unwrap()
            .label,
        "RenameTwo",
        "earlier rename arriving out of order must not overwrite later rename"
    );

    // Causal rename with clock skew: Machine B's wall clock is HOURS BEHIND Machine A (wall=1000 < 10_000),
    // yet because B observed A's HLC stamp, B's subsequent rename MUST produce a strictly greater stamp
    // and win on Machine A and Machine C!
    let (_renamed_b, pending_b) = reg_b
        .rename_with_everywhere(
            "owner-a",
            "claude",
            &acct_b_same.profile_id,
            "CausalFromSlowClockB",
            true,
            "kernel-b",
            1_000, // Wall clock behind A's 10_000!
        )
        .unwrap();
    let pending_b = pending_b.unwrap();
    assert!(
        pending_b.stamp > pending2.stamp,
        "HLC must advance past observed peer stamp even when local wall clock is behind"
    );
    assert_eq!(
        reg_a
            .apply_remote_rename(
                "owner-a",
                "kernel-a",
                &pending_b.identity,
                &pending_b.label,
                pending_b.stamp.clone(),
            )
            .unwrap(),
        RemoteAccountRenameOutcome::Applied
    );
    assert_eq!(
        reg_a
            .get("owner-a", "claude", &acct_a.profile_id)
            .unwrap()
            .label,
        "CausalFromSlowClockB"
    );

    // Concurrent renames made while apart (A and C partitioned) with identical wall clock:
    // deterministic total order ensures BOTH A and C converge to the EXACT same winner
    // regardless of message arrival order!
    let (_, part_a) = reg_a
        .rename_with_everywhere(
            "owner-a",
            "claude",
            &acct_a.profile_id,
            "ApartFromA",
            true,
            "kernel-a",
            50_000,
        )
        .unwrap();
    let part_a = part_a.unwrap();
    let (_, part_c) = reg_c
        .rename_with_everywhere(
            "owner-a",
            "claude",
            &acct_c_same.profile_id,
            "ApartFromC",
            true,
            "kernel-c",
            50_000,
        )
        .unwrap();
    let part_c = part_c.unwrap();

    // Deliver A -> C and C -> A: both must converge to the higher stamp (`kernel-c > kernel-a`).
    let _ = reg_c
        .apply_remote_rename(
            "owner-a",
            "kernel-c",
            &part_a.identity,
            &part_a.label,
            part_a.stamp.clone(),
        )
        .unwrap();
    let _ = reg_a
        .apply_remote_rename(
            "owner-a",
            "kernel-a",
            &part_c.identity,
            &part_c.label,
            part_c.stamp.clone(),
        )
        .unwrap();
    let winner_a = reg_a
        .get("owner-a", "claude", &acct_a.profile_id)
        .unwrap()
        .label;
    let winner_c = reg_c
        .get("owner-a", "claude", &acct_c_same.profile_id)
        .unwrap()
        .label;
    assert_eq!(
        winner_a, winner_c,
        "partitioned machines must converge to one identical winner"
    );
    assert_eq!(winner_a, "ApartFromC");

    // Delivery tracking: recording an older/offline peer keeps the open rename visible on profile reads
    // until every owner peer has acknowledged it.
    reg_a
        .record_pending_rename_delivery(
            &part_a.stamp.op_id,
            &[],
            vec!["Old Laptop".to_string()],
            false,
        )
        .unwrap();
    // (Note: part_a was superseded on reg_a when part_c applied; test fresh pending visibility:)
    let (_, fresh_pending) = reg_a
        .rename_with_everywhere(
            "owner-a",
            "claude",
            &acct_a.profile_id,
            "FinalName",
            true,
            "kernel-a",
            60_000,
        )
        .unwrap();
    let fresh_pending = fresh_pending.unwrap();
    reg_a
        .record_pending_rename_delivery(
            &fresh_pending.stamp.op_id,
            &["kernel-b".to_string()],
            vec!["Old Laptop".to_string()],
            false,
        )
        .unwrap();
    let listed = reg_a.list("owner-a", Some("claude")).unwrap();
    assert_eq!(
        listed[0].pending_rename_peers,
        vec!["Old Laptop".to_string()]
    );
    reg_a
        .record_pending_rename_delivery(
            &fresh_pending.stamp.op_id,
            &["kernel-c".to_string()],
            Vec::new(),
            true,
        )
        .unwrap();
    assert!(reg_a.pending_account_renames().unwrap().is_empty());
    let listed_after = reg_a.list("owner-a", Some("claude")).unwrap();
    assert!(listed_after[0].pending_rename_peers.is_empty());
}

fn write_codex_auth_json(
    registry: &ProviderAccountProfileRegistry,
    owner: &str,
    profile_id: &str,
    account_id: &str,
) {
    let doc = registry.read_document().unwrap();
    let stored = resolve_stored_profile(&doc, owner, "codex", profile_id).unwrap();
    let ProviderAccountLocator::Codex { codex_home } = &stored.locator else {
        panic!("expected Codex locator");
    };
    fs::create_dir_all(codex_home).unwrap();
    let payload = format!(
        r#"{{"tokens":{{"account_id":"{account_id}","access_token":"tok-synthetic-{profile_id}"}}}}"#
    );
    fs::write(codex_home.join("auth.json"), payload).unwrap();
}

#[test]
fn row3288_codex_with_account_id_exports_and_materializes_replica_on_other_machine() {
    let root = crate::test_support::TestTempDir::new("row3288-codex-replica-export");
    let reg_a = ProviderAccountProfileRegistry::open(root.join("machine-a/provider-accounts.json"))
        .unwrap();
    let reg_b = ProviderAccountProfileRegistry::open(root.join("machine-b/provider-accounts.json"))
        .unwrap();

    let acct = reg_a.create_managed("owner-a", "codex", "alice").unwrap();
    write_codex_auth_json(&reg_a, "owner-a", &acct.profile_id, "ws-team-1111");
    reg_a
        .update_observation(
            "owner-a",
            "codex",
            &acct.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("alice@team.example".into()),
            None,
            None,
            None,
        )
        .unwrap();

    let doc = reg_a.read_document().unwrap();
    let stored = resolve_stored_profile(&doc, "owner-a", "codex", &acct.profile_id).unwrap();
    assert_eq!(stored.provider_account_id.as_deref(), Some("ws-team-1111"));

    let materialization = reg_a
        .export_materialization("owner-a", "codex", &acct.profile_id)
        .unwrap();
    assert_eq!(
        materialization.profile.provider_account_id, None,
        "non-Claude materialization must not export provider_account_id because receivers reject non-Claude IDs"
    );
    reg_b
        .materialize_replica("owner-a", &materialization)
        .expect("receiver must materialize exported Codex account with tokens.account_id");

    let managed_ctx = reg_a
        .export_managed_context_materialization("owner-a", "codex", &acct.profile_id)
        .unwrap();
    assert_eq!(
        managed_ctx.profile.provider_account_id, None,
        "managed-context Codex materialization must not export provider_account_id"
    );
}

#[test]
fn row3288_codex_shared_workspace_id_does_not_join_different_members_or_unknown_email() {
    let (_root, registry) = row3288_fixture();
    let alice = registry
        .create_managed("owner-a", "codex", "Alice")
        .unwrap();
    let unknown = registry
        .create_managed("owner-a", "codex", "UnknownMember")
        .unwrap();
    let bob = registry.create_managed("owner-a", "codex", "Bob").unwrap();
    let alice_personal = registry
        .create_managed("owner-a", "codex", "AlicePersonal")
        .unwrap();

    write_codex_auth_json(&registry, "owner-a", &alice.profile_id, "ws-shared-team");
    write_codex_auth_json(&registry, "owner-a", &unknown.profile_id, "ws-shared-team");
    write_codex_auth_json(&registry, "owner-a", &bob.profile_id, "ws-shared-team");
    write_codex_auth_json(
        &registry,
        "owner-a",
        &alice_personal.profile_id,
        "ws-personal-solo",
    );

    registry
        .update_observation(
            "owner-a",
            "codex",
            &alice.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("alice@team.example".into()),
            None,
            None,
            None,
        )
        .unwrap();
    registry
        .update_observation(
            "owner-a",
            "codex",
            &unknown.profile_id,
            ProviderAccountAuthState::Authenticated,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    registry
        .update_observation(
            "owner-a",
            "codex",
            &bob.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("bob@team.example".into()),
            None,
            None,
            None,
        )
        .unwrap();
    registry
        .update_observation(
            "owner-a",
            "codex",
            &alice_personal.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("alice@team.example".into()),
            None,
            None,
            None,
        )
        .expect("same email in a different ChatGPT workspace must coexist");

    let listed = registry.list("owner-a", Some("codex")).unwrap();
    assert_eq!(
        listed.len(),
        4,
        "shared ChatGPT workspace ID must never merge colleagues or an unknown-email member"
    );

    let usage = registry.usage_accounts("owner-a", "machine-a").unwrap();
    assert_eq!(usage.len(), 4);
    let distinct_ids: BTreeSet<&str> = usage
        .iter()
        .map(|entry| entry.account_id.as_str())
        .collect();
    assert_eq!(
        distinct_ids.len(),
        4,
        "colleagues in one ChatGPT workspace, an unknown-email member, and a second workspace must all have distinct usage account IDs"
    );

    let alice_dup = registry
        .create_managed("owner-a", "codex", "AliceDup")
        .unwrap();
    write_codex_auth_json(
        &registry,
        "owner-a",
        &alice_dup.profile_id,
        "ws-shared-team",
    );
    let dup_err = registry
        .update_observation(
            "owner-a",
            "codex",
            &alice_dup.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("alice@team.example".into()),
            None,
            None,
            None,
        )
        .unwrap_err();
    assert!(
        matches!(dup_err, DaemonError::DuplicateProviderAccount { .. }),
        "same email in the same ChatGPT workspace must still be rejected as duplicate, got: {dup_err}"
    );
}

#[test]
fn row3288_codex_shared_workspace_id_does_not_drop_colleagues_pending_rename() {
    let root = crate::test_support::TestTempDir::new("row3288-codex-shared-ws-rename");
    let reg_a = ProviderAccountProfileRegistry::open(root.join("machine-a.json")).unwrap();
    let reg_b = ProviderAccountProfileRegistry::open(root.join("machine-b.json")).unwrap();

    let alice_a = reg_a.create_managed("owner-a", "codex", "Alice").unwrap();
    let bob_a = reg_a.create_managed("owner-a", "codex", "Bob").unwrap();
    write_codex_auth_json(&reg_a, "owner-a", &alice_a.profile_id, "ws-shared-team");
    write_codex_auth_json(&reg_a, "owner-a", &bob_a.profile_id, "ws-shared-team");
    reg_a
        .update_observation(
            "owner-a",
            "codex",
            &alice_a.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("alice@team.example".into()),
            None,
            None,
            None,
        )
        .unwrap();
    reg_a
        .update_observation(
            "owner-a",
            "codex",
            &bob_a.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("bob@team.example".into()),
            None,
            None,
            None,
        )
        .unwrap();

    let (_alice_renamed, pending_alice) = reg_a
        .rename_with_everywhere(
            "owner-a",
            "codex",
            &alice_a.profile_id,
            "AliceRenamed",
            true,
            "kernel-a",
            10_000,
        )
        .unwrap();
    let pending_alice = pending_alice.unwrap();
    reg_a
        .record_pending_rename_delivery(
            &pending_alice.stamp.op_id,
            &[],
            vec!["OfflineLaptop".to_string()],
            false,
        )
        .unwrap();

    let listed_a = reg_a.list("owner-a", Some("codex")).unwrap();
    let bob_listed = listed_a
        .iter()
        .find(|p| p.profile_id == bob_a.profile_id)
        .expect("bob listed");
    assert!(
        bob_listed.pending_rename_peers.is_empty(),
        "Bob in the same ChatGPT workspace must not inherit Alice's pending_rename_peers"
    );

    let (_bob_renamed, _pending_bob) = reg_a
        .rename_with_everywhere(
            "owner-a",
            "codex",
            &bob_a.profile_id,
            "BobRenamed",
            true,
            "kernel-a",
            10_500,
        )
        .unwrap();
    assert_eq!(
        reg_a.pending_account_renames().unwrap().len(),
        2,
        "renaming Bob must not supersede Alice's open pending rename in the same ChatGPT workspace"
    );

    let bob_b = reg_b
        .create_managed("owner-a", "codex", "BobLocal")
        .unwrap();
    let unknown_b = reg_b
        .create_managed("owner-a", "codex", "UnknownLocal")
        .unwrap();
    write_codex_auth_json(&reg_b, "owner-a", &bob_b.profile_id, "ws-shared-team");
    write_codex_auth_json(&reg_b, "owner-a", &unknown_b.profile_id, "ws-shared-team");
    reg_b
        .update_observation(
            "owner-a",
            "codex",
            &bob_b.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("bob@team.example".into()),
            None,
            None,
            None,
        )
        .unwrap();
    reg_b
        .update_observation(
            "owner-a",
            "codex",
            &unknown_b.profile_id,
            ProviderAccountAuthState::Authenticated,
            None,
            None,
            None,
            None,
        )
        .unwrap();

    let outcome = reg_b
        .apply_remote_rename(
            "owner-a",
            "kernel-b",
            &pending_alice.identity,
            &pending_alice.label,
            pending_alice.stamp.clone(),
        )
        .unwrap();
    assert_eq!(
        outcome,
        RemoteAccountRenameOutcome::NotPresent,
        "remote rename for Alice must not match Bob or an unknown-email colleague sharing the ChatGPT workspace ID"
    );
    assert_eq!(
        reg_b
            .get("owner-a", "codex", &bob_b.profile_id)
            .unwrap()
            .label,
        "BobLocal"
    );
    assert_eq!(
        reg_b
            .get("owner-a", "codex", &unknown_b.profile_id)
            .unwrap()
            .label,
        "UnknownLocal"
    );
}

#[test]
fn row3288_explicit_legacy_copy_name_is_never_overwritten_on_identity_refresh() {
    let (_temp, registry) = row3288_fixture();
    let created = registry
        .create_managed("owner-a", "claude", "Claude copy")
        .unwrap();
    assert_eq!(created.label, "Claude copy");

    // Refreshing identity must never overwrite a name the person explicitly chose,
    // even when that name matches a legacy copy pattern like "Claude copy".
    let updated = registry
        .update_observation(
            "owner-a",
            "claude",
            &created.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("alice@example.com".into()),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        updated.label, "Claude copy",
        "Explicit person-chosen name 'Claude copy' must not be overwritten on identity refresh"
    );

    // Explicitly renaming an existing account to a legacy-shaped name also stays untouched.
    let second = registry.create_managed("owner-a", "codex", "Work").unwrap();
    let renamed = registry
        .rename("owner-a", "codex", &second.profile_id, "Codex copy")
        .unwrap();
    assert_eq!(renamed.label, "Codex copy");
    let refreshed = registry
        .update_observation(
            "owner-a",
            "codex",
            &second.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("bob@example.com".into()),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        refreshed.label, "Codex copy",
        "Explicit rename to 'Codex copy' must not be overwritten on identity refresh"
    );
}

#[test]
fn row1864_copied_account_with_missing_label_source_keeps_custom_name_across_identity_refresh() {
    crate::test_support::isolated_env_test!();
    use std::os::unix::fs::PermissionsExt;

    let root = crate::test_support::TestTempDir::new("row1864-missing-label-source");
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let fake_claude = root.join("claude");
    fs::write(
        &fake_claude,
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 2.2.0; exit 0; fi\nprintf '%s\\n' '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"num_turns\":1,\"usage\":{\"output_tokens\":7},\"result\":\"OK\"}'\n",
    )
    .unwrap();
    fs::set_permissions(&fake_claude, fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("CHARIOX_HOME", home.join(".chariox"));
    std::env::set_var("CHARIOX_CLAUDE_BIN", &fake_claude);

    let mut config = crate::config::DaemonConfig::for_tests();
    let vault = home.join("fixture-vault");
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault.display().to_string();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault,
        "fixture-pass",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();

    let registry = ProviderAccountProfileRegistry::open(home.join("provider-accounts.json"))
        .expect("open registry");

    let mk_binding =
        |op: &str, src_profile: &str| crate::provider_account_copy::ProviderAccountCopyBinding {
            operation_id: op.into(),
            provider: "claude".into(),
            source_profile_id: src_profile.into(),
            source_kernel_id: "kernel-home-1864".into(),
            source_key_thumbprint: "a".repeat(64),
            target_kernel_id: "kernel-worker-1864".into(),
            target_key_thumbprint: "b".repeat(64),
            replace: false,
        };
    let mk_cred = |tag: &str| {
        crate::provider_account_copy::ProviderAccountCopyCredential::new(format!(
            "sk-ant-oat01-SYNTHETIC-row1864-{tag}"
        ))
    };

    // 1. Metadata carries a custom name and an email identity, but omits label_source (None).
    // The installed copy must keep "Studio Opus" instead of defaulting to AutomaticIdentity
    // and immediately overwriting it with "alice".
    let binding_custom = mk_binding("op-custom-none", "src-custom");
    let meta_custom = crate::provider_account_copy::ProviderAccountCopyMetadata {
        label: Some("Studio Opus".into()),
        label_source: None,
        label_stamp: None,
        identity_summary: Some("alice@one.example".into()),
        provider_account_id: None,
        lineage_id: Some("lin-row1864-custom".into()),
    };
    registry
        .install_account_copy_with_metadata(
            &config,
            "owner-a",
            &binding_custom,
            &mk_cred("custom"),
            None,
            Some("mach-home-1864"),
            Some(&meta_custom),
        )
        .unwrap();
    let custom_id = binding_custom.target_profile_id();
    assert_eq!(
        registry.get("owner-a", "claude", &custom_id).unwrap().label,
        "Studio Opus",
        "copied account with label_source=None must keep custom name instead of overwriting with email local part"
    );
    let custom_refreshed = registry
        .update_observation(
            "owner-a",
            "claude",
            &custom_id,
            ProviderAccountAuthState::Authenticated,
            Some("alice@one.example".into()),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        custom_refreshed.label, "Studio Opus",
        "subsequent identity refresh must not overwrite inferred explicit copied name"
    );

    // 2. Older-peer install with only origin labels (no account_metadata) keeps custom name on later refresh.
    let binding_origin = mk_binding("op-origin-only", "src-origin");
    registry
        .install_account_copy_with_origin_labels(
            &config,
            "owner-a",
            &binding_origin,
            &mk_cred("origin"),
            Some("Design Bench"),
            Some("mach-home-1864"),
        )
        .unwrap();
    let origin_id = binding_origin.target_profile_id();
    assert_eq!(
        registry.get("owner-a", "claude", &origin_id).unwrap().label,
        "Design Bench"
    );
    let origin_refreshed = registry
        .update_observation(
            "owner-a",
            "claude",
            &origin_id,
            ProviderAccountAuthState::Authenticated,
            Some("bob@one.example".into()),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        origin_refreshed.label, "Design Bench",
        "origin-only copied custom name must survive identity observation"
    );

    // 3. Missing label_source with an automatic alias ("claude1") still upgrades to the email local part.
    let binding_alias = mk_binding("op-alias-none", "src-alias");
    let meta_alias = crate::provider_account_copy::ProviderAccountCopyMetadata {
        label: Some("claude1".into()),
        label_source: None,
        label_stamp: None,
        identity_summary: Some("carol@one.example".into()),
        provider_account_id: None,
        lineage_id: Some("lin-row1864-alias".into()),
    };
    registry
        .install_account_copy_with_metadata(
            &config,
            "owner-a",
            &binding_alias,
            &mk_cred("alias"),
            None,
            Some("mach-home-1864"),
            Some(&meta_alias),
        )
        .unwrap();
    assert_eq!(
        registry
            .get("owner-a", "claude", &binding_alias.target_profile_id())
            .unwrap()
            .label,
        "carol",
        "automatic alias with label_source=None must still upgrade to email identity"
    );

    // 4. Missing label_source matching the email local part stays AutomaticIdentity and disambiguates cross-domain.
    let existing_dana = registry.create_managed("owner-a", "claude", "").unwrap();
    registry
        .update_observation(
            "owner-a",
            "claude",
            &existing_dana.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("dana@two.example".into()),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        registry
            .get("owner-a", "claude", &existing_dana.profile_id)
            .unwrap()
            .label,
        "dana"
    );
    let binding_email = mk_binding("op-email-none", "src-email");
    let meta_email = crate::provider_account_copy::ProviderAccountCopyMetadata {
        label: Some("dana".into()),
        label_source: None,
        label_stamp: None,
        identity_summary: Some("dana@one.example".into()),
        provider_account_id: None,
        lineage_id: Some("lin-row1864-email".into()),
    };
    registry
        .install_account_copy_with_metadata(
            &config,
            "owner-a",
            &binding_email,
            &mk_cred("email"),
            None,
            Some("mach-home-1864"),
            Some(&meta_email),
        )
        .unwrap();
    assert_eq!(
        registry
            .get("owner-a", "claude", &binding_email.target_profile_id())
            .unwrap()
            .label,
        "dana@one.example"
    );
    assert_eq!(
        registry
            .get("owner-a", "claude", &existing_dana.profile_id)
            .unwrap()
            .label,
        "dana@two.example"
    );

    // 5. apply_copied_account_labels with a custom account name preserves it across identity refresh.
    let placeholder = registry
        .create_managed("owner-a", "claude", "placeholder-apply")
        .unwrap();
    let copy_id = "copy-556677880011223344556677";
    {
        let mut document = registry.write_document().unwrap();
        let stored = document
            .profiles
            .iter_mut()
            .find(|p| p.public.profile_id == placeholder.profile_id)
            .unwrap();
        stored.public.profile_id = copy_id.into();
        stored.public.label = "Copied account 55667788".into();
        stored.label_source = Some(ProviderAccountLabelSource::AutomaticAlias);
        stored.transferred_from = Some(TransferredAccountOrigin {
            source_kernel_id: "kernel-home-1864".into(),
            source_profile_id: "src-apply".into(),
            source_account_label: None,
            source_machine_label: None,
        });
        registry.persist_locked(&document).unwrap();
    }
    assert!(registry
        .apply_copied_account_labels(
            "owner-a",
            "claude",
            copy_id,
            Some("Ops Claude"),
            Some("mach-home-1864"),
        )
        .unwrap());
    let applied_refreshed = registry
        .update_observation(
            "owner-a",
            "claude",
            copy_id,
            ProviderAccountAuthState::Authenticated,
            Some("erin@one.example".into()),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        applied_refreshed.label, "Ops Claude",
        "apply_copied_account_labels custom name must survive identity observation"
    );

    // 6. apply_copied_account_labels persists inferred label_source even when label and origin already match.
    let same_label_placeholder = registry
        .create_managed("owner-a", "claude", "placeholder-same")
        .unwrap();
    let same_copy_id = "copy-667788990011223344556677";
    {
        let mut document = registry.write_document().unwrap();
        let stored = document
            .profiles
            .iter_mut()
            .find(|p| p.public.profile_id == same_label_placeholder.profile_id)
            .unwrap();
        stored.public.profile_id = same_copy_id.into();
        stored.public.label = "Ops Same".into();
        stored.label_source = None;
        stored.transferred_from = Some(TransferredAccountOrigin {
            source_kernel_id: "kernel-home-1864".into(),
            source_profile_id: "src-same".into(),
            source_account_label: Some("Ops Same".into()),
            source_machine_label: Some("mach-home-1864".into()),
        });
        registry.persist_locked(&document).unwrap();
    }
    assert!(registry
        .apply_copied_account_labels(
            "owner-a",
            "claude",
            same_copy_id,
            Some("Ops Same"),
            Some("mach-home-1864"),
        )
        .unwrap());
    let reopened = ProviderAccountProfileRegistry::open(home.join("provider-accounts.json"))
        .expect("reopen registry");
    let same_refreshed = reopened
        .update_observation(
            "owner-a",
            "claude",
            same_copy_id,
            ProviderAccountAuthState::Authenticated,
            Some("frank@one.example".into()),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        same_refreshed.label, "Ops Same",
        "inferred label_source must persist even when public.label already matched"
    );

    crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
}

#[test]
fn row1864_apply_copied_account_labels_keeps_collided_automatic_and_explicit_legacy_names() {
    crate::test_support::isolated_env_test!();
    use std::os::unix::fs::PermissionsExt;

    let root = crate::test_support::TestTempDir::new("row1864-apply-copied-edge-cases");
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let fake_claude = root.join("claude");
    fs::write(
        &fake_claude,
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 2.2.0; exit 0; fi\nprintf '%s\\n' '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"num_turns\":1,\"usage\":{\"output_tokens\":7},\"result\":\"OK\"}'\n",
    )
    .unwrap();
    fs::set_permissions(&fake_claude, fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("CHARIOX_HOME", home.join(".chariox"));
    std::env::set_var("CHARIOX_CLAUDE_BIN", &fake_claude);

    let mut config = crate::config::DaemonConfig::for_tests();
    let vault = home.join("fixture-vault");
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault.display().to_string();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault,
        "fixture-pass",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();

    let registry = ProviderAccountProfileRegistry::open(home.join("provider-accounts.json"))
        .expect("open registry");

    let mk_binding =
        |op: &str, src_profile: &str| crate::provider_account_copy::ProviderAccountCopyBinding {
            operation_id: op.into(),
            provider: "claude".into(),
            source_profile_id: src_profile.into(),
            source_kernel_id: "kernel-home-1864b".into(),
            source_key_thumbprint: "c".repeat(64),
            target_kernel_id: "kernel-worker-1864b".into(),
            target_key_thumbprint: "d".repeat(64),
            replace: false,
        };
    let mk_cred = |tag: &str| {
        crate::provider_account_copy::ProviderAccountCopyCredential::new(format!(
            "sk-ant-oat01-SYNTHETIC-row1864b-{tag}"
        ))
    };

    // 1. Collided AutomaticAlias pull: target already has "claude1", pulls Home's "claude1" ->
    // installed as "claude1-2", then provider_account_copy_offer calls apply_copied_account_labels.
    // Must stay AutomaticAlias (not Explicit) so identity observation upgrades it to "carol".
    let existing_alias = registry.create_managed("owner-a", "claude", "").unwrap();
    assert_eq!(existing_alias.label, "claude1");

    let binding_alias = mk_binding("op-pull-alias-collision", "src-alias-col");
    let meta_alias = crate::provider_account_copy::ProviderAccountCopyMetadata {
        label: Some("claude1".into()),
        label_source: Some(ProviderAccountLabelSource::AutomaticAlias),
        label_stamp: None,
        identity_summary: None,
        provider_account_id: None,
        lineage_id: Some("lin-row1864b-alias".into()),
    };
    registry
        .install_account_copy_with_metadata(
            &config,
            "owner-a",
            &binding_alias,
            &mk_cred("alias-col"),
            Some("claude1"),
            Some("mach-home-1864b"),
            Some(&meta_alias),
        )
        .unwrap();
    let alias_copy_id = binding_alias.target_profile_id();
    assert_eq!(
        registry
            .get("owner-a", "claude", &alias_copy_id)
            .unwrap()
            .label,
        "claude1-2"
    );
    registry
        .apply_copied_account_labels(
            "owner-a",
            "claude",
            &alias_copy_id,
            Some("claude1"),
            Some("mach-home-1864b"),
        )
        .unwrap();
    let upgraded = registry
        .update_observation(
            "owner-a",
            "claude",
            &alias_copy_id,
            ProviderAccountAuthState::Authenticated,
            Some("carol@one.example".into()),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        upgraded.label, "carol",
        "collided automatic alias pull ('claude1-2') must stay AutomaticAlias and upgrade on identity refresh"
    );

    // 2. Collided AutomaticIdentity pull in real Claude pull order (identity_summary = None):
    // target already has "carol" (carol@one.example), pulls another automatic "carol" with
    // identity_summary = None -> installed as "carol-2" (AutomaticIdentity), then
    // apply_copied_account_labels runs BEFORE update_observation. Must keep AutomaticIdentity
    // (not freeze as Explicit) so later update_observation disambiguates to "carol@two.example".
    let binding_ident = mk_binding("op-pull-ident-collision", "src-ident-col");
    let meta_ident = crate::provider_account_copy::ProviderAccountCopyMetadata {
        label: Some("carol".into()),
        label_source: Some(ProviderAccountLabelSource::AutomaticIdentity),
        label_stamp: None,
        identity_summary: None,
        provider_account_id: None,
        lineage_id: Some("lin-row1864b-ident".into()),
    };
    registry
        .install_account_copy_with_metadata(
            &config,
            "owner-a",
            &binding_ident,
            &mk_cred("ident-col"),
            Some("carol"),
            Some("mach-home-1864b"),
            Some(&meta_ident),
        )
        .unwrap();
    let ident_copy_id = binding_ident.target_profile_id();
    assert_eq!(
        registry
            .get("owner-a", "claude", &ident_copy_id)
            .unwrap()
            .label,
        "carol-2"
    );
    registry
        .apply_copied_account_labels(
            "owner-a",
            "claude",
            &ident_copy_id,
            Some("carol"),
            Some("mach-home-1864b"),
        )
        .unwrap();
    let ident_refreshed = registry
        .update_observation(
            "owner-a",
            "claude",
            &ident_copy_id,
            ProviderAccountAuthState::Authenticated,
            Some("carol@two.example".into()),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        ident_refreshed.label, "carol@two.example",
        "collided automatic identity pull with identity_summary=None must remain AutomaticIdentity and disambiguate on later observation"
    );

    // 2b. Pulling a source AutomaticIdentity profile whose label on the source kernel was
    // collision-suffixed (e.g. "erin-2" with identity_summary="erin@one.example"): install
    // upgrades it to "erin", and apply_copied_account_labels(..., Some("erin-2"), ...) must
    // preserve "erin" and AutomaticIdentity instead of resetting to "erin-2" (Explicit).
    let binding_suffixed = mk_binding("op-pull-ident-suffixed-src", "src-ident-suf");
    let meta_suffixed = crate::provider_account_copy::ProviderAccountCopyMetadata {
        label: Some("erin-2".into()),
        label_source: Some(ProviderAccountLabelSource::AutomaticIdentity),
        label_stamp: None,
        identity_summary: Some("erin@one.example".into()),
        provider_account_id: None,
        lineage_id: Some("lin-row1864b-suffixed".into()),
    };
    registry
        .install_account_copy_with_metadata(
            &config,
            "owner-a",
            &binding_suffixed,
            &mk_cred("ident-suf"),
            Some("erin-2"),
            Some("mach-home-1864b"),
            Some(&meta_suffixed),
        )
        .unwrap();
    let suffixed_copy_id = binding_suffixed.target_profile_id();
    assert_eq!(
        registry
            .get("owner-a", "claude", &suffixed_copy_id)
            .unwrap()
            .label,
        "erin"
    );
    registry
        .apply_copied_account_labels(
            "owner-a",
            "claude",
            &suffixed_copy_id,
            Some("erin-2"),
            Some("mach-home-1864b"),
        )
        .unwrap();
    assert_eq!(
        registry
            .get("owner-a", "claude", &suffixed_copy_id)
            .unwrap()
            .label,
        "erin",
        "apply_copied_account_labels must preserve authoritative AutomaticIdentity label even when source offer label is collision-suffixed"
    );

    // 3. Pulling an account explicitly named "Claude copy" must not be overwritten by apply_copied_account_labels.
    let binding_explicit = mk_binding("op-pull-explicit-legacy", "src-explicit-legacy");
    let meta_explicit = crate::provider_account_copy::ProviderAccountCopyMetadata {
        label: Some("Claude copy".into()),
        label_source: Some(ProviderAccountLabelSource::Explicit),
        label_stamp: None,
        identity_summary: Some("dave@one.example".into()),
        provider_account_id: None,
        lineage_id: Some("lin-row1864b-explicit".into()),
    };
    registry
        .install_account_copy_with_metadata(
            &config,
            "owner-a",
            &binding_explicit,
            &mk_cred("explicit-legacy"),
            Some("Claude copy"),
            Some("mach-home-1864b"),
            Some(&meta_explicit),
        )
        .unwrap();
    let explicit_copy_id = binding_explicit.target_profile_id();
    assert_eq!(
        registry
            .get("owner-a", "claude", &explicit_copy_id)
            .unwrap()
            .label,
        "Claude copy"
    );
    assert!(!registry
        .apply_copied_account_labels(
            "owner-a",
            "claude",
            &explicit_copy_id,
            Some("Claude copy"),
            Some("mach-home-1864b"),
        )
        .unwrap());
    assert_eq!(
        registry
            .get("owner-a", "claude", &explicit_copy_id)
            .unwrap()
            .label,
        "Claude copy",
        "apply_copied_account_labels must never overwrite an Explicit 'Claude copy' label"
    );
    let explicit_refreshed = registry
        .update_observation(
            "owner-a",
            "claude",
            &explicit_copy_id,
            ProviderAccountAuthState::Authenticated,
            Some("dave@one.example".into()),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        explicit_refreshed.label, "Claude copy",
        "Explicit 'Claude copy' must remain intact across identity observation"
    );

    crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
}

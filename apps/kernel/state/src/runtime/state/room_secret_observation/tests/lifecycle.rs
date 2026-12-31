// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08/MP-10/MP-11: metadata races and public corrupt-registry recovery.
use super::*;
use super::super::super::browser_controller_action_execution_runtime_state::computer_input_reconcile_test_support::TestRoom;

pub struct IsolatedHome(Option<std::ffi::OsString>);
impl IsolatedHome {
    pub fn new(root: &std::path::Path) -> Self {
        let previous = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", root.join("home"));
        Self(previous)
    }
}
impl Drop for IsolatedHome {
    fn drop(&mut self) {
        match &self.0 {
            Some(previous) => std::env::set_var("CHARIOX_HOME", previous),
            None => std::env::remove_var("CHARIOX_HOME"),
        }
    }
}

#[tokio::test]
async fn waiting_secret_input_reloads_metadata_cases() {
    {
        eprintln!("case: waiting_secret_input_reloads_removed_handle");
        waiting_secret_input_reloads_metadata("remove").await;
    }
    {
        eprintln!("case: waiting_browser_secret_input_reloads_host_policy");
        waiting_secret_input_reloads_metadata("host").await;
    }
    {
        eprintln!("case: waiting_secret_input_reloads_source_and_provenance");
        waiting_secret_input_reloads_metadata("source").await;
    }
    {
        eprintln!("case: waiting_computer_secret_input_reloads_use_policy");
        waiting_secret_input_reloads_metadata("computer-use").await;
    }
}

async fn waiting_secret_input_reloads_metadata(change: &str) {
    let _environment = crate::env_lock::lock();
    let root = TestRoot::new();
    let _home = IsolatedHome::new(root.path());
    let room = TestRoom::new("vault-input-metadata-race");
    let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
    let mut credential = browser_credential("login", "old-key");
    if change == "computer-use" {
        credential.allowed_uses = vec![crate::config::UserCredentialUse::Computer];
        credential.injection = crate::config::UserCredentialInjectionConfig::Computer;
    }
    registry.upsert(credential.clone()).unwrap();
    let mutation = room.runtime.vault_observation_mutation_guard().await;
    let input = room
        .runtime
        .room_secret_input_service(&room.session_id, "login");
    tokio::pin!(input);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), &mut input)
            .await
            .is_err()
    );
    // Same registry writes as the lifecycle APIs, while holding their writer lock.
    match change {
        "remove" => {
            registry.remove("login").unwrap();
        }
        "host" => {
            credential.allowed_hosts = vec!["other.test".into()];
            registry.upsert(credential).unwrap();
        }
        "source" => {
            credential.source = crate::config::UserCredentialSourceConfig::Vault {
                key: "new-key".into(),
            };
            registry.upsert(credential).unwrap();
        }
        _ => {
            credential.allowed_uses = vec![crate::config::UserCredentialUse::Browser];
            credential.injection = crate::config::UserCredentialInjectionConfig::Browser;
            registry.upsert(credential).unwrap();
        }
    }
    drop(mutation);
    let acquired = input.await;
    if change == "remove" {
        assert!(
            acquired.is_err(),
            "MP-08/MP-10/MP-11: waiting input must reject a removed handle"
        );
        return;
    }
    let (service, _guard) = acquired.unwrap();
    match change {
        "host" => assert!(
            service
                .validate_browser_secret_input_for_target_url("login", "https://fixture.test/login")
                .is_err(),
            "MP-08/MP-10/MP-11: waiting fill must obey current host policy"
        ),
        "source" => {
            assert_eq!(
                service.credential_vault_key("login").unwrap(),
                Some("new-key")
            );
            let store = &room.runtime.owned.room_secret_observations;
            let rooms = store.rooms.lock().unwrap();
            assert_eq!(
                rooms[&room.session_id].vault_keys,
                BTreeSet::from(["new-key".into()])
            );
        }
        _ => assert!(
            service.validate_computer_secret_input("login").is_err(),
            "MP-08/MP-10/MP-11: waiting Computer input must obey current use policy"
        ),
    }
}

#[tokio::test]
async fn corrupt_restarted_room_public_lifecycle_cases() {
    {
        eprintln!("case: corrupt_restarted_room_cannot_block_unrelated_credential_removal");
        corrupt_restarted_room_public_lifecycle(false).await;
    }
    {
        eprintln!("case: corrupt_restarted_room_remains_publicly_deletable");
        corrupt_restarted_room_public_lifecycle(true).await;
    }
}

async fn corrupt_restarted_room_public_lifecycle(delete_only: bool) {
    let _environment = crate::env_lock::lock();
    for corruption in ["truncated", "undecryptable"] {
        let root = TestRoot::new();
        let _home = IsolatedHome::new(root.path());
        let mut room = TestRoom::new("vault-corrupt-public-lifecycle");
        let config = room.runtime.owned.config_projection.snapshot();
        let path = root.path().join("observations");
        let store = RoomSecretObservations::new(path.clone(), BTreeSet::new())
            .with_identity(&config.relay_private_key);
        store
            .register_credential_source(&room.session_id, Some("damaged-key"))
            .unwrap();
        store.register(&room.session_id, "synthetic-only").unwrap();
        if corruption == "truncated" {
            std::fs::write(store.registry_path(&room.session_id), b"{").unwrap();
        } else {
            // Authenticated ciphertext for another Room cannot be opened here.
            store.register("other-room", "synthetic-other").unwrap();
            std::fs::copy(
                store.registry_path("other-room"),
                store.registry_path(&room.session_id),
            )
            .unwrap();
        }
        room.runtime.owned.room_secret_observations =
            RoomSecretObservations::new(path, BTreeSet::new())
                .with_identity(&config.relay_private_key);
        let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
        registry
            .upsert(browser_credential("unrelated", "unrelated-key"))
            .unwrap();
        if !delete_only {
            crate::runtime::capability_registry::execute_capability_registry_request(
                &room.runtime,
                crate::local::LocalDaemonRequest::RemoveCredential(
                    crate::local::RemoveCredentialRequest {
                        id: "unrelated".into(),
                    },
                ),
                config.user_config.credential_vault.clone(),
            )
            .await
            .expect("MP-08/MP-10/MP-11: corrupt Room must not veto unrelated Vault mutation");
            assert!(registry.get("unrelated").unwrap().is_none());
        }
        let store = &room.runtime.owned.room_secret_observations;
        assert!(store.withholds_history(&room.session_id, 0));
        assert!(store
            .require(&room.session_id, true)
            .unwrap_err()
            .to_string()
            .contains("Room observation state is fenced"));
        assert_eq!(
            store
                .scrub_runtime_result(&room.session_id, "workflow ack committed".to_string())
                .unwrap(),
            "workflow ack committed"
        );
        assert!(!store
            .uses_vault_key(&room.session_id, "unrelated-key")
            .unwrap());
        let restarted = RoomSecretObservations::new(store.root.clone(), BTreeSet::new())
            .with_identity(&config.relay_private_key);
        assert!(restarted.require(&room.session_id, true).is_err());
        assert!(restarted.withholds_history(&room.session_id, 0));
        assert!(!restarted
            .uses_vault_key(&room.session_id, "unrelated-key")
            .unwrap());
        if !delete_only {
            // Same callback as verified fresh provisioning, with no human interaction.
            let mut fresh_slice = pending_test_slice(&crate::slice::SliceStore::default(), "fresh");
            fresh_slice.environment_session_id = Some(room.session_id.clone());
            room.runtime
                .reset_fresh_slice_observation_environment(&fresh_slice)
                .await
                .unwrap();
            assert!(store.require(&room.session_id, true).is_ok());
            assert!(store.withholds_history(&room.session_id, 0));
            assert!(room
                .runtime
                .owned
                .session_store
                .get_session(&room.session_id)
                .unwrap()
                .active_interactions()
                .is_empty());
        }
        room.runtime
            .delete_session_id(&room.session_id)
            .await
            .expect("MP-08/MP-10/MP-11: public Room deletion must recover a corrupt registry");
        let store = &room.runtime.owned.room_secret_observations;
        assert!(!store.registry_path(&room.session_id).exists());
        assert!(!store.marker(&room.session_id).exists());
    }
}

#[tokio::test]
async fn public_history_new_vault_credential_retires_prior_public_value() {
    // MP-08 / MP-10 / MP-11: supplementary regression for the real hidden-input
    // Vault creation drill. Only successful creation can invalidate public text.
    let _environment = crate::env_lock::lock();
    let root = TestRoot::new();
    let _home = IsolatedHome::new(root.path());
    let room = TestRoom::new("vault-public-history-creation");
    let owner = room
        .runtime
        .owned
        .session_store
        .get_session(&room.session_id)
        .unwrap()
        .owner_user_id()
        .to_owned();
    let history = &room.runtime.owned.operational_history_store;
    let prior = history
        .append_operational_event(
            crate::history::HistoryEventKind::UserPrompt,
            None,
            Some("before synthetic_vault_creation_value".into()),
            Default::default(),
            crate::history::HistoryEventTurnContext {
                session_id: Some(room.session_id.clone()),
                agent_id: Some(room.agent_id.clone()),
                public_history_owner_user_id: Some(owner.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    let safe = history
        .append_operational_event(
            crate::history::HistoryEventKind::UserPrompt,
            None,
            Some("earlier useful public review".into()),
            Default::default(),
            crate::history::HistoryEventTurnContext {
                session_id: Some(room.session_id.clone()),
                agent_id: Some(room.agent_id.clone()),
                public_history_owner_user_id: Some(owner.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    {
        let _guard = history.lock_public_history().unwrap();
        assert!(history
            .read_public_history_locked(&owner, &room.session_id, &prior.event_id)
            .unwrap()
            .is_some());
    }
    create_room_vault_credential(&room, &root, "creation", "synthetic_vault_creation_value").await;
    let _guard = history.lock_public_history().unwrap();
    assert!(history
        .search_public_history_locked(
            &owner,
            &room.session_id,
            None,
            "synthetic_vault_creation_value",
            50,
            None
        )
        .unwrap()
        .hits
        .is_empty());
    assert!(history
        .read_public_history_locked(&owner, &room.session_id, &prior.event_id)
        .unwrap()
        .is_none());
    assert!(
        history
            .read_public_history_locked(&owner, &room.session_id, &safe.event_id)
            .unwrap()
            .is_some(),
        "Vault creation must preserve unrelated public messages"
    );
}

#[tokio::test]
async fn public_history_protected_room_scrubs_fragmented_answers() {
    // MP-08 / MP-10 / MP-11: a value split across deltas is scrubbed when the
    // answer is assembled for read or turn; the stream itself is not withheld.
    let _environment = crate::env_lock::lock();
    let root = TestRoot::new();
    let _home = IsolatedHome::new(root.path());
    let room = TestRoom::new("public-history-split-secret");
    let mut config = room.runtime.owned.config_projection.snapshot();
    config.room_agent_tools = true;
    room.runtime.owned.config_projection.update(config);
    let session = room
        .runtime
        .owned
        .session_store
        .get_session(&room.session_id)
        .unwrap();
    let actor = room
        .runtime
        .owned
        .agent_store
        .get_agent(&room.agent_id)
        .unwrap();
    room.runtime
        .owned
        .room_secret_observations
        .register(&room.session_id, "split_canary")
        .unwrap();
    let history = &room.runtime.owned.operational_history_store;
    let append = |text: &str| {
        history
            .append_transcript(
                &crate::history::SessionHistoryEntry::provider_output(
                    &room.session_id,
                    "split-run",
                    Some(&room.agent_id),
                    crate::terminal::TerminalOutputKind::ProviderOutput,
                    Some("split-message".into()),
                    text.to_owned(),
                ),
                crate::history::HistoryEventTurnContext {
                    session_id: Some(room.session_id.clone()),
                    agent_id: Some(room.agent_id.clone()),
                    provider_run_id: Some("split-run".into()),
                    prompt_id: Some("split-prompt".into()),
                    public_history_owner_user_id: Some(session.owner_user_id().into()),
                    ..Default::default()
                },
            )
            .unwrap()
    };
    let first = append("prefix split_");
    append("canary suffix");
    let read = room
        .runtime
        .read_room_history(&session, &actor, first.event_id, None, 0)
        .await
        .unwrap();
    assert!(read.ok);
    assert_eq!(read.payload["event"]["text"], "prefix [redacted] suffix");
    let turn = room
        .runtime
        .room_public_turn(
            &session,
            &actor,
            serde_json::from_value(serde_json::json!({"turn_ref":"split-prompt"})).unwrap(),
        )
        .await
        .unwrap();
    assert!(!turn.payload.to_string().contains("split_canary"));
}

// MP-08 / MP-10 / MP-11: the runtime credential tools stamp the caller's Room
// into metadata before this Vault mutation.
async fn create_room_vault_credential(room: &TestRoom, root: &TestRoot, id: &str, secret: &str) {
    let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
    let mut credential = browser_credential(id, &format!("{id}-key"));
    credential.metadata =
        Some(serde_json::from_value(serde_json::json!({"session_id":room.session_id})).unwrap());
    let vault_config = crate::config::UserCredentialVaultConfig {
        path: root.path().join("vault").display().to_string(),
        ..Default::default()
    };
    crate::secret::create_chariox_encrypted_vault_for_test(
        std::path::Path::new(&vault_config.path),
        "synthetic-passphrase-only",
    )
    .unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        std::path::Path::new(&vault_config.path),
        "synthetic-passphrase-only",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    let service =
        crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), &vault_config).unwrap();
    room.runtime
        .upsert_observed_vault_credential(&service, &registry, credential, secret, false)
        .await
        .unwrap();
    crate::secret::lock_chariox_encrypted_vault(&vault_config.path).unwrap();
}

#[tokio::test]
async fn public_history_agent_vault_credential_keeps_room_output_visible() {
    // MP-08 / MP-10 / MP-11: a Vault value that was never inserted into the
    // Room is scrub-only. It must not fence the session's provider stream.
    let _environment = crate::env_lock::lock();
    let root = TestRoot::new();
    let _home = IsolatedHome::new(root.path());
    let room = TestRoom::new("vault-scrub-only");
    let mut config = room.runtime.owned.config_projection.snapshot();
    config.room_agent_tools = true;
    room.runtime.owned.config_projection.update(config);
    create_room_vault_credential(&room, &root, "generated", "synthetic_generated_value").await;
    let store = &room.runtime.owned.room_secret_observations;
    let session = room
        .runtime
        .owned
        .session_store
        .get_session(&room.session_id)
        .unwrap();
    let actor = room
        .runtime
        .owned
        .agent_store
        .get_agent(&room.agent_id)
        .unwrap();
    let entry = |text: &str| {
        crate::history::SessionHistoryEntry::provider_output(
            &room.session_id,
            "later-run",
            Some(&room.agent_id),
            crate::terminal::TerminalOutputKind::ProviderOutput,
            Some(format!("later-{text}")),
            text.to_owned(),
        )
    };
    assert_eq!(
        store
            .protect_transcript_entry(entry("later visible answer"))
            .text,
        "later visible answer"
    );
    let history = &room.runtime.owned.operational_history_store;
    let append = |text: &str| {
        history
            .append_transcript(
                &entry(text),
                crate::history::HistoryEventTurnContext {
                    session_id: Some(room.session_id.clone()),
                    agent_id: Some(room.agent_id.clone()),
                    provider_run_id: Some("later-run".into()),
                    prompt_id: Some("later-prompt".into()),
                    public_history_owner_user_id: Some(session.owner_user_id().into()),
                    ..Default::default()
                },
            )
            .unwrap()
    };
    let later = append("later visible answer");
    let echo = append("echo synthetic_generated_value");
    let events = store.protect_history_events(vec![later.clone(), echo]);
    assert_eq!(events[0].content.as_deref(), Some("later visible answer"));
    assert_eq!(events[1].content.as_deref(), Some("echo [redacted]"));
    let read = room
        .runtime
        .read_room_history(&session, &actor, later.event_id, None, 0)
        .await
        .unwrap();
    assert!(read.ok);
    assert_eq!(read.payload["event"]["text"], "later visible answer");
    let split = |text: &str| {
        history
            .append_transcript(
                &crate::history::SessionHistoryEntry::provider_output(
                    &room.session_id,
                    "later-run",
                    Some(&room.agent_id),
                    crate::terminal::TerminalOutputKind::ProviderOutput,
                    Some("split-stored-message".into()),
                    text.to_owned(),
                ),
                crate::history::HistoryEventTurnContext {
                    session_id: Some(room.session_id.clone()),
                    agent_id: Some(room.agent_id.clone()),
                    provider_run_id: Some("later-run".into()),
                    prompt_id: Some("later-prompt".into()),
                    public_history_owner_user_id: Some(session.owner_user_id().into()),
                    ..Default::default()
                },
            )
            .unwrap()
    };
    let first = split("prefix synthetic_");
    split("generated_value suffix");
    let read = room
        .runtime
        .read_room_history(&session, &actor, first.event_id, None, 0)
        .await
        .unwrap();
    assert_eq!(read.payload["event"]["text"], "prefix [redacted] suffix");
    let _guard = history.lock_public_history().unwrap();
    assert!(history
        .search_public_history_locked(
            session.owner_user_id(),
            &room.session_id,
            None,
            "synthetic_generated_value",
            50,
            None
        )
        .unwrap()
        .hits
        .is_empty());
}

// A Vault value request stores what the owner typed against the registry as it is when the
// Vault lifecycle lock is held, not as it was when the answer arrived.
struct RequestFixture {
    room: TestRoom,
    registry: crate::credential::CharioxCredentialRegistry,
    service: crate::secret::RuntimeSecretService,
    _root: TestRoot,
    _home: IsolatedHome,
    _environment: crate::env_lock::EnvGuard,
}

fn owner_credential(vault_key: &str) -> crate::config::UserCredentialConfig {
    crate::config::UserCredentialConfig {
        id: "owner_key".into(),
        description: Some("Owner key".into()),
        source: crate::config::UserCredentialSourceConfig::Vault {
            key: vault_key.into(),
        },
        allowed_hosts: vec!["api.example.com".into()],
        allowed_uses: vec![crate::config::UserCredentialUse::Http],
        injection: crate::config::UserCredentialInjectionConfig::Header {
            name: "x-api-key".into(),
            value: "${secret}".into(),
        },
        metadata: None,
    }
}

fn requested_credential(id: &str, vault_key: &str) -> crate::config::UserCredentialConfig {
    let mut credential = owner_credential(vault_key);
    credential.id = id.into();
    credential.injection = crate::config::UserCredentialInjectionConfig::Header {
        name: "authorization".into(),
        value: "Bearer ${secret}".into(),
    };
    credential
}

async fn request_fixture(label: &str) -> RequestFixture {
    let environment = crate::env_lock::lock();
    let root = TestRoot::new();
    let home = IsolatedHome::new(root.path());
    let room = TestRoom::new(label);
    let vault_path = root.path().join("vault");
    let mut config = room.runtime.owned.config_projection.snapshot();
    config.user_config.credential_vault.path = vault_path.display().to_string();
    room.runtime.owned.config_projection.update(config);
    crate::secret::create_chariox_encrypted_vault_for_test(
        &vault_path,
        "synthetic-passphrase-only",
    )
    .unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        "synthetic-passphrase-only",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
    let service = crate::secret::RuntimeSecretService::with_vault_config(
        Vec::new(),
        &room
            .runtime
            .owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault,
    )
    .unwrap();
    RequestFixture {
        room,
        registry,
        service,
        _root: root,
        _home: home,
        _environment: environment,
    }
}

fn typed(
    value: &str,
) -> tokio::sync::oneshot::Receiver<super::super::super::PendingInteractionResolution> {
    let (send, receive) = tokio::sync::oneshot::channel();
    send.send(super::super::super::PendingInteractionResolution {
        status: "answered",
        choice_id: Some("secret".into()),
        reply: Some(value.into()),
        withdrawn: false,
        files: Vec::new(),
        site_login: false,
    })
    .unwrap();
    receive
}

#[tokio::test]
async fn an_overwrite_stores_against_the_record_the_lock_holder_left() {
    let fixture = request_fixture("overwrite-race").await;
    let runtime = &fixture.room.runtime;
    runtime
        .upsert_observed_vault_credential(
            &fixture.service,
            &fixture.registry,
            owner_credential("owner-slot"),
            "old-value",
            false,
        )
        .await
        .unwrap();

    // A concurrent credential update holds the Vault lifecycle lock while the owner's answer arrives.
    let guard = runtime.vault_observation_mutation_guard().await;
    let mut store = Box::pin(runtime.store_answer(
        typed("typed-by-the-owner"),
        requested_credential("owner_key", "owner_key"),
        true,
    ));
    tokio::select! {
        _ = &mut store => panic!("the answer was stored while the lifecycle lock was held"),
        _ = tokio::time::sleep(std::time::Duration::from_millis(300)) => {}
    }
    let mut updated = owner_credential("owner-slot");
    updated.injection = crate::config::UserCredentialInjectionConfig::Header {
        name: "x-updated".into(),
        value: "${secret}".into(),
    };
    updated.allowed_uses = vec![crate::config::UserCredentialUse::Http];
    fixture.registry.upsert(updated.clone()).unwrap();
    drop(guard);

    assert_eq!(store.await, crate::local::VaultSecretStatus::Stored);
    assert_eq!(
        fixture.registry.get("owner_key").unwrap().unwrap(),
        updated,
        "the answer wrote a stale record over the concurrent update"
    );
    let value = fixture
        .service
        .vault_secret_for_dictation("owner-slot")
        .unwrap()
        .unwrap();
    assert_eq!(value.as_str(), "typed-by-the-owner");
}

#[tokio::test]
async fn an_answer_for_a_new_handle_never_replaces_another_handles_vault_slot() {
    let fixture = request_fixture("occupied-slot").await;
    let runtime = &fixture.room.runtime;
    runtime
        .upsert_observed_vault_credential(
            &fixture.service,
            &fixture.registry,
            owner_credential("token_slot"),
            "original-value",
            false,
        )
        .await
        .unwrap();

    let status = runtime
        .store_answer(
            typed("typed-by-the-owner"),
            requested_credential("token_slot", "token_slot"),
            false,
        )
        .await;

    assert_ne!(status, crate::local::VaultSecretStatus::Stored);
    let value = fixture
        .service
        .vault_secret_for_dictation("token_slot")
        .unwrap()
        .unwrap();
    assert_eq!(
        value.as_str(),
        "original-value",
        "the other handle's value was replaced"
    );
    assert!(fixture.registry.get("token_slot").unwrap().is_none());
}

#[tokio::test]
async fn an_answer_for_a_new_handle_never_replaces_a_stored_value_that_has_no_record() {
    let fixture = request_fixture("orphan-slot").await;
    let runtime = &fixture.room.runtime;
    fixture
        .service
        .set_vault_secret("token_slot", "original-value")
        .unwrap();

    let status = runtime
        .store_answer(
            typed("typed-by-the-owner"),
            requested_credential("token_slot", "token_slot"),
            false,
        )
        .await;

    assert_ne!(status, crate::local::VaultSecretStatus::Stored);
    let value = fixture
        .service
        .vault_secret_for_dictation("token_slot")
        .unwrap()
        .unwrap();
    assert_eq!(
        value.as_str(),
        "original-value",
        "the stored value was replaced"
    );
    assert!(fixture.registry.get("token_slot").unwrap().is_none());
}

#[tokio::test]
async fn an_overwrite_answer_replaces_a_stored_value_that_has_no_record() {
    let fixture = request_fixture("orphan-overwrite").await;
    let runtime = &fixture.room.runtime;
    fixture
        .service
        .set_vault_secret("token_slot", "original-value")
        .unwrap();

    let status = runtime
        .store_answer(
            typed("typed-by-the-owner"),
            requested_credential("token_slot", "token_slot"),
            true,
        )
        .await;

    assert_eq!(status, crate::local::VaultSecretStatus::Stored);
    let value = fixture
        .service
        .vault_secret_for_dictation("token_slot")
        .unwrap()
        .unwrap();
    assert_eq!(value.as_str(), "typed-by-the-owner");
    assert!(fixture.registry.get("token_slot").unwrap().is_some());
}

fn handoff_on(origin: &str) -> crate::session::RuntimeHandoff {
    crate::session::RuntimeHandoff {
        kind: crate::session::HandoffKind::Secret,
        reason: crate::session::HandoffReason::ModelRefusal,
        agent_id: "agent".into(),
        task_id: "task".into(),
        obligation_id: "obligation".into(),
        explanation: "Enter the password".into(),
        target: crate::session::HandoffTarget {
            tab_id: "tab".into(),
            generation: 1,
            document_id: "doc".into(),
            node_ref: "backend:7".into(),
            origin: origin.into(),
            path: "/login".into(),
            label: "Password".into(),
        },
        change: Vec::new(),
        expires_at_ms: crate::session::unix_epoch_ms() + 900_000,
        save_to_vault_offered: true,
    }
}

#[tokio::test]
async fn the_owners_hand_off_save_replaces_a_stored_value_that_has_no_record() {
    let fixture = request_fixture("handoff-orphan").await;
    let runtime = &fixture.room.runtime;
    fixture
        .service
        .set_vault_secret("site_login", "original-value")
        .unwrap();

    runtime
        .save_handoff_secret(
            &handoff_on("https://example.com"),
            "site_login",
            "typed-by-the-owner",
        )
        .await
        .expect("the owner's own save must replace what is stored");

    let value = fixture
        .service
        .vault_secret_for_dictation("site_login")
        .unwrap()
        .unwrap();
    assert_eq!(value.as_str(), "typed-by-the-owner");
    assert!(fixture.registry.get("site_login").unwrap().is_some());
}

#[tokio::test]
async fn the_owner_saves_again_after_deleting_the_handle_record() {
    let fixture = request_fixture("handoff-deleted").await;
    let runtime = &fixture.room.runtime;
    let handoff = handoff_on("https://example.com");
    runtime
        .save_handoff_secret(&handoff, "site_login", "first-value")
        .await
        .unwrap();
    fixture.registry.remove("site_login").unwrap();

    runtime
        .save_handoff_secret(&handoff, "site_login", "second-value")
        .await
        .expect("the owner's save over the value of a deleted handle must succeed");

    let value = fixture
        .service
        .vault_secret_for_dictation("site_login")
        .unwrap()
        .unwrap();
    assert_eq!(value.as_str(), "second-value");
}

#[tokio::test]
async fn the_owners_hand_off_save_replaces_the_value_of_its_own_handle() {
    let fixture = request_fixture("handoff-own-handle").await;
    let runtime = &fixture.room.runtime;
    let handoff = handoff_on("https://example.com");
    runtime
        .save_handoff_secret(&handoff, "site_login", "first-value")
        .await
        .unwrap();

    runtime
        .save_handoff_secret(&handoff, "site_login", "second-value")
        .await
        .expect("the owner's save over their own saved handle must succeed");

    let value = fixture
        .service
        .vault_secret_for_dictation("site_login")
        .unwrap()
        .unwrap();
    assert_eq!(value.as_str(), "second-value");
}

#[tokio::test]
async fn the_owners_hand_off_save_never_takes_the_slot_of_another_handle() {
    let fixture = request_fixture("handoff-other-handle").await;
    let runtime = &fixture.room.runtime;
    fixture
        .service
        .set_vault_secret("other_slot", "other-value")
        .unwrap();
    fixture
        .registry
        .upsert(owner_credential("other_slot"))
        .unwrap();

    let saved = runtime
        .save_handoff_secret(
            &handoff_on("https://example.com"),
            "other_slot",
            "typed-by-the-owner",
        )
        .await;

    assert!(saved.is_err(), "another handle's slot was taken");
    let value = fixture
        .service
        .vault_secret_for_dictation("other_slot")
        .unwrap()
        .unwrap();
    assert_eq!(value.as_str(), "other-value");
}

#[tokio::test]
async fn the_owners_hand_off_save_never_replaces_an_existing_credential_record() {
    let fixture = request_fixture("handoff-existing-record").await;
    let runtime = &fixture.room.runtime;
    let mut existing = owner_credential("owner-slot");
    existing.id = "site_login".into();
    fixture
        .service
        .upsert_vault_backed_credential_with_secret(
            &fixture.registry,
            existing.clone(),
            "service-token",
            false,
        )
        .unwrap();
    let record_path = fixture.registry.path_for("site_login").unwrap();
    let record_before = std::fs::read(&record_path).unwrap();

    let saved = runtime
        .save_handoff_secret(
            &handoff_on("https://example.com"),
            "site_login",
            "typed-by-the-owner",
        )
        .await;

    assert!(saved.is_err(), "an incompatible record was replaced");
    assert_eq!(std::fs::read(&record_path).unwrap(), record_before);
    assert_eq!(fixture.registry.get("site_login").unwrap(), Some(existing));
    let kept = fixture
        .service
        .vault_secret_for_dictation("owner-slot")
        .unwrap()
        .unwrap();
    assert_eq!(kept.as_str(), "service-token");
    assert!(fixture
        .service
        .vault_secret_for_dictation("site_login")
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn the_owners_hand_off_save_keeps_a_browser_record_of_another_site() {
    let fixture = request_fixture("handoff-other-site").await;
    let runtime = &fixture.room.runtime;
    runtime
        .save_handoff_secret(
            &handoff_on("https://example.com"),
            "site_login",
            "first-value",
        )
        .await
        .unwrap();
    let record_path = fixture.registry.path_for("site_login").unwrap();
    let record_before = std::fs::read(&record_path).unwrap();

    let saved = runtime
        .save_handoff_secret(
            &handoff_on("https://other.example.org"),
            "site_login",
            "second-value",
        )
        .await;

    assert!(saved.is_err(), "the record of another site was replaced");
    assert_eq!(std::fs::read(&record_path).unwrap(), record_before);
    let kept = fixture
        .service
        .vault_secret_for_dictation("site_login")
        .unwrap()
        .unwrap();
    assert_eq!(kept.as_str(), "first-value");
}

#[tokio::test]
async fn row_2989_post_password_protection_failure_rolls_back_prior_secret_site_login_and_new_entry(
) {
    let fixture = request_fixture("r2989-rollback").await;
    let runtime = &fixture.room.runtime;
    let room_id = fixture.room.session_id.clone();

    let make_browser_cred =
        |id: &str, origin: &str, kind: crate::config::VaultValueKind, desc: &str| {
            crate::config::UserCredentialConfig {
                id: id.into(),
                description: Some(desc.into()),
                source: crate::config::UserCredentialSourceConfig::Vault { key: id.into() },
                allowed_hosts: vec!["github.com".into()],
                allowed_uses: vec![crate::config::UserCredentialUse::Browser],
                injection: crate::config::UserCredentialInjectionConfig::Browser,
                metadata: Some(crate::config::UserCredentialMetadataConfig {
                    session_id: Some(room_id.clone()),
                    use_binding: Some(crate::config::VaultUseBinding {
                        target: crate::config::VaultUseTarget::Site {
                            origin: origin.into(),
                        },
                        extra_targets: Vec::new(),
                        value_kind: kind,
                    }),
                    ..Default::default()
                }),
            }
        };

    // (a) Brand-new SiteLogin entry: injected failure after password protection before username
    // registration must delete the newly written Vault slot and remove the registry entry.
    let new_cred = make_browser_cred(
        "new_gh",
        "https://github.com",
        crate::config::VaultValueKind::SiteLogin,
        "GitHub login",
    );
    let new_pair = crate::config::SiteLogin::new("new-user", "new-pass").unwrap();
    super::super::lifecycle::arm_post_password_protection_failure();
    let err = runtime
        .upsert_observed_vault_credential(
            &fixture.service,
            &fixture.registry,
            new_cred,
            new_pair.canonical().as_str(),
            false,
        )
        .await
        .expect_err("injected failure must propagate");
    assert!(err.to_string().contains("injected failure"), "{err}");
    assert!(fixture.registry.get("new_gh").unwrap().is_none());
    assert!(fixture
        .service
        .vault_secret_for_dictation("new_gh")
        .unwrap()
        .is_none());

    // (b) Prior Secret entry upgraded to SiteLogin: injected failure must restore prior Secret
    // bytes and prior Secret metadata/description.
    let prior_secret = make_browser_cred(
        "prior_secret_gh",
        "https://github.com",
        crate::config::VaultValueKind::Secret,
        "Original password-only entry",
    );
    runtime
        .upsert_observed_vault_credential(
            &fixture.service,
            &fixture.registry,
            prior_secret.clone(),
            "old-secret-pw",
            false,
        )
        .await
        .unwrap();
    let upgraded_cred = make_browser_cred(
        "prior_secret_gh",
        "https://github.com",
        crate::config::VaultValueKind::SiteLogin,
        "Upgraded login",
    );
    let upgraded_pair = crate::config::SiteLogin::new("up-user", "up-pass").unwrap();
    super::super::lifecycle::arm_post_password_protection_failure();
    assert!(runtime
        .upsert_observed_vault_credential(
            &fixture.service,
            &fixture.registry,
            upgraded_cred,
            upgraded_pair.canonical().as_str(),
            true,
        )
        .await
        .is_err());
    let restored_secret_meta = fixture.registry.get("prior_secret_gh").unwrap().unwrap();
    assert!(!crate::config::vault_kind::VaultKind::is_site_login(
        &restored_secret_meta
    ));
    assert_eq!(
        restored_secret_meta.description.as_deref(),
        Some("Original password-only entry")
    );
    assert_eq!(
        fixture
            .service
            .vault_secret_for_dictation("prior_secret_gh")
            .unwrap()
            .unwrap()
            .as_str(),
        "old-secret-pw"
    );

    // (c) Prior SiteLogin entry overwritten with new SiteLogin: injected failure must restore
    // prior username + password bytes and prior metadata.
    let prior_login_cred = make_browser_cred(
        "prior_login_gh",
        "https://github.com",
        crate::config::VaultValueKind::SiteLogin,
        "Original SiteLogin",
    );
    let prior_pair = crate::config::SiteLogin::new("orig-user", "orig-pass").unwrap();
    runtime
        .upsert_observed_vault_credential(
            &fixture.service,
            &fixture.registry,
            prior_login_cred,
            prior_pair.canonical().as_str(),
            false,
        )
        .await
        .unwrap();
    let replacement_cred = make_browser_cred(
        "prior_login_gh",
        "https://github.com",
        crate::config::VaultValueKind::SiteLogin,
        "Replaced SiteLogin",
    );
    let replacement_pair = crate::config::SiteLogin::new("new-u", "new-p").unwrap();
    super::super::lifecycle::arm_post_password_protection_failure();
    assert!(runtime
        .upsert_observed_vault_credential(
            &fixture.service,
            &fixture.registry,
            replacement_cred,
            replacement_pair.canonical().as_str(),
            true,
        )
        .await
        .is_err());
    let restored_login_meta = fixture.registry.get("prior_login_gh").unwrap().unwrap();
    assert!(crate::config::vault_kind::VaultKind::is_site_login(
        &restored_login_meta
    ));
    assert_eq!(
        restored_login_meta.description.as_deref(),
        Some("Original SiteLogin")
    );
    let restored_raw = fixture
        .service
        .vault_secret_for_dictation("prior_login_gh")
        .unwrap()
        .unwrap();
    let restored_pair = crate::config::SiteLogin::parse(restored_raw.as_str()).unwrap();
    assert_eq!(restored_pair.username(), "orig-user");
    assert_eq!(restored_pair.password(), "orig-pass");

    // (d) Username fill command must NOT add the username to observation scrubbing, while password
    // fill commands MUST mask the filled password.
    let user_cmd =
        crate::transport::room_browser_controller::RoomBrowserControllerCommand::Action {
            agent_id: None,
            execution_id: "u-no-mask".into(),
            target_id: "t-1".into(),
            document_id: "doc-1".into(),
            node_ref: "backend:7".into(),
            action: crate::runtime::browser_controller_action::BrowserLocatorAction::Fill {
                text: "visible-login-handle".into(),
                append: false,
                submit: false,
                expected_document_url: Some("https://github.com/login".into()),
                username_target: true,
            },
            timeout_ms: 1000,
        };
    runtime
        .owned
        .room_secret_observations
        .register_command(&room_id, &user_cmd)
        .unwrap();
    assert_eq!(
        runtime
            .owned
            .room_secret_observations
            .scrub_text_or_withhold(&room_id, "signed in as visible-login-handle ok"),
        "signed in as visible-login-handle ok"
    );
    let pass_cmd =
        crate::transport::room_browser_controller::RoomBrowserControllerCommand::Action {
            agent_id: None,
            execution_id: "p-mask".into(),
            target_id: "t-1".into(),
            document_id: "doc-1".into(),
            node_ref: "backend:8".into(),
            action: crate::runtime::browser_controller_action::BrowserLocatorAction::Fill {
                text: "secret-pass-value".into(),
                append: false,
                submit: false,
                expected_document_url: Some("https://github.com/login".into()),
                username_target: false,
            },
            timeout_ms: 1000,
        };
    runtime
        .owned
        .room_secret_observations
        .register_command(&room_id, &pass_cmd)
        .unwrap();
    assert_eq!(
        runtime
            .owned
            .room_secret_observations
            .scrub_text_or_withhold(&room_id, "leaked secret-pass-value ok"),
        "leaked [redacted] ok"
    );
}

#[tokio::test]
async fn row_2989_owner_handoff_save_preserves_site_login_username_on_same_origin_and_refuses_other_origin(
) {
    let fixture = request_fixture("r2989-handoff-sitelogin").await;
    let runtime = &fixture.room.runtime;
    let existing = crate::config::UserCredentialConfig {
        id: "gh_handoff".into(),
        description: Some("GitHub".into()),
        source: crate::config::UserCredentialSourceConfig::Vault {
            key: "gh_handoff".into(),
        },
        allowed_hosts: vec!["example.com".into()],
        allowed_uses: vec![crate::config::UserCredentialUse::Browser],
        injection: crate::config::UserCredentialInjectionConfig::Browser,
        metadata: Some(crate::config::UserCredentialMetadataConfig {
            use_binding: Some(crate::config::VaultUseBinding {
                target: crate::config::VaultUseTarget::Site {
                    origin: "https://example.com".into(),
                },
                extra_targets: Vec::new(),
                value_kind: crate::config::VaultValueKind::SiteLogin,
            }),
            ..Default::default()
        }),
    };
    let pair = crate::config::SiteLogin::new("kept-user", "old-pw").unwrap();
    runtime
        .upsert_observed_vault_credential(
            &fixture.service,
            &fixture.registry,
            existing,
            pair.canonical().as_str(),
            false,
        )
        .await
        .unwrap();

    // Different port on same host -> must be refused without touching the SiteLogin.
    assert!(runtime
        .save_handoff_secret(
            &handoff_on("https://example.com:8443"),
            "gh_handoff",
            "wrong-port-pw",
        )
        .await
        .is_err());

    // Exact same origin -> updates password while preserving encrypted username and SiteLogin kind.
    runtime
        .save_handoff_secret(
            &handoff_on("https://example.com"),
            "gh_handoff",
            "new-handoff-pw",
        )
        .await
        .unwrap();
    let updated_meta = fixture.registry.get("gh_handoff").unwrap().unwrap();
    assert!(crate::config::vault_kind::VaultKind::is_site_login(
        &updated_meta
    ));
    let updated_raw = fixture
        .service
        .vault_secret_for_dictation("gh_handoff")
        .unwrap()
        .unwrap();
    let updated_pair = crate::config::SiteLogin::parse(updated_raw.as_str()).unwrap();
    assert_eq!(updated_pair.username(), "kept-user");
    assert_eq!(updated_pair.password(), "new-handoff-pw");
}

#[tokio::test]
async fn row_2989_username_stays_visible_in_room_history_and_observations_while_password_stays_protected(
) {
    const USER: &str = "alice@example.com";
    const PASS: &str = "S3cr3t-Pass-2989!";
    const SAME: &str = "same-user-and-pass-2989";

    let fixture = request_fixture("r2989-username-visible").await;
    let runtime = &fixture.room.runtime;
    let room_id = fixture.room.session_id.clone();
    let owner = runtime
        .owned
        .session_store
        .get_session(&room_id)
        .unwrap()
        .owner_user_id()
        .to_owned();
    let history = &runtime.owned.operational_history_store;

    let msg_with_user = history
        .append_operational_event(
            crate::history::HistoryEventKind::UserPrompt,
            None,
            Some(format!("please check mail for {USER} on github")),
            Default::default(),
            crate::history::HistoryEventTurnContext {
                session_id: Some(room_id.clone()),
                agent_id: Some(fixture.room.agent_id.clone()),
                public_history_owner_user_id: Some(owner.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    let msg_with_pass = history
        .append_operational_event(
            crate::history::HistoryEventKind::UserPrompt,
            None,
            Some(format!("prior echo {PASS}")),
            Default::default(),
            crate::history::HistoryEventTurnContext {
                session_id: Some(room_id.clone()),
                agent_id: Some(fixture.room.agent_id.clone()),
                public_history_owner_user_id: Some(owner.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    let msg_with_same = history
        .append_operational_event(
            crate::history::HistoryEventKind::UserPrompt,
            None,
            Some(format!("prior echo {SAME}")),
            Default::default(),
            crate::history::HistoryEventTurnContext {
                session_id: Some(room_id.clone()),
                agent_id: Some(fixture.room.agent_id.clone()),
                public_history_owner_user_id: Some(owner.clone()),
                ..Default::default()
            },
        )
        .unwrap();

    // Save SiteLogin via the card/Room path.
    let login_cred = crate::config::UserCredentialConfig {
        id: "gh_visible_user".into(),
        description: Some("GitHub".into()),
        source: crate::config::UserCredentialSourceConfig::Vault {
            key: "gh_visible_user".into(),
        },
        allowed_hosts: vec!["github.com".into()],
        allowed_uses: vec![crate::config::UserCredentialUse::Browser],
        injection: crate::config::UserCredentialInjectionConfig::Browser,
        metadata: Some(crate::config::UserCredentialMetadataConfig {
            session_id: Some(room_id.clone()),
            use_binding: Some(crate::config::VaultUseBinding {
                target: crate::config::VaultUseTarget::Site {
                    origin: "https://github.com".into(),
                },
                extra_targets: Vec::new(),
                value_kind: crate::config::VaultValueKind::SiteLogin,
            }),
            ..Default::default()
        }),
    };
    let pair = crate::config::SiteLogin::new(USER, PASS).unwrap();
    runtime
        .upsert_observed_vault_credential(
            &fixture.service,
            &fixture.registry,
            login_cred,
            pair.canonical().as_str(),
            false,
        )
        .await
        .unwrap();

    // (a) Prior Room message naming the username stays searchable; message naming password is retired.
    {
        let _guard = history.lock_public_history().unwrap();
        let user_hits = history
            .search_public_history_locked(&owner, &room_id, None, USER, 50, None)
            .unwrap()
            .hits;
        assert!(
            !user_hits.is_empty(),
            "prior Room message naming the username must stay searchable by agents"
        );
        assert!(history
            .read_public_history_locked(&owner, &room_id, &msg_with_user.event_id)
            .unwrap()
            .is_some());
        assert!(history
            .search_public_history_locked(&owner, &room_id, None, PASS, 50, None)
            .unwrap()
            .hits
            .is_empty());
        assert!(history
            .read_public_history_locked(&owner, &room_id, &msg_with_pass.event_id)
            .unwrap()
            .is_none());
    }

    // (b) & (c) After card save, page/observation text keeps username readable while password is masked.
    assert_eq!(
        runtime
            .owned
            .room_secret_observations
            .scrub_text_or_withhold(&room_id, &format!("Signed in as {USER} with {PASS}")),
        format!("Signed in as {USER} with [redacted]")
    );

    // Save a second login where username == password: password's protection counts.
    let same_cred = crate::config::UserCredentialConfig {
        id: "gh_same_user_pass".into(),
        description: Some("GitHub same".into()),
        source: crate::config::UserCredentialSourceConfig::Vault {
            key: "gh_same_user_pass".into(),
        },
        allowed_hosts: vec!["github.com".into()],
        allowed_uses: vec![crate::config::UserCredentialUse::Browser],
        injection: crate::config::UserCredentialInjectionConfig::Browser,
        metadata: Some(crate::config::UserCredentialMetadataConfig {
            session_id: Some(room_id.clone()),
            use_binding: Some(crate::config::VaultUseBinding {
                target: crate::config::VaultUseTarget::Site {
                    origin: "https://github.com".into(),
                },
                extra_targets: Vec::new(),
                value_kind: crate::config::VaultValueKind::SiteLogin,
            }),
            ..Default::default()
        }),
    };
    let same_pair = crate::config::SiteLogin::new(SAME, SAME).unwrap();
    runtime
        .upsert_observed_vault_credential(
            &fixture.service,
            &fixture.registry,
            same_cred,
            same_pair.canonical().as_str(),
            false,
        )
        .await
        .unwrap();
    {
        let _guard = history.lock_public_history().unwrap();
        assert!(history
            .search_public_history_locked(&owner, &room_id, None, SAME, 50, None)
            .unwrap()
            .hits
            .is_empty());
        assert!(history
            .read_public_history_locked(&owner, &room_id, &msg_with_same.event_id)
            .unwrap()
            .is_none());
    }
    assert_eq!(
        runtime
            .owned
            .room_secret_observations
            .scrub_text_or_withhold(&room_id, &format!("echo {SAME}")),
        "echo [redacted]"
    );

    // (b) & (c) Browser "Save to Vault" path: username remains readable in kernel browser observations
    // while password is masked; Vault metadata, handle list, label, and error texts never contain username.
    let browser_user = "bob@example.com";
    let browser_pass = "Browser-Pass-2989!";
    let req = crate::runtime::state::kernel_browser_password_save::PasswordSaveDialogRequest {
        tab_id: "tab-1".into(),
        generation: 1,
        document_id: "doc-1".into(),
        dialog_id: "dlg-2989-vis".into(),
        action: crate::local::KernelBrowserDialogAction::Accept,
        prompt_text: None,
    };
    let peek = serde_json::json!({
        "found": true,
        "origin": "https://github.com/login",
        "username": browser_user,
        "password": browser_pass,
        "default_prompt": "github.com",
    });
    let (saved_id, saved_label, saved_origin) = runtime
        .save_peeked_browser_password_to_vault("local", &req, &peek)
        .await
        .unwrap();
    assert_eq!(saved_origin, "https://github.com");
    assert!(!saved_label.contains(browser_user));
    let scope = crate::runtime::kernel_browser_host::KernelBrowserHost::profile_key("local");
    assert_eq!(
        runtime
            .owned
            .kernel_browser_secret_observations
            .scrub_text_or_withhold(
                &scope,
                &format!("Account {browser_user} secret {browser_pass}")
            ),
        format!("Account {browser_user} secret [redacted]")
    );

    // (d) Vault handle list, YAML metadata, and refusal errors never echo either username.
    let reloaded = runtime.home_runtime_secret_service().unwrap();
    let handles_json = serde_json::to_string(&reloaded.list_handles()).unwrap();
    assert!(!handles_json.contains(USER), "{handles_json}");
    assert!(!handles_json.contains(browser_user), "{handles_json}");
    assert!(!handles_json.contains(PASS), "{handles_json}");
    assert!(!handles_json.contains(browser_pass), "{handles_json}");
    let wrong_origin_err = reloaded
        .browser_username_input_for_target_url(&saved_id, "https://evil.example/login")
        .unwrap_err()
        .to_string();
    assert!(
        !wrong_origin_err.contains(browser_user),
        "{wrong_origin_err}"
    );
    assert!(
        !wrong_origin_err.contains(browser_pass),
        "{wrong_origin_err}"
    );
    let yaml_path = fixture.registry.path_for(&saved_id).unwrap();
    let yaml = std::fs::read_to_string(yaml_path).unwrap();
    assert!(!yaml.contains(browser_user), "{yaml}");
    assert!(!yaml.contains(browser_pass), "{yaml}");
}

#[tokio::test]
async fn row_2989_fresh_scope_equal_pair_username_fill_protects_before_insert_while_distinct_stays_readable(
) {
    const EQUAL_VAL: &str = "same-fresh-scope-2989";
    const DISTINCT_USER: &str = "carol@example.com";
    const DISTINCT_PASS: &str = "Carol-Secret-2989!";

    let fixture = request_fixture("r2989-fresh-scope-equal").await;
    let runtime = &fixture.room.runtime;

    // Seed both SiteLogin entries directly into Vault/registry (never saved in `fresh_room` or
    // `fresh_browser_scope`).
    let equal_pair = crate::config::SiteLogin::new(EQUAL_VAL, EQUAL_VAL).unwrap();
    let distinct_pair = crate::config::SiteLogin::new(DISTINCT_USER, DISTINCT_PASS).unwrap();
    for (id, pair) in [
        ("fresh_equal", &equal_pair),
        ("fresh_distinct", &distinct_pair),
    ] {
        fixture
            .service
            .set_vault_secret(id, pair.canonical().as_str())
            .unwrap();
        fixture
            .registry
            .upsert(crate::config::UserCredentialConfig {
                id: id.into(),
                description: None,
                source: crate::config::UserCredentialSourceConfig::Vault { key: id.into() },
                allowed_hosts: vec!["github.com".into()],
                allowed_uses: vec![crate::config::UserCredentialUse::Browser],
                injection: crate::config::UserCredentialInjectionConfig::Browser,
                metadata: Some(crate::config::UserCredentialMetadataConfig {
                    use_binding: Some(crate::config::VaultUseBinding {
                        target: crate::config::VaultUseTarget::Site {
                            origin: "https://github.com".into(),
                        },
                        extra_targets: Vec::new(),
                        value_kind: crate::config::VaultValueKind::SiteLogin,
                    }),
                    ..Default::default()
                }),
            })
            .unwrap();
    }
    let service = runtime.home_runtime_secret_service().unwrap();

    // Fresh Room B and fresh kernel browser scope neither saved nor saw either entry yet.
    let fresh_room = "room-fresh-b-2989";
    let fresh_browser =
        crate::runtime::kernel_browser_host::KernelBrowserHost::profile_key("other");

    // 1. Distinct username-first fill keeps username readable in both fresh scopes.
    let got_distinct_room = runtime
        .owned
        .room_secret_observations
        .resolve_and_protect_browser_username_fill(
            fresh_room,
            &service,
            "fresh_distinct",
            "https://github.com/login",
            "target-b",
            "doc-b",
            "backend:11",
        )
        .unwrap();
    assert_eq!(got_distinct_room.as_str(), DISTINCT_USER);
    assert_eq!(
        runtime
            .owned
            .room_secret_observations
            .scrub_text_or_withhold(fresh_room, &format!("signed in as {DISTINCT_USER}")),
        format!("signed in as {DISTINCT_USER}")
    );

    let got_distinct_browser = runtime
        .owned
        .kernel_browser_secret_observations
        .resolve_and_protect_browser_username_fill(
            &fresh_browser,
            &service,
            "fresh_distinct",
            "https://github.com/login",
            "target-kb",
            "doc-kb",
            "backend:12",
        )
        .unwrap();
    assert_eq!(got_distinct_browser.as_str(), DISTINCT_USER);
    assert_eq!(
        runtime
            .owned
            .kernel_browser_secret_observations
            .scrub_text_or_withhold(&fresh_browser, &format!("signed in as {DISTINCT_USER}")),
        format!("signed in as {DISTINCT_USER}")
    );

    // 2. Equal username==password username-first fill protects value and target BEFORE insertion
    // in both fresh Room B and fresh kernel browser scope.
    let got_equal_room = runtime
        .owned
        .room_secret_observations
        .resolve_and_protect_browser_username_fill(
            fresh_room,
            &service,
            "fresh_equal",
            "https://github.com/login",
            "target-b",
            "doc-b",
            "backend:21",
        )
        .unwrap();
    assert_eq!(got_equal_room.as_str(), EQUAL_VAL);
    assert!(runtime
        .owned
        .room_secret_observations
        .uses_vault_key(fresh_room, "fresh_equal")
        .unwrap());
    assert_eq!(
        runtime
            .owned
            .room_secret_observations
            .scrub_text_or_withhold(fresh_room, &format!("echo {EQUAL_VAL}")),
        "echo [redacted]"
    );

    let got_equal_browser = runtime
        .owned
        .kernel_browser_secret_observations
        .resolve_and_protect_browser_username_fill(
            &fresh_browser,
            &service,
            "fresh_equal",
            "https://github.com/login",
            "target-kb",
            "doc-kb",
            "backend:22",
        )
        .unwrap();
    assert_eq!(got_equal_browser.as_str(), EQUAL_VAL);
    assert!(runtime
        .owned
        .kernel_browser_secret_observations
        .uses_vault_key(&fresh_browser, "fresh_equal")
        .unwrap());
    assert_eq!(
        runtime
            .owned
            .kernel_browser_secret_observations
            .scrub_text_or_withhold(&fresh_browser, &format!("echo {EQUAL_VAL}")),
        "echo [redacted]"
    );
}

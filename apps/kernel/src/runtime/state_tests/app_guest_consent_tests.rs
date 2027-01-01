// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! What an App does on the owner's computer (open a link, write to the clipboard, save into
//! Downloads) happens at once on the owner's words and never on a guest's.
use super::*;
use crate::runtime::{
    app_backend_broker,
    app_event_routing_broker::{RoutingHost, RoutingHostSlot},
    app_http::{FixtureVault, HttpContext, HttpLimits},
};
use chariox_app_runtime::{
    wire::RemoteError,
    worker_peer::{BrokerCancellation, BrokerRequest},
    worker_process::test_fixture::Fixture as NativeFixture,
};
use serde_json::{json, Value};

const REFUSAL: &str =
    "A guest asked for this. It is done as soon as the owner asks for it in this Room.";

/// An App that may write to the clipboard and save files, signed by the fixture publisher.
fn package() -> (Vec<u8>, chariox_app_package::TrustedPublisher) {
    let (_, publisher) = crate::durable_state::app_state::fixture_host_package();
    let manifest: chariox_app_package::Manifest = serde_json::from_value(json!({
        "schema": "chariox.app.v1", "appId": "com.example.state", "version": "1.0.0",
        "publisher": {"id": "com.example", "keyId": "state-key", "name": "Developer"},
        "sdkVersion": chariox_app_package::SUPPORTED_SDK_VERSION, "appContractVersion": 1,
        "minKernelProtocol": crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
        "resourcePolicy": "chariox.app.resources.v1",
        "runtime": {"engine": "node", "entry": "runtime/main.js"},
        "ui": {"entry": "ui/index.html"}, "events": "schemas/events.json",
        "capabilities": {"clipboard": ["write"], "externalFiles": ["user_selected"]}
    }))
    .unwrap();
    let files = [
        ("runtime/main.js", "export default function register() {}"),
        ("ui/index.html", "<!doctype html><title>Guest</title>"),
        (
            "schemas/events.json",
            r#"{"events":[{"name":"changed","direction":"outgoing","schemaVersion":1,
                "payloadSchema":{"type":"object","additionalProperties":false,"properties":{}}}]}"#,
        ),
    ]
    .into_iter()
    .map(|(name, text)| (name.to_owned(), text.as_bytes().to_vec()))
    .collect();
    let bytes = chariox_app_package::pack(
        &manifest,
        &files,
        &ed25519_dalek::SigningKey::from_bytes(&[71; 32]),
        &chariox_app_package::Limits::default(),
    )
    .unwrap();
    (bytes, publisher)
}

/// Programs that note what reached the computer, in place of its browser and clipboard.
fn host_helpers(dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let (clip, open) = if cfg!(target_os = "macos") {
        ("pbcopy", "open")
    } else {
        ("wl-copy", "xdg-open")
    };
    for (name, body) in [
        (clip, r#"/bin/cat > "$PATH/copied""#),
        (open, r#"printf '%s' "$1" > "$PATH/opened""#),
    ] {
        let file = dir.join(name);
        std::fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::env::set_var("WAYLAND_DISPLAY", "test");
    std::env::set_var("PATH", dir);
    std::env::set_var("CHARIOX_DOWNLOADS_DIR", dir.join("downloads"));
}

/// Alice owns the kernel, her agent works on what she wrote.
fn owned_by_alice(state: &KernelRuntimeState) {
    let mut config = state.owned.config_projection.snapshot();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        relay_url: "wss://cloud-relay".into(),
        user_id: "alice".into(),
        realm_id: "test".into(),
        ..Default::default()
    });
    state.owned.config_projection.update(config);
}

fn a_guest_writes(state: &KernelRuntimeState, agent: &crate::agent::AgentInstance) {
    state
        .note_someone_writes(
            agent.session_id(),
            agent.id(),
            Ok((crate::session::PromptWriter::Guest, None)),
        )
        .expect("the agent has a turn to write into");
}

fn refused(result: Result<Value, RemoteError>, message: &str, retryable: bool) {
    let error = result.unwrap_err();
    assert_eq!(
        (error.code.as_str(), error.message.as_str(), error.retryable),
        ("APPROVAL_REQUIRED", message, Some(retryable))
    );
}

/// Through the dispatcher that answers the running App.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_app_acts_on_the_computer_for_the_owners_words_and_never_for_a_guests() {
    crate::test_support::isolated_env_test!();
    let scratch = crate::test_support::TestTempDir::new("app-guest-consent");
    // The fixture App is compiled before PATH holds the stand-ins only.
    let native = tokio::task::spawn_blocking(NativeFixture::compile)
        .await
        .unwrap()
        .unwrap();
    let ViewFixture {
        state,
        agent,
        _cleanup,
        ..
    } = prepare_with_turn(Mode::ToolEcho, true);
    owned_by_alice(&state);
    let store = crate::durable_state::DurableKernelStateStore::open_owned(
        std::fs::canonicalize(scratch.path())
            .unwrap()
            .join("kernel.sqlite"),
    )
    .unwrap();
    let (bytes, publisher) = package();
    let catalog = crate::durable_state::app_state::fixture_event_catalog_from_package(
        &store,
        (bytes.clone(), publisher.clone()),
    );
    let package = verify(
        &bytes,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
    )
    .unwrap();
    let (process, _observed) = native.spawn_blocking(Mode::Ready, &package).unwrap();
    let host = Arc::new(RoutingHost {
        state: state.clone(),
        management: Default::default(),
    });
    let slot = RoutingHostSlot::default();
    slot.attach(&host);
    let broker = app_backend_broker::broker(
        store.clone(),
        "alice".into(),
        catalog,
        Arc::new(tokio::sync::Semaphore::new(8)),
        &process,
        &package,
        HttpContext {
            limits: Arc::new(HttpLimits::default()),
            runtime: tokio::runtime::Handle::current(),
            vault: Arc::new(FixtureVault(None)),
        },
        Default::default(),
        slot,
        crate::runtime::app_folder_grants::AppFolderGrantsControl::new(
            store.path().with_extension("app-folder-grants.sqlite"),
        ),
    )
    .unwrap();
    host_helpers(scratch.path());
    let call = |caller: &str, method: &str, params: Value| {
        let (signal, cancellation) = BrokerCancellation::fixture();
        let answer = broker.handle(BrokerRequest {
            id: "guest-consent".into(),
            method: method.into(),
            params,
            deadline: tokio::time::Instant::now() + Duration::from_secs(10),
            cancellation,
            callers: vec![json!({"kind": "agent", "id": caller, "operation_id": "op-1"})],
            open_calls: vec![],
        });
        async move {
            let _signal = signal;
            answer.await
        }
    };
    let actions = || {
        [
            ("host.open_link", json!({"url": "https://example.org"})),
            ("host.clipboard_write", json!({"text": "Hello"})),
            ("files.export", json!({"path": "report"})),
        ]
    };
    let effects = ["opened", "copied", "downloads/report"].map(|name| scratch.path().join(name));
    call(
        agent.id(),
        "files.atomic_replace",
        json!({"path": "report", "contentsBase64": "IyBQbGFu"}),
    )
    .await
    .unwrap();

    // The owner's agent here and an Assistant on another machine carry the owner's consent.
    for caller in [agent.id(), "assistant@laptop"] {
        for (method, params) in actions() {
            call(caller, method, params).await.unwrap();
        }
        for effect in &effects {
            assert!(effect.exists(), "{caller}: {}", effect.display());
            std::fs::remove_file(effect).unwrap();
        }
    }

    a_guest_writes(&state, &agent);
    for (method, params) in actions() {
        refused(call(agent.id(), method, params).await, REFUSAL, false);
    }
    for effect in &effects {
        assert!(!effect.exists(), "{}", effect.display());
    }
    // The App itself goes on working for the guest.
    call(
        agent.id(),
        "files.atomic_replace",
        json!({"path": "report", "contentsBase64": "IyBQbGFu"}),
    )
    .await
    .unwrap();
}

/// Through an App page the agent works in, whose actions do not pass the running App.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_app_page_opens_a_link_for_the_owners_words_and_never_for_a_guests() {
    crate::test_support::isolated_env_test!();
    let scratch = crate::test_support::TestTempDir::new("app-page-guest-consent");
    let ViewFixture {
        state,
        agent,
        binding,
        view,
        _cleanup,
        ..
    } = prepare_with_turn(Mode::ToolEcho, true);
    owned_by_alice(&state);
    state
        .app_control()
        .lifecycle()
        .start_active_blocking("alice", "installed", tokio::runtime::Handle::current())
        .unwrap();
    wait_worker(&state).await;
    host_helpers(scratch.path());
    let open = || async {
        let mut tracked = state.app_control().views().track_call(&view, &view, None);
        state
            .invoke_app_view_tool(
                ViewCaller::Agent(&agent),
                &binding,
                "host.open_link",
                json!({"url": "https://example.org"}),
                &mut tracked,
            )
            .await
    };
    let opened = scratch.path().join("opened");
    let owners = open().await;
    let owners_opened = std::fs::remove_file(&opened);
    a_guest_writes(&state, &agent);
    let guests = open().await;
    cleanup_worker(&state).await;
    owners.unwrap();
    owners_opened.unwrap();
    let refusal = guests.unwrap_err();
    assert_eq!(
        (refusal.code.as_str(), refusal.message.as_str()),
        ("APPROVAL_REQUIRED", REFUSAL)
    );
    assert!(!opened.exists());
}

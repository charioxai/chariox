// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2207: an owner's agent discovers `chariox.cloud_account` on demand and can
//! check status, connect (returning the approval code/URL for the person), cancel
//! sign-in, and sign out without a confirmation card.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use serde_json::json;
use tokio::sync::Notify;

use super::tests::fixture;
use crate::config::CloudKernelRemoval;
use crate::runtime::state::KernelRuntimeOwnedStateUpperTestExt as _;
use crate::transport::runtime_tools::cloud_account::NAME;

const TOKEN: &str = "sudo-fixture-bearer";
const TEST_RELAY_URL: &str = "ws://127.0.0.1:9/relay";

fn synthetic_relay_token() -> String {
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
        json!({
            "realm_id": "realm-2207",
            "aud": TEST_RELAY_URL,
            "exp": 4_070_908_800u64,
        })
        .to_string(),
    );
    format!("eyJhbGciOiJFZERTQSJ9.{payload}.sig")
}

#[derive(Default)]
struct EndpointGate {
    held: Mutex<bool>,
    entered: Notify,
    release: Notify,
}

impl EndpointGate {
    fn hold(&self) {
        *self.held.lock().unwrap() = true;
    }

    fn release_all(&self) {
        *self.held.lock().unwrap() = false;
        self.release.notify_waiters();
    }

    async fn wait_entered(&self) {
        self.entered.notified().await;
    }

    async fn pause_if_held(&self) {
        let mut notified_entry = false;
        loop {
            let released = self.release.notified();
            tokio::pin!(released);
            released.as_mut().enable();
            if !*self.held.lock().unwrap() {
                return;
            }
            if !notified_entry {
                notified_entry = true;
                self.entered.notify_one();
            }
            released.await;
        }
    }
}

fn update_config(
    projection: &crate::runtime::projection::DaemonConfigProjectionStore,
    mutate: impl FnOnce(&mut crate::config::DaemonConfig),
) {
    let mut config = projection.snapshot();
    mutate(&mut config);
    projection.update(config);
}

#[derive(Default)]
struct StandInCloudState {
    next_seq: u32,
    attempts: Vec<Attempt>,
    unlink_calls: usize,
}

struct Attempt {
    device_code: String,
    user_code: String,
    kernel_id: String,
    machine_id: String,
    thumbprint: String,
    status: String,
    polls: usize,
}

struct StandInCloud {
    origin: String,
    state: Arc<Mutex<StandInCloudState>>,
    approved_poll_gate: Arc<EndpointGate>,
    relay_token_gate: Arc<EndpointGate>,
    abort: tokio::task::AbortHandle,
}

impl Drop for StandInCloud {
    fn drop(&mut self) {
        self.approved_poll_gate.release_all();
        self.relay_token_gate.release_all();
        self.abort.abort();
    }
}

impl StandInCloud {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");
        let state = Arc::new(Mutex::new(StandInCloudState::default()));
        let approved_poll_gate = Arc::new(EndpointGate::default());
        let relay_token_gate = Arc::new(EndpointGate::default());
        let serve_state = Arc::clone(&state);
        let serve_approved_gate = Arc::clone(&approved_poll_gate);
        let serve_token_gate = Arc::clone(&relay_token_gate);
        let serve_origin = origin.clone();
        let task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let state = Arc::clone(&serve_state);
                let approved_gate = Arc::clone(&serve_approved_gate);
                let token_gate = Arc::clone(&serve_token_gate);
                let origin = serve_origin.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16384];
                    let Ok(n) = stream.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let path = first_line.split_whitespace().nth(1).unwrap_or("/");
                    let body_str = req.split("\r\n\r\n").nth(1).unwrap_or("");
                    let body: serde_json::Value =
                        serde_json::from_str(body_str).unwrap_or(json!({}));
                    let (status, reply) = match path {
                        "/auth/device/start" => {
                            let mut st = state.lock().unwrap();
                            st.next_seq += 1;
                            let seq = st.next_seq;
                            let device_code = format!("dev-2207-{seq}");
                            let user_code = format!("R2207-{seq:04}");
                            let verification_url =
                                format!("{origin}/activate?user_code={user_code}");
                            st.attempts.push(Attempt {
                                device_code: device_code.clone(),
                                user_code: user_code.clone(),
                                kernel_id: body["kernelId"].as_str().unwrap_or("").into(),
                                machine_id: body["machineId"].as_str().unwrap_or("").into(),
                                thumbprint: body["publicKeyThumbprint"]
                                    .as_str()
                                    .unwrap_or("")
                                    .into(),
                                status: "authorization_pending".into(),
                                polls: 0,
                            });
                            (
                                200,
                                json!({
                                    "deviceCode": device_code,
                                    "userCode": user_code,
                                    "verificationUrl": verification_url,
                                    "expiresAt": "2099-01-01T00:00:00Z",
                                    "intervalSeconds": 1,
                                }),
                            )
                        }
                        "/auth/device/poll" => {
                            let (is_approved, reply) = {
                                let mut st = state.lock().unwrap();
                                let code = body["deviceCode"].as_str().unwrap_or("");
                                if let Some(entry) =
                                    st.attempts.iter_mut().find(|a| a.device_code == code)
                                {
                                    entry.polls += 1;
                                    if entry.status == "approved" {
                                        (
                                            true,
                                            json!({
                                                "status": "approved",
                                                "kernelCredential": format!("kcred-{}", entry.device_code),
                                                "profile": {
                                                    "email": "person@example.test",
                                                    "accountId": "acct-2207",
                                                    "userId": "user-2207",
                                                    "accountSlug": "person",
                                                    "realmId": "realm-2207",
                                                    "relayUrl": TEST_RELAY_URL,
                                                    "issuerId": "issuer-2207",
                                                    "kernelId": entry.kernel_id,
                                                    "machineId": entry.machine_id,
                                                    "publicKeyThumbprint": entry.thumbprint,
                                                }
                                            }),
                                        )
                                    } else {
                                        (
                                            false,
                                            json!({
                                                "status": entry.status,
                                                "intervalSeconds": 1,
                                                "expiresAt": "2099-01-01T00:00:00Z",
                                            }),
                                        )
                                    }
                                } else {
                                    (false, json!({"status": "expired_token"}))
                                }
                            };
                            if is_approved {
                                approved_gate.pause_if_held().await;
                            }
                            (200, reply)
                        }
                        "/relay/token" => {
                            token_gate.pause_if_held().await;
                            (
                                200,
                                json!({
                                    "token": synthetic_relay_token(),
                                    "expiresAt": "2099-01-01T00:00:00Z",
                                }),
                            )
                        }
                        "/kernels/unlink" | "/auth/logout" => {
                            let mut st = state.lock().unwrap();
                            st.unlink_calls += 1;
                            (200, json!({"ok": true}))
                        }
                        _ => (404, json!({"error": "not_found"})),
                    };
                    let body_bytes = reply.to_string();
                    let resp = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_bytes}",
                        body_bytes.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        Self {
            origin,
            state,
            approved_poll_gate,
            relay_token_gate,
            abort: task.abort_handle(),
        }
    }

    fn set_status(&self, user_code: &str, status: &str) {
        let mut st = self.state.lock().unwrap();
        let entry = st
            .attempts
            .iter_mut()
            .find(|a| a.user_code == user_code)
            .expect("device attempt must exist");
        entry.status = status.into();
    }

    fn unlink_calls(&self) -> usize {
        self.state.lock().unwrap().unlink_calls
    }
}

#[tokio::test]
async fn row_2207_cloud_account_tool_is_on_demand_and_discoverable_by_search() {
    let f = fixture();
    assert!(
        !include_str!("../../../../agent_upfront_tools.json").contains(NAME),
        "chariox.cloud_account must stay on-demand only"
    );
    let catalog = f.router.runtime_tool_specs_for_auth_token(TOKEN);
    assert!(catalog.iter().any(|s| s.name == NAME));
    assert!(!f
        .router
        .runtime_tool_specs_for_auth_token("unknown-token")
        .iter()
        .any(|s| s.name == NAME));

    // Verify search discovery matches the lean_tools::find word-scoring contract for core phrasings.
    let tool = catalog.iter().find(|s| s.name == NAME).unwrap();
    let score_of =
        |spec: &crate::transport::runtime_tools::RuntimeToolSpec, query: &str| -> usize {
            let name = spec.name.to_lowercase();
            let desc = spec.description.to_lowercase();
            query
                .to_lowercase()
                .split(|c: char| !c.is_alphanumeric())
                .filter(|word| word.len() > 1)
                .map(|word| 3 * usize::from(name.contains(word)) + usize::from(desc.contains(word)))
                .sum()
        };
    for query in [
        "cloud account",
        "connect cloud",
        "cancel cloud sign in",
        "sign out cloud",
    ] {
        let mut ranked: Vec<(usize, &str)> = catalog
            .iter()
            .filter_map(|spec| {
                let score = score_of(spec, query);
                (score > 0).then_some((score, spec.name.as_str()))
            })
            .collect();
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        ranked.truncate(8);
        assert!(
            ranked.iter().any(|(_, name)| *name == NAME),
            "query `{query}` must surface `{NAME}` in top 8, got {ranked:?} (tool desc: {})",
            tool.description
        );
    }
    f.state.shutdown_cleanup().await.unwrap();
}

/// Every open card of this test's own kernel. The list of open cards is one per process, so in a
/// test program it also holds what other tests' kernels left open.
fn open_cards(f: &super::tests::Fixture) -> Vec<String> {
    f.state
        .owned
        .pending_interactions
        .write()
        .iter()
        .filter(|(_, card)| card.belongs_to(&f.state.owned.session_store))
        .map(|(id, _)| id.clone())
        .collect()
}

#[tokio::test]
async fn row_2207_open_cards_are_counted_per_kernel() {
    let (own, other) = (fixture(), fixture());
    let id = "row-2207-card-of-one-kernel";
    let mut card = crate::runtime::state::pending_runtime_state::PendingInteraction::for_test();
    card.session_store_identity = own.state.owned.session_store.weak_identity();
    own.state
        .owned
        .pending_interactions
        .write()
        .insert(id.into(), card);
    let seen = (open_cards(&own), open_cards(&other));
    own.state.owned.pending_interactions.write().remove(id);
    assert_eq!(seen, (vec![id.to_owned()], Vec::new()));
    own.state.shutdown_cleanup().await.unwrap();
    other.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn row_2207_agent_connects_cancels_approves_and_signs_out_without_cards() {
    let cloud = StandInCloud::start().await;
    let f = fixture();
    update_config(&f.state.owned.config_projection, |config| {
        config.cloud_sign_in_origin = Some(cloud.origin.clone());
    });

    // Initial status is signed_out.
    let initial = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "status"}))
        .await
        .unwrap();
    assert_eq!(initial.payload["status"], "signed_out");
    assert_eq!(initial.payload["cloud_origin"], cloud.origin);

    // Cancel before starting fails cleanly.
    let no_cancel = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "cancel"}))
        .await
        .unwrap_err();
    assert!(no_cancel
        .to_string()
        .contains("No Cloud sign-in is in progress"));

    // Sign out before signing in fails cleanly.
    let no_out = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "sign_out"}))
        .await
        .unwrap_err();
    assert!(no_out.to_string().contains("not signed in to Cloud"));

    // 1. Connect starts device sign-in without a confirmation card and hides device_code.
    let started = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "connect"}))
        .await
        .unwrap();
    assert_eq!(started.payload["status"], "waiting");
    assert_eq!(started.payload["user_code"], "R2207-0001");
    assert!(started.payload.get("device_code").is_none());
    assert_eq!(open_cards(&f), Vec::<String>::new());
    assert!(f.state.list_sudo_turns("local").is_empty());

    // Calling connect again while waiting returns the same code instead of starting a second one.
    let repeated = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            TOKEN,
            "chariox_cloud_account",
            json!({"action": "connect"}),
        )
        .await
        .unwrap();
    assert_eq!(repeated.payload["user_code"], "R2207-0001");

    // 2. Cancel stops polling; approving the cancelled code later does NOT link the kernel.
    let cancelled = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "cancel"}))
        .await
        .unwrap();
    assert_eq!(cancelled.payload["status"], "signed_out");
    assert_eq!(cancelled.payload["cancelled"], true);

    cloud.set_status("R2207-0001", "approved");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(
        f.state
            .owned
            .config_projection
            .snapshot()
            .cloud_relay
            .is_none(),
        "cancelled sign-in must never enroll the kernel"
    );

    // 3. Connect again; person approves at verification_url; kernel poller completes sign-in.
    let second = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "connect"}))
        .await
        .unwrap();
    assert_eq!(second.payload["status"], "waiting");
    assert_eq!(second.payload["user_code"], "R2207-0002");

    cloud.set_status("R2207-0002", "approved");
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            if f.state
                .owned
                .config_projection
                .snapshot()
                .cloud_relay
                .as_ref()
                .is_some_and(|p| p.email == "person@example.test")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("kernel background poller should persist approved Cloud profile");

    let status_in = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "status"}))
        .await
        .unwrap();
    assert_eq!(status_in.payload["status"], "signed_in");
    assert_eq!(status_in.payload["email"], "person@example.test");

    // 4. Sign out directly with zero confirmation cards and verify /kernels/unlink was called.
    let out = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            TOKEN,
            "mcp__chariox__chariox_cloud_account",
            json!({"action": "sign_out"}),
        )
        .await
        .unwrap();
    assert_eq!(out.payload["status"], "signed_out");
    assert_eq!(out.payload["signed_out"], true);
    assert_eq!(out.payload["email"], "person@example.test");
    assert_eq!(cloud.unlink_calls(), 1);
    assert!(f
        .state
        .owned
        .config_projection
        .snapshot()
        .cloud_relay
        .is_none());
    assert_eq!(open_cards(&f), Vec::<String>::new());
    assert!(f.state.list_sudo_turns("local").is_empty());

    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn row_2207_cloud_account_tool_refuses_stranger_missing_origin_and_private_relay() {
    let f = fixture();
    // Stranger / unknown token is refused.
    let stranger = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "no-such-token",
            NAME,
            json!({"action": "status"}),
        )
        .await
        .unwrap_err();
    assert!(stranger.to_string().contains("owner"));

    // Missing CHARIOX_CLOUD_API_URL refuses connect clearly.
    update_config(&f.state.owned.config_projection, |config| {
        config.cloud_sign_in_origin = None;
    });
    let no_origin = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "connect"}))
        .await
        .unwrap_err();
    assert!(no_origin.to_string().contains("CHARIOX_CLOUD_API_URL"));

    // Private relay configured refuses connect clearly.
    update_config(&f.state.owned.config_projection, |config| {
        config.cloud_sign_in_origin = Some("https://cloud.example.test".into());
        config.relay_url = Some("wss://private-relay.example.test".into());
        config.relay_token = Some("private-token".into());
    });
    let private = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "connect"}))
        .await
        .unwrap_err();
    assert!(private.to_string().contains("private relay"));

    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn row_2207_removed_in_cloud_profile_reports_signed_out_and_can_reconnect() {
    let cloud = StandInCloud::start().await;
    let f = fixture();
    update_config(&f.state.owned.config_projection, |config| {
        config.cloud_sign_in_origin = Some(cloud.origin.clone());
    });

    // Complete an initial enrollment so we have a real persisted profile.
    let first = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "connect"}))
        .await
        .unwrap();
    let first_code = first.payload["user_code"].as_str().unwrap().to_string();
    cloud.set_status(&first_code, "approved");
    let enrolled = tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            if let Some(profile) = f.state.owned.config_projection.snapshot().cloud_relay {
                if !profile.kernel_unlinked
                    && profile.kernel_credential.is_some()
                    && profile.token_expires_at_ms.is_some()
                {
                    return profile;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("initial enrollment and connect should persist");

    // Simulate permanent removal in Cloud.
    f.state
        .mark_cloud_kernel_removal(enrolled, CloudKernelRemoval::Permanent)
        .await
        .unwrap();

    let status = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "status"}))
        .await
        .unwrap();
    assert_eq!(status.payload["status"], "signed_out");
    assert_eq!(status.payload["removed_in_cloud"], true);
    assert_eq!(status.payload["previous_email"], "person@example.test");
    assert_eq!(status.payload["cloud_origin"], cloud.origin);

    // Connect must start a fresh device sign-in instead of failing on the unlinked profile.
    let reconnect = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "connect"}))
        .await
        .unwrap();
    assert_eq!(reconnect.payload["status"], "waiting");
    let second_code = reconnect.payload["user_code"].as_str().unwrap().to_string();
    assert_ne!(second_code, first_code);

    cloud.set_status(&second_code, "approved");
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            if f.state
                .owned
                .config_projection
                .snapshot()
                .cloud_relay
                .as_ref()
                .is_some_and(|p| !p.kernel_unlinked && p.email == "person@example.test")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("re-enrollment after Cloud removal should succeed");

    let status_after = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "status"}))
        .await
        .unwrap();
    assert_eq!(status_after.payload["status"], "signed_in");
    assert_eq!(status_after.payload["email"], "person@example.test");

    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn row_2207_cancel_does_not_drop_approved_sign_in_and_status_does_not_abort_poller() {
    let cloud = StandInCloud::start().await;
    cloud.approved_poll_gate.hold();
    cloud.relay_token_gate.hold();
    let f = fixture();
    update_config(&f.state.owned.config_projection, |config| {
        config.cloud_sign_in_origin = Some(cloud.origin.clone());
    });

    let started = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "connect"}))
        .await
        .unwrap();
    let user_code = started.payload["user_code"].as_str().unwrap().to_string();

    // Approve and wait until the poller is mid-flight inside /auth/device/poll.
    cloud.set_status(&user_code, "approved");
    tokio::time::timeout(
        Duration::from_secs(6),
        cloud.approved_poll_gate.wait_entered(),
    )
    .await
    .expect("poller should reach /auth/device/poll after approval");

    // Start cancel while the approved poll is in flight; release the poll right after so
    // cancel drains poll_step_lock and sees the persisted profile.
    let cancel_router = f.router.clone();
    let cancel_task = tokio::spawn(async move {
        cancel_router
            .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "cancel"}))
            .await
    });
    tokio::time::sleep(Duration::from_millis(75)).await;
    cloud.approved_poll_gate.release_all();

    let cancel_err = tokio::time::timeout(Duration::from_secs(6), cancel_task)
        .await
        .expect("cancel must finish once the in-flight poll completes")
        .unwrap()
        .unwrap_err();
    assert!(
        cancel_err.to_string().contains("already completed"),
        "expected already_signed_in error, got: {cancel_err}"
    );
    assert!(f
        .state
        .owned
        .config_projection
        .snapshot()
        .cloud_relay
        .as_ref()
        .is_some_and(|p| p.email == "person@example.test"));

    // Poller should now be inside /relay/token (ConnectCloudRelay).
    tokio::time::timeout(
        Duration::from_secs(6),
        cloud.relay_token_gate.wait_entered(),
    )
    .await
    .expect("poller should proceed to /relay/token after saving profile");

    // Calling status and cancel during ConnectCloudRelay must not abort the poller and
    // cancel must still refuse with already_signed_in.
    let mid_status = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "status"}))
        .await
        .unwrap();
    assert_eq!(mid_status.payload["status"], "signed_in");
    assert_eq!(mid_status.payload["connected"], false);

    let late_cancel = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "cancel"}))
        .await
        .unwrap_err();
    assert!(late_cancel.to_string().contains("already completed"));

    // Release /relay/token and confirm the poller's ConnectCloudRelay still completes.
    cloud.relay_token_gate.release_all();
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            if f.state
                .owned
                .config_projection
                .snapshot()
                .cloud_relay
                .as_ref()
                .is_some_and(|p| p.token_expires_at_ms.is_some())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("status during ConnectCloudRelay must not abort the background poller");

    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn row_2207_status_connected_reflects_live_relay_state() {
    let cloud = StandInCloud::start().await;
    let f = fixture();
    update_config(&f.state.owned.config_projection, |config| {
        config.cloud_sign_in_origin = Some(cloud.origin.clone());
    });

    let started = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "connect"}))
        .await
        .unwrap();
    cloud.set_status(started.payload["user_code"].as_str().unwrap(), "approved");
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            if f.state
                .owned
                .config_projection
                .snapshot()
                .cloud_relay
                .as_ref()
                .is_some_and(|p| p.token_expires_at_ms.is_some())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("poller should finish ConnectCloudRelay and populate token_expires_at_ms");

    // Token is present, but relay_state is still disconnected -> connected must be false.
    let disconnected = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "status"}))
        .await
        .unwrap();
    assert_eq!(disconnected.payload["status"], "signed_in");
    assert_eq!(disconnected.payload["connected"], false);

    // Connect relay_state to the matching relay URL -> connected must flip to true.
    let relay_state = Arc::clone(f.state.owned.relay_state());
    let (sender, _requests, _events) =
        crate::transport::relay_client::RelayOutgoingSender::channel(4);
    relay_state
        .write()
        .await
        .test_set_connected_sender(sender, TEST_RELAY_URL);

    let connected = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "status"}))
        .await
        .unwrap();
    assert_eq!(connected.payload["status"], "signed_in");
    assert_eq!(connected.payload["connected"], true);

    // Disconnect relay_state -> connected must flip back to false.
    relay_state.write().await.test_mark_disconnected();
    let disconnected_again = f
        .router
        .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({"action": "status"}))
        .await
        .unwrap();
    assert_eq!(disconnected_again.payload["connected"], false);

    f.state.shutdown_cleanup().await.unwrap();
}

/// A guest's words neither sign this computer in to Cloud nor out of it, by the tool or by the
/// plain request, and they let no other machine or account in. The sign-in that the owner's words began goes on.
#[tokio::test]
async fn a_guests_words_change_no_cloud_sign_in_and_the_owners_do() {
    let cloud = StandInCloud::start().await;
    let f = fixture();
    update_config(&f.state.owned.config_projection, |config| {
        config.cloud_sign_in_origin = Some(cloud.origin.clone());
    });
    super::owner_consent_tests::the_owner_writes(&f).await;
    let by_tool = |action: &str| {
        f.router
            .dispatch_authenticated_runtime_tool_call(TOKEN, NAME, json!({ "action": action }))
    };
    by_tool("connect").await.expect("the owner's words sign in");
    assert_eq!(cloud.state.lock().unwrap().attempts.len(), 1);

    super::owner_consent_tests::a_guest_writes(&f);
    for action in ["connect", "cancel", "sign_out"] {
        let refused = by_tool(action).await.unwrap_err().to_string();
        assert!(
            refused.contains("A guest asked for this"),
            "{action}: {refused}"
        );
    }
    for request in [
        json!({ "StartCloudRelayLogin": { "api_url": cloud.origin } }),
        json!({ "LogoutCloudRelay": {} }),
        json!({ "IssueOwnMachineEnrollment": {} }),
        json!({ "AccountJoin": { "action": "approve", "account": "another-account" } }),
        json!({ "AccountJoin": { "action": "join", "accounts": [] } }),
    ] {
        let refused = f
            .router
            .dispatch_authenticated_runtime_tool_call(
                TOKEN,
                "chariox_kernel_request",
                json!({ "request": request }),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("A guest asked for this"),
            "{request}: {refused}"
        );
    }
    assert_eq!(cloud.state.lock().unwrap().attempts.len(), 1);
    by_tool("status")
        .await
        .expect("anyone in the Room may ask how it stands");
    f.state.shutdown_cleanup().await.unwrap();
}

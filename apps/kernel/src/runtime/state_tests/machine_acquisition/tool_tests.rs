// SPDX-License-Identifier: AGPL-3.0-only
//! The agent's `chariox.machines.acquire` tool against a stand-in connected service.
use super::*;
use crate::durable_state::acquire_choices::AcquireChoiceState;
use crate::local::{ControlPlaneMachineTarget, MachineAllocationCapability, MachineOption};
use crate::provider::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// How the stand-in service answers the next acquire.
pub(super) enum Answer {
    /// Commits the allocation, then fails with this status and Cloud code (none for a bare 5xx).
    FailAfterCommit(&'static str, Option<&'static str>),
    /// Commits the allocation, then closes the connection: the response is lost.
    LoseResponse,
    /// Refuses with this status and code, commits nothing and leaves the request open.
    Refuse(&'static str, &'static str),
    /// Refuses like `Refuse` at once, but delivers the refusal only when `gate` is notified.
    RefuseLater(&'static str, &'static str, Arc<tokio::sync::Notify>),
    /// Commits the allocation, notifies `arrived` and delivers the success only when `release` is
    /// notified.
    AcceptLater {
        arrived: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    },
}

/// What the stand-in service does with a release it is asked for.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum ReleaseAnswer {
    /// The machine is deleted at once.
    Delete,
    /// The machine starts deleting and stays so.
    Deleting,
    /// The machine is not touched: the record comes back as it was.
    Ignore,
}

pub(super) struct Service {
    pub(super) api_url: String,
    pub(super) release_answer: Arc<std::sync::Mutex<ReleaseAnswer>>,
    pub(super) acquires: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    /// The options the service lists; a test changes them to change the stock.
    pub(super) offers: Arc<std::sync::Mutex<Vec<MachineOption>>>,
    /// Answers for the next acquires, before the service's own judgement.
    pub(super) answers: Arc<std::sync::Mutex<std::collections::VecDeque<Answer>>>,
    pub(super) capability_failures: Arc<std::sync::Mutex<CapabilityFailures>>,
    ready_target: Arc<std::sync::Mutex<Option<ControlPlaneMachineTarget>>>,
    get_state: Arc<std::sync::Mutex<String>>,
    /// Allocations the owner made without this kernel's agents, as the service lists them.
    pub(super) owner_rentals: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    /// Optional billed_cost attached to `get`, `release`, and `list` responses when set by a test.
    pub(super) billed_cost: Arc<std::sync::Mutex<Option<serde_json::Value>>>,
}

/// How the stand-in service answers the next capability calls, in order; it answers at once when
/// none is queued.
pub(super) enum CapabilityAnswer {
    Answer,
    Fail(&'static str, &'static str),
    /// Notifies `arrived` when the call comes in, and answers only when `release` is notified.
    Hold {
        arrived: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    },
}

pub(super) type CapabilityFailures = std::collections::VecDeque<CapabilityAnswer>;

/// A connected service that lists `offers` and, like Cloud, binds each accepted request id to its
/// class and region and replays it, whatever the stock says now. A new request for a class named
/// in `sold_out` is refused and, like Cloud, closed: every later try of it is refused as closed.
pub(super) async fn service(
    offers: Vec<MachineOption>,
    sold_out: &'static [&'static str],
) -> Service {
    service_at(offers, sold_out, "wss://relay.test/".into()).await
}

async fn service_at(
    offers: Vec<MachineOption>,
    sold_out: &'static [&'static str],
    relay_url: String,
) -> Service {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    let acquires = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = acquires.clone();
    let offers = Arc::new(std::sync::Mutex::new(offers));
    let listed = offers.clone();
    let answers = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    let next_answer = answers.clone();
    let capability_failures = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    let next_capability_failure = capability_failures.clone();
    let ready_target = Arc::new(std::sync::Mutex::new(None::<ControlPlaneMachineTarget>));
    let target = ready_target.clone();
    let get_state = Arc::new(std::sync::Mutex::new("ready".to_owned()));
    let current_state = get_state.clone();
    let owner_rentals = Arc::new(std::sync::Mutex::new(Vec::new()));
    let listed_rentals = owner_rentals.clone();
    let billed_cost = Arc::new(std::sync::Mutex::new(None::<serde_json::Value>));
    let current_billed_cost = billed_cost.clone();
    let release_answer = Arc::new(std::sync::Mutex::new(ReleaseAnswer::Delete));
    let on_release = release_answer.clone();
    let mut deleting = std::collections::BTreeSet::<String>::new();
    let mut accepted = BTreeMap::<String, (serde_json::Value, serde_json::Value, String)>::new();
    let mut closed = std::collections::BTreeSet::<String>::new();
    let mut released = std::collections::BTreeSet::<String>::new();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let header_end = loop {
                let mut chunk = [0; 4096];
                let n = socket.read(&mut chunk).await.unwrap();
                assert!(n > 0 && bytes.len() < 131072);
                bytes.extend_from_slice(&chunk[..n]);
                if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let length: usize = std::str::from_utf8(&bytes[..header_end])
                .unwrap()
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse().unwrap())
                })
                .unwrap();
            while bytes.len() < header_end + length {
                let mut chunk = [0; 4096];
                let n = socket.read(&mut chunk).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&chunk[..n]);
            }
            let body: serde_json::Value =
                serde_json::from_slice(&bytes[header_end..header_end + length]).unwrap();
            // Before it connects to a machine's kernel, the gateway registers with Cloud and gets
            // a relay token bound to its key, as from Cloud.
            let path = std::str::from_utf8(&bytes[..header_end])
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap()
                .to_owned();
            match path.as_str() {
                "/kernels/gateway-client" => {
                    respond(socket, "200 OK", serde_json::json!({})).await;
                    continue;
                }
                "/relay/token" => {
                    let claims = serde_json::json!({
                        "realm_id": "realm",
                        "aud": relay_url,
                        "public_key_thumbprint": body["publicKeyThumbprint"],
                        "exp": 4_102_444_800_u64,
                    });
                    let claims = base64::Engine::encode(
                        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
                        claims.to_string(),
                    );
                    let token = serde_json::json!({
                        "token": format!("header.{claims}.signature"),
                        "expiresAt": "2100-01-01T00:00:00Z",
                    });
                    respond(socket, "200 OK", token).await;
                    continue;
                }
                _ => {}
            }
            let request = &body["request"];
            let error = |code: &str| serde_json::json!({"error":{"code":code,"message":code}});
            let sold_out_closed = serde_json::json!({"error":{"code":"capacity_exceeded","message":"sold out","details":{"request_id":"closed"}}});
            let (status, response) = match request["action"].as_str().unwrap() {
                "capabilities" => {
                    let answer = next_capability_failure.lock().unwrap().pop_front();
                    // One guard for both fields: a second lock in the same statement would wait on the first.
                    let listed_now = listed.lock().unwrap().clone();
                    let capability = MachineAllocationCapability {
                        account_machines: None,
                        account_spend: None,
                        revision: "v1".into(),
                        actions: vec!["acquire".into()],
                        // A service that lists no options still has its one default machine.
                        offer: listed_now.is_empty().then(|| {
                            crate::local::MachineAcquisitionOffer {
                                machine_type: "small".into(),
                                vcpu: 2,
                                ram_gb: 4.0,
                                disk_gb: 40,
                                location: "north".into(),
                                terms: crate::local::MachineAcquisitionTerms {
                                    amount: "0.06".into(),
                                    currency: "EUR".into(),
                                    period: crate::local::MachineAcquisitionPeriod::Hour,
                                },
                                rate_per_minute: Some(crate::local::JobMachineRate {
                                    amount_micros: 1_000,
                                    currency: "EUR".into(),
                                }),
                            }
                        }),
                        offers: listed_now,
                        job_offers: vec![],
                        job_default_class_id: None,
                    };
                    let response =
                        serde_json::json!({"kind":"capabilities","machine_allocation":capability});
                    match answer {
                        Some(CapabilityAnswer::Fail(status, code)) => (status, error(code)),
                        Some(CapabilityAnswer::Hold { arrived, release }) => {
                            arrived.notify_one();
                            tokio::spawn(async move {
                                release.notified().await;
                                respond(socket, "200 OK", response).await;
                            });
                            continue;
                        }
                        Some(CapabilityAnswer::Answer) | None => ("200 OK", response),
                    }
                }
                "acquire" => {
                    seen.lock().unwrap().push(request.clone());
                    let id = request["request_id"].as_str().unwrap().to_owned();
                    let pair = (request["class_id"].clone(), request["region"].clone());
                    if closed.contains(&id) {
                        respond(socket, "429 Too Many Requests", sold_out_closed).await;
                        continue;
                    }
                    let answer = next_answer.lock().unwrap().pop_front();
                    let commit = |accepted: &mut BTreeMap<_, _>| {
                        let count = accepted.len() + 1;
                        accepted
                            .entry(id.clone())
                            .or_insert_with(|| {
                                (
                                    pair.0.clone(),
                                    pair.1.clone(),
                                    format!("allocation-{count}"),
                                )
                            })
                            .clone()
                    };
                    match (answer, accepted.get(&id).cloned()) {
                        (Some(Answer::Refuse(status, code)), _) => (status, error(code)),
                        (Some(Answer::RefuseLater(status, code, gate)), _) => {
                            let response = error(code);
                            tokio::spawn(async move {
                                gate.notified().await;
                                respond(socket, status, response).await;
                            });
                            continue;
                        }
                        (Some(Answer::AcceptLater { arrived, release }), _) => {
                            let (_, _, allocation_ref) = commit(&mut accepted);
                            let req_id = id.clone();
                            tokio::spawn(async move {
                                arrived.notify_one();
                                release.notified().await;
                                respond(
                                    socket,
                                    "200 OK",
                                    serde_json::json!({"kind":"machine","revision":1,"available_actions":[],
                                        "allocation_ref":allocation_ref,"request_id":req_id,"state":"creating","kernel_target":null,
                                        "access_state":"pending","access_reason":null}),
                                )
                                .await;
                            });
                            continue;
                        }
                        (_, Some((ref class, ref region, _)))
                            if (class, region) != (&pair.0, &pair.1) =>
                        {
                            ("409 Conflict", error("identity_conflict"))
                        }
                        (None, None)
                            if pair
                                .0
                                .as_str()
                                .is_some_and(|class| sold_out.contains(&class)) =>
                        {
                            closed.insert(id);
                            ("429 Too Many Requests", sold_out_closed)
                        }
                        (Some(Answer::LoseResponse), _) => {
                            commit(&mut accepted);
                            continue;
                        }
                        (Some(Answer::FailAfterCommit(status, code)), _) => {
                            commit(&mut accepted);
                            (status, code.map(error).unwrap_or(serde_json::json!({})))
                        }
                        (None, _) => {
                            let (_, _, allocation_ref) = commit(&mut accepted);
                            (
                                "200 OK",
                                serde_json::json!({"kind":"machine","revision":1,"available_actions":[],
                                    "allocation_ref":allocation_ref,"request_id":id,"state":"creating","kernel_target":null,
                                    "access_state":"pending","access_reason":null}),
                            )
                        }
                    }
                }
                // Asked about a kernel the relay says is not connected: none was released here.
                "released_kernel" => ("200 OK", serde_json::json!({"released": false})),
                "get" | "release" if request["allocation_ref"] == "unknown-machine" => {
                    ("404 Not Found", error("not_found"))
                }
                // The kernel reconciles the machines it recorded against the service's whole list.
                "list" => {
                    let mut machines = listed_rentals.lock().unwrap().clone();
                    let cost = current_billed_cost.lock().unwrap().clone();
                    machines.extend(accepted.iter().filter(|(_, (_, _, id))| !released.contains(id)).map(
                        |(req_id, (class, region, id))| {
                            let mut row = serde_json::json!({
                                "allocation_ref":id,"request_id":req_id,"name":id,"state":"ready","revision":1,
                                "since":"2026-11-19T00:00:00Z","kernel_id":null,"machine_id":null,
                                "available_actions":["stop","release"],
                                "class_id":class,"region":region,"created_at":"2026-11-22T00:00:00Z"});
                            if let Some(ref billed) = cost {
                                row["billed_cost"] = billed.clone();
                            }
                            row
                        },
                    ));
                    (
                        "200 OK",
                        serde_json::json!({"kind":"machines","saved_states":[],"machines":machines}),
                    )
                }
                "get" | "release" => {
                    let allocation_ref = request["allocation_ref"].as_str().unwrap();
                    let req_id = accepted
                        .iter()
                        .find_map(|(req_id, (_, _, id))| {
                            (id == allocation_ref).then(|| req_id.clone())
                        })
                        .expect("known allocation_ref");
                    if request["action"] == "release" {
                        assert_eq!(request["expected_revision"], 1);
                        match *on_release.lock().unwrap() {
                            ReleaseAnswer::Delete => {
                                released.insert(allocation_ref.to_owned());
                            }
                            ReleaseAnswer::Deleting => {
                                deleting.insert(allocation_ref.to_owned());
                            }
                            ReleaseAnswer::Ignore => {}
                        }
                    }
                    let (state, revision, actions, target) = if released.contains(allocation_ref) {
                        ("deleted".to_owned(), 2, vec![], None)
                    } else if deleting.contains(allocation_ref) {
                        ("deleting".to_owned(), 2, vec![], None)
                    } else {
                        (
                            current_state.lock().unwrap().clone(),
                            1,
                            // Untouched by an ignored release: ready with nothing to do.
                            if *on_release.lock().unwrap() == ReleaseAnswer::Ignore {
                                vec![]
                            } else {
                                vec!["stop", "release"]
                            },
                            target.lock().unwrap().clone(),
                        )
                    };
                    let mut body = serde_json::json!({"kind":"machine","revision":revision,"available_actions":actions,
                        "allocation_ref":allocation_ref,"request_id":req_id,"state":state,"kernel_target":target,
                        "access_state":"pending","access_reason":null});
                    if let Some(billed) = current_billed_cost.lock().unwrap().clone() {
                        body["billed_cost"] = billed;
                    }
                    ("200 OK", body)
                }
                other => panic!("unexpected control-plane action {other}"),
            };
            respond(socket, status, response).await;
        }
    });
    Service {
        api_url,
        release_answer,
        acquires,
        offers,
        answers,
        capability_failures,
        ready_target,
        get_state,
        owner_rentals,
        billed_cost,
    }
}

async fn respond(mut socket: tokio::net::TcpStream, status: &str, response: serde_json::Value) {
    let response = response.to_string();
    socket
        .write_all(
            format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                response.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
}

/// A relay that carries clients only to the kernels in `connected` (kernel id to the private key
/// that kernel answers with), as the relay does: a connect to any other kernel is closed as not
/// connected, and a request to a kernel that left since is answered `target_not_connected`.
/// A connected kernel answers every request with `{"answered_by": <its id>}`.
pub(super) struct Relay {
    pub(super) url: String,
    pub(super) connected: Arc<std::sync::Mutex<BTreeMap<String, String>>>,
    pub(super) build_toolchain_version: Arc<std::sync::Mutex<Option<String>>>,
}

pub(super) async fn relay() -> Relay {
    use crate::transport::relay_crypto;
    use chariox_relay::protocol::{RelayEnvelope, RelayError, TARGET_NOT_CONNECTED_REASON};
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    fn text(envelope: &RelayEnvelope) -> Message {
        Message::Text(serde_json::to_string(envelope).unwrap().into())
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/", listener.local_addr().unwrap());
    let connected = Arc::new(std::sync::Mutex::new(BTreeMap::<String, String>::new()));
    let kernels = connected.clone();
    let build_toolchain_version = Arc::new(std::sync::Mutex::new(None::<String>));
    let toolchain_versions = build_toolchain_version.clone();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let kernels = kernels.clone();
            let toolchain_versions = toolchain_versions.clone();
            tokio::spawn(async move {
                let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                let Some(Ok(Message::Text(connect))) = socket.next().await else {
                    return;
                };
                let Ok(RelayEnvelope::ClientConnect { target, .. }) =
                    serde_json::from_str(&connect)
                else {
                    return;
                };
                let kernel_id = target.daemon_id.clone().unwrap();
                let private_key = kernels.lock().unwrap().get(&kernel_id).cloned();
                let Some(private_key) = private_key else {
                    let close = RelayEnvelope::Close {
                        reason: TARGET_NOT_CONNECTED_REASON.into(),
                        kernel_reload: false,
                    };
                    let _ = socket.send(text(&close)).await;
                    return;
                };
                let daemon_public_key =
                    relay_crypto::public_key_from_private_key_base64(&private_key).unwrap();
                let connected = RelayEnvelope::ClientConnected {
                    target,
                    daemon_public_key,
                    ice_servers: Vec::new(),
                };
                socket.send(text(&connected)).await.unwrap();
                while let Some(Ok(Message::Text(request))) = socket.next().await {
                    let Ok(RelayEnvelope::ClientRequest {
                        request_id,
                        encrypted_request,
                        ..
                    }) = serde_json::from_str(&request)
                    else {
                        continue;
                    };
                    let still_connected = kernels.lock().unwrap().contains_key(&kernel_id);
                    let response = if still_connected {
                        let decrypted = relay_crypto::decrypt_payload_for_private_key(
                            &private_key,
                            &encrypted_request,
                        )
                        .unwrap();
                        let client = decrypted.sender_public_key;
                        let is_health =
                            serde_json::from_slice::<serde_json::Value>(&decrypted.plaintext)
                                .ok()
                                .and_then(|value| value.get("request").cloned())
                                .is_some_and(|req| req.get("GetDaemonHealth").is_some());
                        let answer = if is_health {
                            let version = toolchain_versions.lock().unwrap().clone();
                            serde_json::json!({
                                "DaemonHealth": {
                                    "projection": {
                                        "build_toolchain_version": version,
                                    }
                                }
                            })
                            .to_string()
                        } else {
                            serde_json::json!({"answered_by": kernel_id}).to_string()
                        };
                        RelayEnvelope::ClientResponse {
                            request_id,
                            encrypted_response: Some(
                                relay_crypto::encrypt_payload_for_peer(
                                    &private_key,
                                    &client,
                                    answer.as_bytes(),
                                )
                                .unwrap(),
                            ),
                            error: None,
                        }
                    } else {
                        RelayEnvelope::ClientResponse {
                            request_id,
                            encrypted_response: None,
                            error: Some(RelayError {
                                code: "target_not_connected".into(),
                                message: TARGET_NOT_CONNECTED_REASON.into(),
                                retryable: true,
                            }),
                        }
                    };
                    if socket.send(text(&response)).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    Relay {
        url,
        connected,
        build_toolchain_version,
    }
}

/// Cloud hands out `relay` as the kernel's relay.
fn use_relay(state: &KernelRuntimeState, relay: &Relay) {
    let mut config = state.owned.config_projection.snapshot();
    config.relay_url = Some(relay.url.clone());
    config.cloud_relay.as_mut().unwrap().relay_url = relay.url.clone();
    state.owned.config_projection.update(config);
}

/// The kernel of an allocated machine as the relay lists it, with the private key it answers with.
fn machine_kernel(kernel_id: &str) -> (chariox_relay::protocol::RelayKernelPresence, String) {
    let private_key = crate::transport::relay_crypto::generate_private_key_base64();
    let presence = chariox_relay::protocol::RelayKernelPresence {
        kernel_id: kernel_id.into(),
        machine_id: format!("{kernel_id}-machine"),
        public_key: crate::transport::relay_crypto::public_key_from_private_key_base64(
            &private_key,
        )
        .unwrap(),
        machine_alias: None,
        relay_alias: None,
        kernel_alias: None,
        capabilities: vec!["kernel_gateway_v1".into()],
        available_providers: vec![],
        provider_accounts: vec![],
        accepting_remote_leases: false,
        leased_agent_count: 0,
        local_session_count: 0,
        local_protocol: Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION),
        kernel_started_at_ms: None,
    };
    (presence, private_key)
}

/// The enrollment the connected service gives for `kernel`'s machine.
fn machine_target(
    kernel: &chariox_relay::protocol::RelayKernelPresence,
) -> ControlPlaneMachineTarget {
    ControlPlaneMachineTarget {
        kernel_id: kernel.kernel_id.clone(),
        machine_id: kernel.machine_id.clone(),
        relay_realm_id: "realm".into(),
        key_thumbprint: crate::runtime::terminal_pairings::public_key_thumbprint(
            &kernel.public_key,
        ),
        presence: None,
    }
}

/// A kernel whose owner allows automatic allocation, one running agent, and its tool token.
pub(in crate::runtime::state) async fn agent_kernel(
    api_url: String,
) -> (
    KernelRuntimeState,
    String,
    crate::test_support::TestWorktree,
) {
    let worktree = crate::test_support::TestWorktree::new("machine-tool");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.agents.offload_without_asking = Some(true);
    // These tests are about which option an acquire takes, not about the owner's budget.
    config.user_config.agents.offload_daily_cap_micros = Some(1_000_000_000);
    let mut app = crate::DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let mut request =
        LaunchProviderRequest::new(session.id(), "codex", "codex", "default", "test-model")
            .with_agent_id(agent.id())
            .with_execution_mode(AgentExecutionMode::Build)
            .with_permission_level(AgentPermissionLevel::Yolo)
            .with_client_interface(ProviderClientInterface::Chariox);
    request.write_access_mode = ProviderWriteAccessMode::Unrestricted;
    let mut run = RuntimeProviderRun::new(
        format!("machine-tool-run-{}", rand::random::<u64>()),
        &request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "machine-tool-test".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: BTreeMap::new(),
            pty_env_remove: vec![],
            working_directory: Some(worktree.path().to_owned()),
            structured_endpoint: None,
        },
    );
    run.mark_running();
    let token = format!("machine-tool-token-{}", rand::random::<u64>());
    run.set_runtime_mcp_auth_token(Some(token.clone()));
    app.providers_mut().insert_run_for_test(run);
    let owner = session.owner_user_id().to_owned();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    );
    let state = router.runtime_state().with_job_router(router);
    let mut config = state.owned.config_projection.snapshot();
    config.relay_url = Some("wss://relay.test".into());
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        kernel_id: Some(config.daemon_id.clone()),
        kernel_credential: Some("synthetic-test-credential".into()),
        kernel_public_key_thumbprint: None,
        api_url,
        email: "user@example.test".into(),
        account_id: "account".into(),
        user_id: owner,
        account_slug: "account".into(),
        realm_id: "realm".into(),
        relay_url: "wss://relay.test".into(),
        issuer_id: "issuer".into(),
        client_id: None,
        client_alias: None,
        machine_id: None,
        machine_credential: None,
        cloud_session_token: None,
        cloud_session_expires_at_ms: None,
        kernel_unlinked: false,
        kernel_removal_pending: false,
        token_expires_at_ms: None,
        direct_lease_public_key: None,
    });
    state.owned.config_projection.update(config);
    (state, token, worktree)
}

fn option(class_id: &str, region: &str, available: bool) -> MachineOption {
    super::tests::option(class_id, region, available)
}

#[tokio::test]
async fn an_unverified_ready_machine_reports_reconnecting_and_can_be_released() {
    let relay = relay().await;
    let service = service_at(vec![option("small", "north", true)], &[], relay.url.clone()).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    // The relay has no connection to the machine's kernel.
    use_relay(&state, &relay);
    let acquired = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id":"rental","class_id":"small"}),
        )
        .await
        .unwrap();
    let args =
        serde_json::json!({"allocation_ref":acquired.payload["allocation"]["allocation_ref"]});
    let status = state
        .machine_tool(&token, "chariox.machines.status", args.clone())
        .await
        .unwrap();
    assert_eq!(status.payload["state"], "reconnecting");
    assert_eq!(status.payload["access_state"], "pending");
    assert_eq!(status.payload["access_reason"], "kernel_target_unverified");
    assert_eq!(
        status.payload["available_actions"],
        serde_json::json!(["stop", "release"])
    );

    let (presence, _) = machine_kernel("rental-kernel");
    *service.ready_target.lock().unwrap() = Some(machine_target(&presence));
    let inventory = &state.owned.notification_inventory_projection;
    inventory.update(Default::default(), vec![presence]);
    let gateway = state.job_router.as_ref().unwrap().kernel_gateway();
    assert_eq!(gateway.kernels().await.unwrap().len(), 1);
    // It leaves the list; the relay, asked, says it is not connected.
    inventory.update(Default::default(), vec![]);
    let status = state
        .machine_tool(&token, "chariox.machines.status", args.clone())
        .await
        .unwrap();
    assert_eq!(status.payload["state"], "reconnecting");
    assert_eq!(status.payload["access_state"], "pending");
    assert_eq!(status.payload["access_reason"], "kernel_offline");

    let release = state
        .machine_tool(&token, "chariox.machines.release", args.clone())
        .await
        .unwrap();
    assert_eq!(release.payload["state"], "deleted");
    let status = state
        .machine_tool(&token, "chariox.machines.status", args)
        .await
        .unwrap();
    assert_eq!(status.payload["state"], "deleted");
}

/// Row 965: the service answered a release of a ready rented machine with the record unchanged
/// (ready, nothing to do). That is not a release: the tool says so, and what to do next.
#[tokio::test]
async fn a_release_the_service_leaves_ready_is_an_error_not_a_success() {
    let service = service(vec![option("small", "north", true)], &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let acquired = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id":"ignored-release","class_id":"small"}),
        )
        .await
        .unwrap();
    let args =
        serde_json::json!({"allocation_ref":acquired.payload["allocation"]["allocation_ref"]});
    *service.release_answer.lock().unwrap() = ReleaseAnswer::Ignore;
    let error = state
        .machine_tool(&token, "chariox.machines.release", args.clone())
        .await
        .unwrap_err();
    let DaemonError::MachineRequest { code, message } = error else {
        panic!("release of an untouched machine must be a machine request error")
    };
    assert_eq!(code, "release_not_started", "{message}");
    assert!(
        message.contains("no available actions") && message.contains("chariox machine status"),
        "the refusal must say what the service shows and what to do next: {message}"
    );
}

/// Row 965: a release the service accepts into deleting is reported as deleting.
#[tokio::test]
async fn a_release_into_deleting_reports_deleting() {
    let service = service(vec![option("small", "north", true)], &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let acquired = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id":"deleting-release","class_id":"small"}),
        )
        .await
        .unwrap();
    let args =
        serde_json::json!({"allocation_ref":acquired.payload["allocation"]["allocation_ref"]});
    *service.release_answer.lock().unwrap() = ReleaseAnswer::Deleting;
    let release = state
        .machine_tool(&token, "chariox.machines.release", args)
        .await
        .unwrap();
    assert_eq!(release.payload["state"], "deleting");
}

/// Row 785: the kernel list (relay presence and Cloud status, sampled) can lag the relay. A
/// machine's kernel the list no longer shows is still asked through the relay: it answers while
/// the relay carries it, and only the relay's own "not connected" makes it offline.
#[tokio::test]
async fn a_kernel_the_list_shows_offline_is_asked_through_the_relay() {
    let relay = relay().await;
    let service = service_at(vec![option("small", "north", true)], &[], relay.url.clone()).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    use_relay(&state, &relay);
    let acquired = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id":"lagging-list","class_id":"small"}),
        )
        .await
        .unwrap();
    let args =
        serde_json::json!({"allocation_ref":acquired.payload["allocation"]["allocation_ref"]});
    let (kernel, private_key) = machine_kernel("lagging-list-kernel");
    *service.ready_target.lock().unwrap() = Some(machine_target(&kernel));
    relay
        .connected
        .lock()
        .unwrap()
        .insert(kernel.kernel_id.clone(), private_key);
    let inventory = &state.owned.notification_inventory_projection;
    inventory.update(Default::default(), vec![kernel.clone()]);
    let router = state.job_router.as_ref().unwrap();
    assert_eq!(router.kernel_gateway().kernels().await.unwrap().len(), 1);
    // The list drops the kernel while the relay still carries it.
    inventory.update(Default::default(), vec![]);
    let owner = state
        .owned
        .config_projection
        .snapshot()
        .cloud_relay
        .unwrap()
        .user_id;
    let origin = state
        .gateway_origin(&format!(
            "{}{owner}",
            crate::runtime::state::reach::OWNER_GRANT_PREFIX
        ))
        .unwrap();
    let request = crate::local::LocalDaemonRequest::GetKernelResourceTelemetry(
        crate::local::GetKernelResourceTelemetryRequest,
    );
    let command_router = router
        .as_any()
        .downcast_ref::<crate::runtime::router::CommandRouter>()
        .expect("the fixture router must be CommandRouter");
    let telemetry = |command_id: &'static str| {
        crate::runtime::kernel_gateway::forward_audited(
            command_router,
            &origin,
            &origin,
            command_id,
            "lagging-list-kernel",
            &request,
        )
    };
    assert_eq!(
        telemetry("telemetry-listed-offline").await.unwrap(),
        serde_json::json!({"answered_by": "lagging-list-kernel"})
    );
    let status = state
        .machine_tool(&token, "chariox.machines.status", args.clone())
        .await
        .unwrap();
    assert_eq!(status.payload["state"], "ready", "{}", status.payload);
    assert_eq!(status.payload["access_state"], "available");

    // The relay loses the kernel: now it is offline, by the relay's word.
    relay.connected.lock().unwrap().clear();
    let offline = telemetry("telemetry-not-connected").await.unwrap_err();
    assert_eq!(offline.code(), "kernel_offline", "{}", offline.message());
    let status = state
        .machine_tool(&token, "chariox.machines.status", args)
        .await
        .unwrap();
    assert_eq!(status.payload["state"], "reconnecting");
    assert_eq!(status.payload["access_reason"], "kernel_offline");
}

/// Row 1169: a rented build machine whose kernel is already online and answering
/// transitions `chariox.machines.status` to `ready` with `access_state: "available"`
/// and reports its installed build toolchain version, even while the service still
/// reports `bootstrapping`. Before the kernel answers, it stays `bootstrapping` / `pending`.
#[tokio::test]
async fn bootstrapping_rental_becomes_ready_with_toolchain_once_kernel_answers() {
    let relay = relay().await;
    let service = service_at(
        vec![option("agent-vm-s", "auto", true)],
        &[],
        relay.url.clone(),
    )
    .await;
    *service.get_state.lock().unwrap() = "bootstrapping".into();
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    use_relay(&state, &relay);
    let acquired = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id":"row1169-rental","class_id":"agent-vm-s"}),
        )
        .await
        .unwrap();
    let args =
        serde_json::json!({"allocation_ref":acquired.payload["allocation"]["allocation_ref"]});
    let (kernel, private_key) = machine_kernel("row1169-kernel");
    *service.ready_target.lock().unwrap() = Some(machine_target(&kernel));

    // Before the rented kernel connects on the relay, status stays bootstrapping / pending.
    let pending = state
        .machine_tool(&token, "chariox.machines.status", args.clone())
        .await
        .unwrap();
    assert_eq!(
        pending.payload["state"], "bootstrapping",
        "{}",
        pending.payload
    );
    assert_eq!(pending.payload["access_state"], "pending");
    assert!(pending.payload.get("build_toolchain").is_none());

    // Once the rented kernel is online and answers GetDaemonHealth with its toolchain,
    // status immediately reports ready + available + installed build_toolchain.
    *relay.build_toolchain_version.lock().unwrap() =
        Some("rust:stable-x86_64-unknown-linux-gnu".into());
    relay
        .connected
        .lock()
        .unwrap()
        .insert(kernel.kernel_id.clone(), private_key);
    state
        .owned
        .notification_inventory_projection
        .update(Default::default(), vec![kernel.clone()]);
    let ready = state
        .machine_tool(&token, "chariox.machines.status", args)
        .await
        .unwrap();
    assert_eq!(ready.payload["state"], "ready", "{}", ready.payload);
    assert_eq!(ready.payload["access_state"], "available");
    assert_eq!(
        ready.payload["build_toolchain"],
        serde_json::json!({
            "state": "installed",
            "version": "rust:stable-x86_64-unknown-linux-gnu"
        })
    );
}

// Row 981: an agent searches the catalog for the machine its work needs.
#[tokio::test]
async fn the_options_can_be_searched_by_words_region_size_and_rate() {
    let sized = |class: &str, region: &str, vcpu: u32, ram_gb: f64, rate: u64, note: &str| {
        let mut option = option(class, region, true);
        (option.vcpu, option.ram_gb, option.note) = (vcpu, ram_gb, Some(note.into()));
        option.rate_per_minute.amount_micros = rate;
        option
    };
    let service = service(
        vec![
            sized("small", "north", 2, 4.0, 284, "Shared CPUs"),
            sized("big", "north", 8, 16.0, 1_100, "Dedicated CPUs"),
            sized("big", "south", 8, 16.0, 1_300, "Dedicated CPUs"),
            sized("huge", "south", 16, 32.0, 3_500, "Dedicated CPUs, GPU"),
        ],
        &[],
    )
    .await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let found = |args: serde_json::Value| {
        let (state, token) = (&state, &token);
        async move {
            let listed = state
                .machine_tool(token, "chariox.machines.options", args)
                .await
                .unwrap()
                .payload;
            listed["options"]
                .as_array()
                .unwrap()
                .iter()
                .map(|option| {
                    format!(
                        "{}@{}",
                        option["class_id"].as_str().unwrap(),
                        option["region"].as_str().unwrap()
                    )
                })
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(
        found(serde_json::json!({})).await,
        ["small@north", "big@north", "big@south", "huge@south"],
        "no filter lists everything, in the service's order"
    );
    assert_eq!(
        found(serde_json::json!({"query":"DEDICATED south"})).await,
        ["big@south", "huge@south"]
    );
    assert_eq!(
        found(serde_json::json!({"min_vcpu":8,"max_rate_per_minute_micros":1_200})).await,
        ["big@north"]
    );
    assert_eq!(
        found(serde_json::json!({"region":"south","min_ram_gb":32})).await,
        ["huge@south"]
    );
    assert!(found(serde_json::json!({"query":"gpu","region":"north"}))
        .await
        .is_empty());
}

// Row 834: options filter by architecture (normalizing aarch64->arm64, amd64->x86_64, omitted->x86_64) and match query on architecture.
#[tokio::test]
async fn options_filter_by_architecture_and_match_architecture_in_query() {
    let mut x86_default = option("agent-vm-s", "auto", true);
    x86_default.note = Some("Standard".into());
    let mut x86_explicit = option("agent-small", "fsn1", true);
    x86_explicit.architecture = Some("x86_64".into());
    let mut arm_cax = option("agent-arm-s", "fsn1", true);
    arm_cax.architecture = Some("arm64".into());
    arm_cax.note = Some("Architecture: arm64 (aarch64).".into());
    let service = service(vec![x86_default, x86_explicit, arm_cax], &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let found = |args: serde_json::Value| {
        let (state, token) = (&state, &token);
        async move {
            let listed = state
                .machine_tool(token, "chariox.machines.options", args)
                .await
                .unwrap()
                .payload;
            listed["options"]
                .as_array()
                .unwrap()
                .iter()
                .map(|option| option["class_id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(
        found(serde_json::json!({})).await,
        ["agent-vm-s", "agent-small", "agent-arm-s"]
    );
    assert_eq!(
        found(serde_json::json!({"architecture": "arm64"})).await,
        ["agent-arm-s"]
    );
    assert_eq!(
        found(serde_json::json!({"architecture": "AARCH64"})).await,
        ["agent-arm-s"]
    );
    assert_eq!(
        found(serde_json::json!({"architecture": "x86_64"})).await,
        ["agent-vm-s", "agent-small"],
        "omitted option architecture counts as x86_64"
    );
    assert_eq!(
        found(serde_json::json!({"architecture": "amd64"})).await,
        ["agent-vm-s", "agent-small"]
    );
    assert_eq!(
        found(serde_json::json!({"query": "arm64"})).await,
        ["agent-arm-s"]
    );
    assert_eq!(
        found(serde_json::json!({"query": "x86_64"})).await,
        ["agent-small"]
    );
}

// Row 981: the caller names the machine; the kernel never picks a size for it.
#[tokio::test]
async fn acquire_without_a_class_is_refused_and_nothing_is_picked() {
    let service = service(
        vec![
            option("big", "north", false),
            option("small", "north", true),
            option("medium", "south", true),
        ],
        &[],
    )
    .await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    for args in [
        serde_json::json!({"request_id":"r1"}),
        serde_json::json!({"request_id":"r2","region":"north"}),
    ] {
        let error = state
            .machine_tool(&token, "chariox.machines.acquire", args)
            .await
            .unwrap_err();
        let DaemonError::MachineRequest { code, message } = &error else {
            panic!("expected a machine refusal: {error}")
        };
        assert_eq!(code, "invalid_request");
        assert!(
            message.contains("class_id") && message.contains("chariox.machines.options"),
            "{message}"
        );
    }
    assert!(service.acquires.lock().unwrap().is_empty());
    // The same request_id then names its machine and goes ahead.
    let result = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id":"r1","class_id":"medium","region":"south"}),
        )
        .await
        .unwrap();
    assert_eq!(result.payload["option"]["class_id"], "medium");
    assert_eq!(service.acquires.lock().unwrap().len(), 1);
}

// Row 368: the agent's hard stop travels to the service in a generic field; the service enforces it.
#[tokio::test]
async fn acquire_passes_the_requested_hard_stop_to_the_service() {
    let service = service(vec![option("small", "north", true)], &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id":"with-stop","class_id":"small","timeout_s":300}),
        )
        .await
        .unwrap();
    state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id":"without-stop","class_id":"small"}),
        )
        .await
        .unwrap();
    let acquires = service.acquires.lock().unwrap();
    assert_eq!(acquires[0]["timeout_s"], 300);
    assert!(
        acquires[1].get("timeout_s").is_none(),
        "no limit is invented for a request without one"
    );
}

#[tokio::test]
async fn a_named_option_that_sold_out_is_refused_with_the_options_in_stock() {
    let service = service(
        vec![option("big", "north", true), option("small", "south", true)],
        &["big"],
    )
    .await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let error = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"class_id":"big","region":"north"}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("big in north is out of stock"), "{error}");
    assert!(error.contains("In stock now: small in south."), "{error}");
    // The service closed the request, so only now may the refusal say it holds nothing.
    assert!(
        error.contains("nothing was allocated or charged under it"),
        "{error}"
    );
    assert!(error.contains("Use a new request_id"), "{error}");
}

#[tokio::test]
async fn a_refused_class_leaves_the_same_class_in_other_regions_in_stock() {
    let service = service(
        vec![
            option("small", "north", true),
            option("small", "south", true),
        ],
        &["small"],
    )
    .await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let error = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"class_id":"small","region":"north"}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("small in north is out of stock"), "{error}");
    assert!(error.contains("In stock now: small in south"), "{error}");
}

#[tokio::test]
async fn a_retry_keeps_the_option_its_request_took_after_the_stock_changed() {
    let service = service(
        vec![option("small", "north", true), option("big", "south", true)],
        &[],
    )
    .await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let acquire =
        |args: serde_json::Value| state.machine_tool(&token, "chariox.machines.acquire", args);
    acquire(acquire_args("r1")).await.unwrap();
    // The response was lost and the option sold out meanwhile: nothing is in stock any more.
    for offer in service.offers.lock().unwrap().iter_mut() {
        offer.available = false;
    }
    let retried = acquire(serde_json::json!({"request_id":"r1"}))
        .await
        .unwrap();
    assert_eq!(
        retried.payload["allocation"]["allocation_ref"],
        "allocation-1"
    );
    let acquires = service.acquires.lock().unwrap();
    assert_eq!(acquires.len(), 2);
    assert_eq!(acquires[1]["class_id"], "small");
    assert_eq!(acquires[1]["region"], "north");
    assert_eq!(acquires[1]["request_id"], acquires[0]["request_id"]);
}

#[tokio::test]
async fn a_refused_request_resends_its_option_and_a_new_request_id_chooses_again() {
    let service = service(
        vec![option("big", "north", true), option("small", "south", true)],
        &["big"],
    )
    .await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let acquire =
        |args: serde_json::Value| state.machine_tool(&token, "chariox.machines.acquire", args);
    // The listing still shows "big" in stock, but the service has sold it.
    assert!(
        acquire(serde_json::json!({"request_id":"r1","class_id":"big","region":"north"}))
            .await
            .is_err()
    );
    service.offers.lock().unwrap()[0].available = false;
    let error = acquire(serde_json::json!({"request_id":"r1"}))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("big in north is out of stock"), "{error}");
    assert_closed(&error, "r1");
    acquire(serde_json::json!({"request_id":"r2","class_id":"small","region":"south"}))
        .await
        .unwrap();
    let acquires = service.acquires.lock().unwrap();
    let pairs: Vec<_> = acquires
        .iter()
        .map(|acquire| (acquire["class_id"].clone(), acquire["region"].clone()))
        .collect();
    assert_eq!(
        pairs,
        [("big", "north"), ("big", "north"), ("small", "south")]
            .map(|(class, region)| (class.into(), region.into()))
    );
}

/// A refusal that does not close its request may leave a try of it in flight, so it sends the
/// caller back to that request_id only: it never says nothing was charged, never offers a new
/// request_id and never treats a list of machines as proof.
fn assert_retry_the_same_request(error: &str, request_id: &str) {
    assert!(!error.contains("nothing was allocated"), "{error}");
    assert!(!error.contains("charged"), "{error}");
    assert!(!error.contains("new request_id"), "{error}");
    assert!(!error.contains("machines list"), "{error}");
    assert!(
        error.contains(&format!(
            "Retrying chariox.machines.acquire with request_id {request_id} is safe"
        )),
        "{error}"
    );
}

/// A refusal of a request the service closed: nothing is held under it and nothing ever will be,
/// so a new request_id is safe.
fn assert_closed(error: &str, request_id: &str) {
    assert!(
        error.contains(&format!(
            "The service closed request_id {request_id}: nothing was allocated or charged under it"
        )),
        "{error}"
    );
    assert!(error.contains("Use a new request_id"), "{error}");
    assert!(!error.contains("machines list"), "{error}");
}

fn now() -> u64 {
    crate::session::unix_epoch_ms()
}

fn choose_big(state: &KernelRuntimeState, agent: &str, request_id: &str, at_ms: u64) {
    assert!(state
        .owned
        .durable_state_store
        .write_acquire_choice(
            agent,
            request_id,
            crate::durable_state::acquire_choices::AcquireChoiceWrite::Choose {
                logins: Vec::new(),
                option: AcquireOption::Named {
                    class_id: "big".into(),
                    region: Some("south".into()),
                },
            },
            at_ms,
        )
        .unwrap());
}

/// The first option of `two_in_stock`, as an agent names it.
fn acquire_args(request_id: &str) -> serde_json::Value {
    serde_json::json!({ "request_id": request_id, "class_id": "small", "region": "north" })
}

/// The stock the retries below start from: two options in stock.
fn two_in_stock() -> Vec<MachineOption> {
    vec![option("small", "north", true), option("big", "south", true)]
}

/// The agent whose run holds `token`, as the machine tools resolve it.
fn agent_of(state: &KernelRuntimeState, token: &str) -> String {
    let runs = state
        .owned
        .provider_store
        .get_runs_by_runtime_mcp_auth_token(token);
    state
        .reach_for_id(&format!(
            "{}{}",
            super::super::reach::REACH_PREFIX,
            runs[0].id()
        ))
        .unwrap()
        .agent_id
}

#[tokio::test]
async fn an_ambiguous_failure_keeps_the_option_and_the_retry_recovers_the_allocation() {
    let service = service(two_in_stock(), &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let failures = [
        Answer::FailAfterCommit("500 Internal Server Error", Some("internal_error")),
        Answer::FailAfterCommit("503 Service Unavailable", Some("dependency_unavailable")),
        Answer::FailAfterCommit("429 Too Many Requests", Some("rate_limited")),
        Answer::FailAfterCommit("502 Bad Gateway", None),
        Answer::FailAfterCommit("402 Payment Required", Some("subscription_required")),
        Answer::LoseResponse,
    ];
    for (index, failure) in failures.into_iter().enumerate() {
        let request_id = format!("r{index}");
        *service.offers.lock().unwrap() = two_in_stock();
        service.answers.lock().unwrap().push_back(failure);
        let sent = service.acquires.lock().unwrap().len();
        // The service committed the allocation, then the answer failed.
        let error = state
            .machine_tool(
                &token,
                "chariox.machines.acquire",
                acquire_args(&request_id),
            )
            .await
            .unwrap_err();
        // The option sold out before the retry.
        service.offers.lock().unwrap()[0].available = false;
        let retried = state
            .machine_tool(
                &token,
                "chariox.machines.acquire",
                acquire_args(&request_id),
            )
            .await
            .unwrap_or_else(|retry| panic!("{request_id} after {error}: {retry}"));
        assert_eq!(
            retried.payload["allocation"]["allocation_ref"],
            format!("allocation-{}", index + 1),
            "{request_id} recovers the allocation the failed try committed"
        );
        let acquires = service.acquires.lock().unwrap();
        let (first, retry) = (&acquires[sent], acquires.last().unwrap());
        assert_eq!(
            (&retry["class_id"], &retry["region"]),
            (&first["class_id"], &first["region"])
        );
        assert_eq!(retry["class_id"], "small", "{request_id}");
        assert_eq!(retry["request_id"], first["request_id"], "{request_id}");
    }
}

#[tokio::test]
async fn a_refusal_after_a_lost_response_keeps_the_option_and_the_retry_recovers_it() {
    let service = service(two_in_stock(), &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let agent = agent_of(&state, &token);
    let refusals = [
        ("429 Too Many Requests", "capacity_exceeded"),
        ("429 Too Many Requests", "budget_exceeded"),
        ("400 Bad Request", "invalid_request"),
    ];
    for (index, (status, code)) in refusals.into_iter().enumerate() {
        let request_id = format!("r{index}");
        let acquire = || {
            state.machine_tool(
                &token,
                "chariox.machines.acquire",
                acquire_args(&request_id),
            )
        };
        *service.offers.lock().unwrap() = two_in_stock();
        // The first try times out after the service committed; a refusal of an overlapping
        // try that the service judged before that commit arrives next.
        service
            .answers
            .lock()
            .unwrap()
            .extend([Answer::LoseResponse, Answer::Refuse(status, code)]);
        assert!(acquire().await.is_err());
        let refused = acquire().await.unwrap_err().to_string();
        if code == "capacity_exceeded" {
            assert_retry_the_same_request(&refused, &request_id);
        }
        let row = state
            .owned
            .durable_state_store
            .acquire_choice(&agent, &request_id, now())
            .unwrap()
            .unwrap();
        assert_eq!(row.state, AcquireChoiceState::Pending, "{code}");
        service.offers.lock().unwrap()[0].available = false;
        let retried = acquire()
            .await
            .unwrap_or_else(|error| panic!("{code}: {error}"));
        assert_eq!(
            retried.payload["allocation"]["allocation_ref"],
            format!("allocation-{}", index + 1),
            "{code}"
        );
        assert_eq!(retried.payload["option"]["class_id"], "small", "{code}");
    }
}

/// Two tries of one request overlap: the service refuses the first before the second commits
/// and takes the last stock, the second's response is lost, and the first's refusal arrives last.
#[tokio::test]
async fn a_late_refusal_of_an_overlapping_try_keeps_the_option_the_committed_try_sent() {
    // A sold-out option, and one that left the listing while another is in stock.
    let after_commit: [(&str, &str, Vec<MachineOption>); 2] = [
        (
            "429 Too Many Requests",
            "capacity_exceeded",
            vec![
                option("big", "north", false),
                option("small", "south", true),
            ],
        ),
        (
            "400 Bad Request",
            "invalid_request",
            vec![option("small", "south", true)],
        ),
    ];
    for (status, code, listing) in after_commit {
        let service = service(vec![option("big", "north", true)], &[]).await;
        let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
        let agent = agent_of(&state, &token);
        let acquire = || {
            state.machine_tool(
                &token,
                "chariox.machines.acquire",
                serde_json::json!({"request_id":"r1","class_id":"big","region":"north"}),
            )
        };
        let refusal = Arc::new(tokio::sync::Notify::new());
        service.answers.lock().unwrap().extend([
            Answer::RefuseLater(status, code, refusal.clone()),
            Answer::LoseResponse,
        ]);
        let overlap = async {
            tokio::join!(acquire(), async {
                while service.acquires.lock().unwrap().is_empty() {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                let second = acquire().await;
                *service.offers.lock().unwrap() = listing;
                refusal.notify_one();
                second
            })
        };
        let (first, second) = tokio::time::timeout(std::time::Duration::from_secs(60), overlap)
            .await
            .expect("both tries of r1 end");
        let first = first.unwrap_err().to_string();
        assert!(second.is_err(), "{code}");
        if code == "capacity_exceeded" {
            assert_retry_the_same_request(&first, "r1");
        }
        let recovered = acquire()
            .await
            .unwrap_or_else(|error| panic!("{code} after {first}: {error}"));
        assert_eq!(
            recovered.payload["allocation"]["allocation_ref"], "allocation-1",
            "{code}"
        );
        let acquires = service.acquires.lock().unwrap();
        assert_eq!(acquires.len(), 3, "{code}");
        assert!(
            acquires.iter().all(|sent| sent["class_id"] == "big"
                && sent["region"] == "north"
                && sent["request_id"] == acquires[0]["request_id"]),
            "{code}"
        );
        assert_eq!(
            state
                .owned
                .durable_state_store
                .acquire_choice(&agent, "r1", now())
                .unwrap()
                .unwrap()
                .state,
            AcquireChoiceState::Accepted {
                allocation_ref: "allocation-1".into()
            }
        );
    }
}

/// The capability answers for one try that waits right before its acquire is sent: its own
/// capability call answers, the one right before the acquire waits for `release`.
fn hold_before_send(service: &Service) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
    let arrived = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    service.capability_failures.lock().unwrap().extend([
        CapabilityAnswer::Answer,
        CapabilityAnswer::Hold {
            arrived: arrived.clone(),
            release: release.clone(),
        },
    ]);
    (arrived, release)
}

/// A try that chose its option but has not been sent yet (its capability call or the owner's
/// decision still runs) can allocate under its request_id after another try of it was refused.
/// A refusal that does not close the request sends the caller back to it; the caller follows that
/// while the first try still waits, and ends with one machine.
#[tokio::test]
async fn a_refusal_while_another_try_waits_to_be_sent_sends_the_caller_back_to_the_same_request() {
    let service = service(two_in_stock(), &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let acquire = |request_id: &str| {
        state.machine_tool(&token, "chariox.machines.acquire", acquire_args(request_id))
    };
    let (arrived, release) = hold_before_send(&service);
    service
        .answers
        .lock()
        .unwrap()
        .push_back(Answer::Refuse("429 Too Many Requests", "capacity_exceeded"));
    let interleaving = async {
        tokio::join!(acquire("r1"), async {
            arrived.notified().await;
            let refused = acquire("r1").await.unwrap_err().to_string();
            assert_retry_the_same_request(&refused, "r1");
            // The caller follows the guidance while the first try still waits to be sent.
            let retried = acquire("r1").await;
            release.notify_one();
            retried
        })
    };
    let (waited, retried) = tokio::time::timeout(std::time::Duration::from_secs(60), interleaving)
        .await
        .expect("every try of r1 ends");
    let (waited, retried) = (waited.unwrap(), retried.unwrap());
    assert_eq!(
        retried.payload["allocation"]["allocation_ref"],
        "allocation-1"
    );
    assert_eq!(
        waited.payload["allocation"]["allocation_ref"], "allocation-1",
        "the waiting try replays the one machine"
    );
    let acquires = service.acquires.lock().unwrap();
    assert_eq!(acquires.len(), 3);
    assert!(acquires
        .iter()
        .all(|sent| sent["request_id"] == acquires[0]["request_id"]));
}

/// The same interleaving when the service closes the refused request: the caller follows the
/// closed refusal to a new request_id while the first try still waits, and the first try, sent
/// last, is refused as closed. The caller's new machine is the only one.
#[tokio::test]
async fn a_closed_refusal_while_another_try_waits_to_be_sent_leaves_one_machine() {
    let service = service(two_in_stock(), &["small"]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let acquire =
        |args: serde_json::Value| state.machine_tool(&token, "chariox.machines.acquire", args);
    let (arrived, release) = hold_before_send(&service);
    let interleaving = async {
        tokio::join!(acquire(acquire_args("r1")), async {
            arrived.notified().await;
            let refused = acquire(acquire_args("r1")).await.unwrap_err().to_string();
            assert!(
                refused.contains("small in north is out of stock"),
                "{refused}"
            );
            assert_closed(&refused, "r1");
            // The caller follows the guidance while the first try of r1 still waits to be sent.
            let other =
                acquire(serde_json::json!({"request_id":"r2","class_id":"big","region":"south"}))
                    .await;
            release.notify_one();
            other
        })
    };
    let (waited, other) = tokio::time::timeout(std::time::Duration::from_secs(60), interleaving)
        .await
        .expect("every try ends");
    let other = other.unwrap();
    assert_eq!(
        other.payload["allocation"]["allocation_ref"],
        "allocation-1"
    );
    let waited = waited.unwrap_err().to_string();
    assert_closed(&waited, "r1");
    let acquires = service.acquires.lock().unwrap();
    let sent: Vec<_> = acquires
        .iter()
        .map(|sent| sent["class_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        sent,
        ["small", "big", "small"],
        "the waiting try is sent last"
    );
    assert_eq!(acquires[2]["request_id"], acquires[0]["request_id"]);
}

#[tokio::test]
async fn an_accepted_request_keeps_its_option_after_a_later_refusal() {
    let service = service(two_in_stock(), &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let acquire = || state.machine_tool(&token, "chariox.machines.acquire", acquire_args("r1"));
    acquire().await.unwrap();
    service
        .answers
        .lock()
        .unwrap()
        .push_back(Answer::Refuse("429 Too Many Requests", "capacity_exceeded"));
    service.offers.lock().unwrap()[0].available = false;
    let refused = acquire().await.unwrap_err().to_string();
    assert_retry_the_same_request(&refused, "r1");
    let retried = acquire().await.unwrap();
    assert_eq!(
        retried.payload["allocation"]["allocation_ref"],
        "allocation-1"
    );
    assert_eq!(service.acquires.lock().unwrap()[2]["class_id"], "small");
}

#[tokio::test]
async fn concurrent_tries_of_one_request_send_one_option() {
    let service = service(two_in_stock(), &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let acquire = || state.machine_tool(&token, "chariox.machines.acquire", acquire_args("r1"));
    let (first, second) = tokio::join!(acquire(), acquire());
    assert_eq!(
        first.unwrap().payload["allocation"],
        second.unwrap().payload["allocation"]
    );
    let acquires = service.acquires.lock().unwrap();
    assert_eq!(acquires.len(), 2);
    assert_eq!(acquires[0], acquires[1]);
}

#[tokio::test]
async fn a_try_that_loses_the_choice_sends_the_winners_option() {
    let service = service(two_in_stock(), &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    // A concurrent try of r1 chose "big" while "small" was out of stock.
    assert!(state
        .owned
        .durable_state_store
        .write_acquire_choice(
            &agent_of(&state, &token),
            "r1",
            crate::durable_state::acquire_choices::AcquireChoiceWrite::Choose {
                logins: Vec::new(),
                option: AcquireOption::Named {
                    class_id: "big".into(),
                    region: Some("south".into()),
                },
            },
            now(),
        )
        .unwrap());
    let result = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id":"r1"}),
        )
        .await
        .unwrap();
    assert_eq!(result.payload["option"]["class_id"], "big");
    assert_eq!(service.acquires.lock().unwrap()[0]["region"], "south");
}

#[tokio::test]
async fn a_named_option_that_differs_from_the_one_a_request_took_is_refused_locally() {
    let service = service(two_in_stock(), &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    service
        .answers
        .lock()
        .unwrap()
        .push_back(Answer::FailAfterCommit(
            "500 Internal Server Error",
            Some("internal_error"),
        ));
    assert!(state
        .machine_tool(&token, "chariox.machines.acquire", acquire_args("r1"))
        .await
        .is_err());
    let error = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id":"r1","class_id":"big","region":"south"}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("request_id r1 already asked for small in north"),
        "{error}"
    );
    assert!(
        error.contains("Use a new request_id only when the service closes this one"),
        "{error}"
    );
    assert!(!error.contains("machines list"), "{error}");
    assert_eq!(service.acquires.lock().unwrap().len(), 1);
    let named_same = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id":"r1","class_id":"small"}),
        )
        .await
        .unwrap();
    assert_eq!(
        named_same.payload["allocation"]["allocation_ref"],
        "allocation-1"
    );
}

#[tokio::test]
async fn a_failure_before_the_acquire_is_sent_keeps_the_option_and_recovers_with_no_stock() {
    let service = service(two_in_stock(), &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let agent = agent_of(&state, &token);
    // Even a code that refuses an acquire says nothing about the request when the capability
    // call before it fails.
    let failures = [
        ("429 Too Many Requests", "rate_limited"),
        ("400 Bad Request", "invalid_request"),
    ];
    for (index, failure) in failures.into_iter().enumerate() {
        let request_id = format!("r{index}");
        *service.offers.lock().unwrap() = two_in_stock();
        service
            .answers
            .lock()
            .unwrap()
            .push_back(Answer::LoseResponse);
        let acquire = || {
            state.machine_tool(
                &token,
                "chariox.machines.acquire",
                acquire_args(&request_id),
            )
        };
        assert!(acquire().await.is_err());
        let sent = service.acquires.lock().unwrap().len();
        // The tool's own capability call answers; the one before the acquire fails.
        service.capability_failures.lock().unwrap().extend([
            CapabilityAnswer::Answer,
            CapabilityAnswer::Fail(failure.0, failure.1),
        ]);
        let error = acquire().await.unwrap_err().to_string();
        assert!(error.contains("this try was not sent"), "{error}");
        assert_eq!(service.acquires.lock().unwrap().len(), sent);
        assert_eq!(
            state
                .owned
                .durable_state_store
                .acquire_choice(&agent, &request_id, now())
                .unwrap()
                .map(|choice| choice.state),
            Some(AcquireChoiceState::Pending),
            "{failure:?}"
        );
        for offer in service.offers.lock().unwrap().iter_mut() {
            offer.available = false;
        }
        let recovered = acquire().await.unwrap();
        assert_eq!(
            recovered.payload["allocation"]["allocation_ref"],
            format!("allocation-{}", index + 1),
            "{failure:?}"
        );
        let acquires = service.acquires.lock().unwrap();
        let (first, last) = (&acquires[sent - 1], acquires.last().unwrap());
        assert_eq!(
            (&last["class_id"], &last["region"]),
            (&first["class_id"], &first["region"])
        );
    }
}

#[tokio::test]
async fn an_accepted_default_request_replays_the_default_after_options_appear() {
    let service = service(vec![], &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let agent = agent_of(&state, &token);
    let acquire = || {
        state.machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id":"r1"}),
        )
    };
    service
        .answers
        .lock()
        .unwrap()
        .push_back(Answer::LoseResponse);
    assert!(acquire().await.is_err());
    assert_eq!(
        state
            .owned
            .durable_state_store
            .acquire_choice(&agent, "r1", now())
            .unwrap()
            .map(|choice| choice.option),
        Some(AcquireOption::ServiceDefault)
    );
    // The service now lists options, all sold out, and then one in stock: the retries still ask
    // for the default the first try took.
    *service.offers.lock().unwrap() = vec![option("small", "north", false)];
    let recovered = acquire().await.unwrap();
    assert_eq!(
        recovered.payload["allocation"]["allocation_ref"],
        "allocation-1"
    );
    service.offers.lock().unwrap()[0].available = true;
    let replayed = acquire().await.unwrap();
    assert_eq!(
        replayed.payload["allocation"]["allocation_ref"],
        "allocation-1"
    );
    let acquires = service.acquires.lock().unwrap();
    assert_eq!(acquires.len(), 3);
    assert!(acquires
        .iter()
        .all(|acquire| acquire["class_id"].is_null() && acquire["region"].is_null()));
}

const WINDOW_MS: u64 = crate::durable_state::FINISHED_RETENTION_MS;

#[tokio::test]
async fn a_retry_inside_the_replay_window_keeps_its_option_and_one_after_it_chooses_again() {
    let service = service(two_in_stock(), &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let agent = agent_of(&state, &token);
    choose_big(&state, &agent, "inside", now() - WINDOW_MS + 60_000);
    choose_big(&state, &agent, "after", now() - WINDOW_MS - 1);
    // Inside the window the request keeps the option its row holds; after it, the row is gone and
    // the caller names its machine anew.
    for args in [
        serde_json::json!({"request_id":"inside"}),
        acquire_args("after"),
    ] {
        state
            .machine_tool(&token, "chariox.machines.acquire", args)
            .await
            .unwrap();
    }
    let acquires = service.acquires.lock().unwrap();
    assert_eq!(acquires[0]["class_id"], "big");
    assert_eq!(acquires[1]["class_id"], "small");
}

#[tokio::test]
async fn a_settled_acquisition_removes_the_rows_past_their_window() {
    let service = service(two_in_stock(), &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let agent = agent_of(&state, &token);
    let old = now() - WINDOW_MS - 1;
    choose_big(&state, &agent, "old", old);
    let store = &state.owned.durable_state_store;
    // Read with a clock from before the row aged out: the row is still there.
    assert!(store.acquire_choice(&agent, "old", old).unwrap().is_some());
    state
        .machine_tool(&token, "chariox.machines.acquire", acquire_args("r1"))
        .await
        .unwrap();
    assert!(store.acquire_choice(&agent, "old", old).unwrap().is_none());
    assert!(store.acquire_choice(&agent, "r1", now()).unwrap().is_some());
}

#[tokio::test]
async fn a_closed_refusal_keeps_the_request_for_a_new_window() {
    let service = service(
        vec![option("big", "south", true), option("small", "north", true)],
        &["big"],
    )
    .await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let agent = agent_of(&state, &token);
    choose_big(&state, &agent, "r1", now() - WINDOW_MS + 60_000);
    let error = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id":"r1"}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert_closed(&error, "r1");
    // Two minutes on, the first write's window has ended; the closed refusal's has not.
    assert!(state
        .owned
        .durable_state_store
        .acquire_choice(&agent, "r1", now() + 120_000)
        .unwrap()
        .is_some());
}

/// The service accepts a try, and before its success is recorded another write sweeps the row,
/// either a fresh one the sweep reaches because the clock has moved a whole window on, or one a
/// retry read just before its window ended. The agent still gets the machine, and the row records it.
#[tokio::test]
async fn a_success_whose_row_is_swept_while_the_try_waits_is_still_recorded() {
    for near_expiry in [false, true] {
        let service = service(two_in_stock(), &[]).await;
        let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
        let agent = agent_of(&state, &token);
        let store = &state.owned.durable_state_store;
        if near_expiry {
            choose_big(&state, &agent, "r1", now() - WINDOW_MS + 60_000);
        }
        let (arrived, release) = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        service
            .answers
            .lock()
            .unwrap()
            .push_back(Answer::AcceptLater {
                arrived: arrived.clone(),
                release: release.clone(),
            });
        let interleaving = async {
            tokio::join!(
                // A retry keeps the option its row holds; a first try names its machine.
                state.machine_tool(
                    &token,
                    "chariox.machines.acquire",
                    if near_expiry {
                        serde_json::json!({"request_id":"r1"})
                    } else {
                        acquire_args("r1")
                    },
                ),
                async {
                    arrived.notified().await;
                    // Another agent's write a window on removes every row past its window.
                    choose_big(&state, "other-agent", "r9", now() + WINDOW_MS + 1);
                    assert!(
                        store
                            .acquire_choice(&agent, "r1", now() + WINDOW_MS + 2)
                            .unwrap()
                            .is_none(),
                        "the sweep removed the row"
                    );
                    release.notify_one();
                }
            )
            .0
        };
        let accepted = tokio::time::timeout(std::time::Duration::from_secs(60), interleaving)
            .await
            .expect("the acquire ends")
            .unwrap_or_else(|error| panic!("near_expiry {near_expiry}: {error}"));
        assert_eq!(
            accepted.payload["allocation"]["allocation_ref"], "allocation-1",
            "near_expiry {near_expiry}"
        );
        assert_eq!(
            store
                .acquire_choice(&agent, "r1", now())
                .unwrap()
                .map(|choice| choice.state),
            Some(AcquireChoiceState::Accepted {
                allocation_ref: "allocation-1".into()
            }),
            "near_expiry {near_expiry}"
        );
    }
}

/// Row 257: in a Room of many agents, the owner's card (in the Room and in `chariox interaction list`) names the agent
/// that asks for a machine and the purpose it gave.
async fn owner_card_title(args: serde_json::Value) -> (String, String, String) {
    let service = service(vec![option("small", "north", true)], &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let mut config = state.owned.config_projection.snapshot();
    config.user_config.agents.offload_without_asking = None;
    state.owned.config_projection.update(config);
    let session = state
        .owned
        .session_store
        .list_sessions()
        .into_iter()
        .next()
        .unwrap();
    let owner = session.owner_user_id().to_owned();
    let agent = state
        .owned
        .agent_store
        .list_agents()
        .into_iter()
        .find(|agent| agent.session_id() == session.id())
        .unwrap();
    let name = agent.alias().unwrap_or(agent.agent_ref()).to_owned();
    let asking = {
        let state = state.clone();
        tokio::spawn(async move {
            state
                .machine_tool(&token, "chariox.machines.acquire", args)
                .await
        })
    };
    let mut card = None;
    for _ in 0..500 {
        card = state
            .list_owner_interactions(&owner)
            .into_iter()
            .find(|card| card.interaction_id.starts_with("machine-acquisition-"));
        if card.is_some() || asking.is_finished() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let Some(card) = card else {
        let answer = if asking.is_finished() {
            format!("{:?}", asking.await.unwrap().map(|result| result.payload))
        } else {
            "still waiting".into()
        };
        panic!("no owner card; the acquire answered {answer}");
    };
    asking.abort();
    assert!(
        service.acquires.lock().unwrap().is_empty(),
        "nothing is sent before the owner answers"
    );
    (name, card.title.unwrap_or_default(), card.message)
}

#[tokio::test]
async fn the_owner_card_for_an_agents_machine_request_names_the_agent_and_its_purpose() {
    let (name, title, message) = owner_card_title(
        serde_json::json!({"request_id":"r1","class_id":"small","purpose":"Build the kernel\nfor the drill"}),
    )
    .await;
    assert_eq!(
        title,
        format!("{name} asks for a machine. Purpose: Build the kernel for the drill.")
    );
    assert!(message.starts_with("Acquire small in north"), "{message}");
}

#[tokio::test]
async fn the_owner_card_names_the_agent_that_gave_no_purpose() {
    let (name, title, _) =
        owner_card_title(serde_json::json!({"request_id":"r1","class_id":"small"})).await;
    assert_eq!(
        title,
        format!("{name} asks for a machine and gave no purpose.")
    );
}

fn listed_refs(result: &serde_json::Value) -> Vec<String> {
    result["machines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["allocation_ref"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn status_without_a_ref_lists_the_live_allocation_and_not_the_request_the_service_closed() {
    let service = service(two_in_stock(), &["big"]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let live = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id":"live","class_id":"small","region":"north"}),
        )
        .await
        .unwrap();
    let closed = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id":"closed","class_id":"big"}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert_closed(&closed, "closed");
    let listed = state
        .machine_tool(&token, "chariox.machines.status", serde_json::json!({}))
        .await
        .unwrap()
        .payload;
    assert_eq!(
        listed_refs(&listed),
        vec![live.payload["allocation"]["allocation_ref"]
            .as_str()
            .unwrap()
            .to_owned()]
    );
    let row = &listed["machines"][0];
    assert_eq!(row["class_id"], "small");
    assert_eq!(row["region"], "north");
    assert_eq!(row["state"], "ready");
    assert_eq!(row["created_at"], "2026-11-22T00:00:00Z");
    assert_eq!(listed["saved_states"], serde_json::json!([]));
}

#[tokio::test]
async fn the_list_also_shows_the_owners_other_rental_and_never_a_deleted_one() {
    let service = service(two_in_stock(), &[]).await;
    service.owner_rentals.lock().unwrap().extend([
        serde_json::json!({
            "allocation_ref":"owner-rental","name":"Cloud 29","state":"ready","revision":1,
            "since":"2026-11-21T00:00:00Z","kernel_id":null,"machine_id":null,"available_actions":["release"],
            "class_id":"big","region":"south","created_at":"2026-11-21T00:00:00Z"
        }),
        serde_json::json!({
            "allocation_ref":"gone","name":"Cloud 3","state":"deleted","revision":4,
            "since":"2026-11-20T00:00:00Z","kernel_id":null,"machine_id":null,"available_actions":[]
        }),
    ]);
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    state
        .machine_tool(&token, "chariox.machines.acquire", acquire_args("r1"))
        .await
        .unwrap();
    let listed = state
        .machine_tool(&token, "chariox.machines.status", serde_json::json!({}))
        .await
        .unwrap()
        .payload;
    let refs = listed_refs(&listed);
    assert_eq!(refs.len(), 2);
    assert!(refs.contains(&"owner-rental".to_owned()));
    assert!(!refs.contains(&"gone".to_owned()));
}

/// Review of the owner-wait PR: an agent that gave no request_id is told the one the kernel chose
/// when the card is still open, and retrying with it uses the approval, with no second card.
#[tokio::test]
async fn an_acquire_without_a_request_id_waits_names_its_id_and_the_retry_uses_the_approval() {
    let service = service(vec![option("small", "north", true)], &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let mut config = state.owned.config_projection.snapshot();
    config.user_config.agents.offload_without_asking = None;
    state.owned.config_projection.update(config);
    let session = state
        .owned
        .session_store
        .list_sessions()
        .into_iter()
        .next()
        .unwrap();
    let (room, owner) = (session.id().to_owned(), session.owner_user_id().to_owned());
    let waiting = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"class_id":"small"}),
        )
        .await
        .unwrap()
        .payload;
    assert_eq!(waiting["status"], "waiting_for_owner", "{waiting}");
    let request_id = waiting["request_id"]
        .as_str()
        .expect("the id the kernel chose");
    assert!(request_id.starts_with("machine-"), "{waiting}");
    let card = state
        .list_owner_interactions(&owner)
        .into_iter()
        .find(|card| card.interaction_id.starts_with("machine-acquisition-"))
        .expect("the owner's card is open")
        .interaction_id;
    state
        .resolve_terminal_runtime_interaction(&room, &card, "approve", None, Some(&owner))
        .await
        .unwrap();
    // The approval is recorded in the background; the retry with the same id acquires.
    let mut acquired = None;
    for _ in 0..100 {
        match state
            .machine_tool(
                &token,
                "chariox.machines.acquire",
                serde_json::json!({"request_id": request_id}),
            )
            .await
        {
            Ok(result) if result.payload["status"] != "waiting_for_owner" => {
                acquired = Some(result.payload);
                break;
            }
            _ => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
        }
    }
    let acquired = acquired.expect("the retry with the same id acquires");
    assert_eq!(
        acquired["allocation"]["allocation_ref"], "allocation-1",
        "{acquired}"
    );
    assert_eq!(service.acquires.lock().unwrap().len(), 1);
    assert!(state
        .list_owner_interactions(&owner)
        .iter()
        .all(|card| !card.interaction_id.starts_with("machine-acquisition-")));
}

#[tokio::test]
async fn repeated_machine_tool_acquire_without_request_id_reuses_open_card_and_request_id() {
    let service = service(vec![option("small", "north", true)], &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let mut config = state.owned.config_projection.snapshot();
    config.user_config.agents.offload_without_asking = None;
    state.owned.config_projection.update(config);
    let session = state
        .owned
        .session_store
        .list_sessions()
        .into_iter()
        .next()
        .unwrap();
    let (room, owner) = (session.id().to_owned(), session.owner_user_id().to_owned());

    let first = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({ "class_id": "small" }),
        )
        .await
        .unwrap()
        .payload;
    assert_eq!(first["status"], "waiting_for_owner", "{first}");
    let first_request_id = first["request_id"]
        .as_str()
        .expect("first request_id")
        .to_owned();
    assert!(first_request_id.starts_with("machine-"), "{first}");

    let card = state
        .list_owner_interactions(&owner)
        .into_iter()
        .find(|card| card.interaction_id.starts_with("machine-acquisition-"))
        .expect("first tool acquire opens one card")
        .interaction_id;

    // Repeated tool acquire without request_id reuses the open card and reports the same request_id.
    let second = tokio::time::timeout(
        Duration::from_secs(5),
        state.machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({ "class_id": "small" }),
        ),
    )
    .await
    .expect("repeated tool acquire without request_id returns waiting_for_owner")
    .unwrap()
    .payload;
    assert_eq!(second["status"], "waiting_for_owner", "{second}");
    let shared_request_id = second["request_id"]
        .as_str()
        .expect("shared request_id")
        .to_owned();
    assert_eq!(shared_request_id, first_request_id, "{second}");
    assert!(
        second["message"]
            .as_str()
            .is_some_and(|msg| msg.contains(&card)),
        "expected card id {card} in {second}"
    );
    let open_cards: Vec<_> = state
        .list_owner_interactions(&owner)
        .into_iter()
        .filter(|c| c.interaction_id.starts_with("machine-acquisition-"))
        .map(|c| c.interaction_id)
        .collect();
    assert_eq!(open_cards, vec![card.clone()]);

    state
        .resolve_terminal_runtime_interaction(&room, &card, "approve", None, Some(&owner))
        .await
        .unwrap();
    // The approval is recorded in the background; retrying with the shared request_id acquires once.
    let mut acquired = None;
    for _ in 0..100 {
        match state
            .machine_tool(
                &token,
                "chariox.machines.acquire",
                serde_json::json!({ "request_id": shared_request_id }),
            )
            .await
        {
            Ok(result) if result.payload["status"] != "waiting_for_owner" => {
                acquired = Some(result.payload);
                break;
            }
            _ => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
    let acquired = acquired.expect("retry with shared request_id acquires");
    assert_eq!(
        acquired["allocation"]["allocation_ref"], "allocation-1",
        "{acquired}"
    );
    // Retrying again with the shared_request_id replays the exact same service request_id.
    let replayed = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({ "request_id": shared_request_id }),
        )
        .await
        .unwrap()
        .payload;
    assert_eq!(
        replayed["allocation"]["allocation_ref"], "allocation-1",
        "{replayed}"
    );
    let acquires = service.acquires.lock().unwrap();
    assert_eq!(acquires.len(), 2, "{acquires:?}");
    assert_eq!(
        acquires[0]["request_id"], acquires[1]["request_id"],
        "retry with the shared request_id must replay the same service request_id"
    );
    assert!(state
        .list_owner_interactions(&owner)
        .iter()
        .all(|c| !c.interaction_id.starts_with("machine-acquisition-")));
}

#[tokio::test]
async fn status_and_release_preserve_billed_cost_for_running_and_released_allocations() {
    let service = service(two_in_stock(), &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let acquired = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id": "billed-1", "class_id": "small", "region": "north"}),
        )
        .await
        .unwrap();
    let allocation_ref = acquired.payload["allocation"]["allocation_ref"]
        .as_str()
        .unwrap()
        .to_owned();

    let running_cost = serde_json::json!({
        "amount_micros": 120_000,
        "currency": "EUR",
        "measurement": "provider",
        "final": false,
    });
    *service.billed_cost.lock().unwrap() = Some(running_cost.clone());

    let running_status = state
        .machine_tool(
            &token,
            "chariox.machines.status",
            serde_json::json!({"allocation_ref": allocation_ref}),
        )
        .await
        .unwrap()
        .payload;
    assert_eq!(running_status["state"], "reconnecting");
    assert_eq!(running_status["billed_cost"], running_cost);

    let listed = state
        .machine_tool(&token, "chariox.machines.status", serde_json::json!({}))
        .await
        .unwrap()
        .payload;
    assert_eq!(listed["machines"][0]["state"], "ready");
    assert_eq!(listed["machines"][0]["billed_cost"], running_cost);

    let final_cost = serde_json::json!({
        "amount_micros": 345_000,
        "currency": "EUR",
        "measurement": "provider",
        "final": true,
    });
    *service.billed_cost.lock().unwrap() = Some(final_cost.clone());

    let released = state
        .machine_tool(
            &token,
            "chariox.machines.release",
            serde_json::json!({"allocation_ref": allocation_ref}),
        )
        .await
        .unwrap()
        .payload;
    assert_eq!(released["state"], "deleted");
    assert_eq!(released["billed_cost"], final_cost);

    let released_status = state
        .machine_tool(
            &token,
            "chariox.machines.status",
            serde_json::json!({"allocation_ref": allocation_ref}),
        )
        .await
        .unwrap()
        .payload;
    assert_eq!(released_status["state"], "deleted");
    assert_eq!(released_status["billed_cost"], final_cost);
}

#[tokio::test]
async fn status_by_request_id_tracks_unknown_allocated_closed_and_skips_service() {
    let service = service(
        vec![
            option("small", "north", true),
            option("sold-out", "north", true),
        ],
        &["sold-out"],
    )
    .await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;

    // Unknown lookup resolves locally even when the connected service fails capabilities.
    service
        .capability_failures
        .lock()
        .unwrap()
        .push_back(CapabilityAnswer::Fail(
            "503 Service Unavailable",
            "unavailable",
        ));
    let unknown = state
        .machine_tool(
            &token,
            "chariox.machines.status",
            serde_json::json!({"request_id": "missing-req-1"}),
        )
        .await
        .unwrap()
        .payload;
    assert_eq!(unknown["status"], "unknown", "{unknown}");
    assert_eq!(unknown["request_id"], "missing-req-1");
    assert!(unknown.get("allocation_ref").is_none());
    // The queued capability failure was untouched because status { request_id } did not call Cloud.
    assert_eq!(service.capability_failures.lock().unwrap().len(), 1);
    service.capability_failures.lock().unwrap().clear();

    // Passing both allocation_ref and request_id, or blank request_id, is refused locally.
    let both_err = state
        .machine_tool(
            &token,
            "chariox.machines.status",
            serde_json::json!({"allocation_ref": "alloc-1", "request_id": "missing-req-1"}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(both_err.contains("not both"), "{both_err}");
    let blank_err = state
        .machine_tool(
            &token,
            "chariox.machines.status",
            serde_json::json!({"request_id": "   "}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(blank_err.contains("cannot be empty"), "{blank_err}");

    // Accepted request reports allocated with allocation_ref, class_id, region without calling Cloud.
    let acquired = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id": "req-alloc-1", "class_id": "small", "region": "north"}),
        )
        .await
        .unwrap()
        .payload;
    let alloc_ref = acquired["allocation"]["allocation_ref"]
        .as_str()
        .unwrap()
        .to_owned();
    service
        .capability_failures
        .lock()
        .unwrap()
        .push_back(CapabilityAnswer::Fail(
            "503 Service Unavailable",
            "unavailable",
        ));
    let allocated = state
        .machine_tool(
            &token,
            "chariox.machines.status",
            serde_json::json!({"request_id": "req-alloc-1"}),
        )
        .await
        .unwrap()
        .payload;
    assert_eq!(allocated["status"], "allocated", "{allocated}");
    assert_eq!(allocated["request_id"], "req-alloc-1");
    assert_eq!(allocated["allocation_ref"], alloc_ref);
    assert_eq!(allocated["class_id"], "small");
    assert_eq!(allocated["region"], "north");
    assert_eq!(service.capability_failures.lock().unwrap().len(), 1);
    service.capability_failures.lock().unwrap().clear();

    // Caller isolation: a different caller key never sees this agent's request_id.
    let other_status = state
        .machine_acquire(
            "other-agent",
            MachineAcquisitionRequest::Status {
                allocation_ref: None,
                request_id: Some("req-alloc-1".into()),
            },
            None,
            |_, _| async { panic!("status by request_id must not call plane") },
        )
        .await
        .unwrap();
    assert!(matches!(
        other_status,
        MachineAcquisitionResult::RequestStatus(status)
            if status.status == crate::local::MachineAcquisitionRequestState::Unknown
                && status.allocation_ref.is_none()
    ));

    // A request closed by the service reports closed locally with its chosen option.
    assert!(state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id": "req-closed-1", "class_id": "sold-out", "region": "north"}),
        )
        .await
        .is_err());
    let closed = state
        .machine_tool(
            &token,
            "chariox.machines.status",
            serde_json::json!({"request_id": "req-closed-1"}),
        )
        .await
        .unwrap()
        .payload;
    assert_eq!(closed["status"], "closed", "{closed}");
    assert_eq!(closed["request_id"], "req-closed-1");
    assert_eq!(closed["class_id"], "sold-out");
    assert_eq!(closed["region"], "north");
    assert!(closed.get("allocation_ref").is_none());
}

#[tokio::test]
async fn status_by_request_id_reports_waiting_approved_denied_and_timed_out() {
    let service = service(vec![option("small", "north", true)], &[]).await;
    let (state, token, _workspace) = agent_kernel(service.api_url.clone()).await;
    let mut config = state.owned.config_projection.snapshot();
    config.user_config.agents.offload_without_asking = None;
    state.owned.config_projection.update(config);
    let session = state
        .owned
        .session_store
        .list_sessions()
        .into_iter()
        .next()
        .unwrap();
    let (room, owner) = (session.id().to_owned(), session.owner_user_id().to_owned());

    // 1) Open card -> waiting_for_owner -> owner approves -> approved -> retry -> allocated.
    let waiting_acquire = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id": "card-approve", "class_id": "small", "region": "north"}),
        )
        .await
        .unwrap()
        .payload;
    assert_eq!(
        waiting_acquire["status"], "waiting_for_owner",
        "{waiting_acquire}"
    );
    let card_approve = state
        .list_owner_interactions(&owner)
        .into_iter()
        .find(|card| card.interaction_id.starts_with("machine-acquisition-"))
        .expect("approval card open")
        .interaction_id;
    let waiting_status = state
        .machine_tool(
            &token,
            "chariox.machines.status",
            serde_json::json!({"request_id": "card-approve"}),
        )
        .await
        .unwrap()
        .payload;
    assert_eq!(
        waiting_status["status"], "waiting_for_owner",
        "{waiting_status}"
    );
    assert_eq!(waiting_status["interaction_id"], card_approve);
    assert_eq!(waiting_status["class_id"], "small");
    assert_eq!(waiting_status["region"], "north");

    state
        .resolve_terminal_runtime_interaction(&room, &card_approve, "approve", None, Some(&owner))
        .await
        .unwrap();
    let mut approved_status = None;
    for _ in 0..100 {
        let payload = state
            .machine_tool(
                &token,
                "chariox.machines.status",
                serde_json::json!({"request_id": "card-approve"}),
            )
            .await
            .unwrap()
            .payload;
        if payload["status"] == "approved" {
            approved_status = Some(payload);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let approved_status = approved_status.expect("status transitions to approved");
    assert_eq!(approved_status["request_id"], "card-approve");
    assert_eq!(approved_status["class_id"], "small");

    // 2) Owner denies card -> denied.
    let waiting_deny = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id": "card-deny", "class_id": "small", "region": "north"}),
        )
        .await
        .unwrap()
        .payload;
    assert_eq!(
        waiting_deny["status"], "waiting_for_owner",
        "{waiting_deny}"
    );
    let card_deny = state
        .list_owner_interactions(&owner)
        .into_iter()
        .find(|card| card.interaction_id.starts_with("machine-acquisition-"))
        .expect("deny card open")
        .interaction_id;
    state
        .resolve_terminal_runtime_interaction(&room, &card_deny, "deny", None, Some(&owner))
        .await
        .unwrap();
    let mut denied_status = None;
    for _ in 0..100 {
        let payload = state
            .machine_tool(
                &token,
                "chariox.machines.status",
                serde_json::json!({"request_id": "card-deny"}),
            )
            .await
            .unwrap()
            .payload;
        if payload["status"] == "denied" {
            denied_status = Some(payload);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(denied_status.is_some(), "status transitions to denied");

    // 3) Owner card times out -> timed_out.
    let waiting_timeout = state
        .machine_tool(
            &token,
            "chariox.machines.acquire",
            serde_json::json!({"request_id": "card-timeout", "class_id": "small", "region": "north"}),
        )
        .await
        .unwrap()
        .payload;
    assert_eq!(
        waiting_timeout["status"], "waiting_for_owner",
        "{waiting_timeout}"
    );
    let card_timeout = state
        .list_owner_interactions(&owner)
        .into_iter()
        .find(|card| card.interaction_id.starts_with("machine-acquisition-"))
        .expect("timeout card open")
        .interaction_id;
    state
        .timeout_runtime_interaction(&room, &card_timeout)
        .await
        .unwrap();
    let mut timed_out_status = None;
    for _ in 0..100 {
        let payload = state
            .machine_tool(
                &token,
                "chariox.machines.status",
                serde_json::json!({"request_id": "card-timeout"}),
            )
            .await
            .unwrap()
            .payload;
        if payload["status"] == "timed_out" {
            timed_out_status = Some(payload);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        timed_out_status.is_some(),
        "status transitions to timed_out"
    );
}

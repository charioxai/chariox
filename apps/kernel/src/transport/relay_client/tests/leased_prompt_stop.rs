//! A person's Stop ends a leased turn at home at once, whatever its worker does, and the waiting
//! message goes on.
use super::remote_agents::wait_for_home_remote_prompt_receipt;
use super::support::*;
use crate::session::PromptSubmissionOutcome;
use crate::test_support::HomeProgram;
use crate::transport::relay_peer::{LeasedPromptReceipt, LeasedPromptReceiptPhase};
use futures_util::{SinkExt, StreamExt};
use std::time::Instant;
use tokio_tungstenite::{connect_async, tungstenite::Message};

const LEASE: &str = "stop-lease";
const LEASED_AGENT: &str = "stop-leased-agent";
const STOPPED: &str = "the turn the person stops";
const WAITING: &str = "the message that waits";
/// The person sees the turn as stopped within this time.
const AT_ONCE: Duration = Duration::from_secs(1);

/// How the worker answers one kind of request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    /// As a healthy worker does.
    Yes,
    /// The request arrives and no answer ever comes back.
    Never,
    /// It cannot tell yet.
    Undecided,
    /// Its program is being replaced: the submission's answer is lost, and the receipt says that
    /// the worker refused to start the turn.
    Refused,
    /// It is short of memory and holds only the prompt's receipt, until a stop closes that.
    WaitsForMemory,
}

/// What the worker does and what it has been asked, shared with the test.
struct Worker {
    /// The first prompt's submission and receipt question.
    first_submit: Answer,
    first_receipt: Answer,
    /// The first prompt's stop; `Yes` acknowledges it and the run goes on.
    cancel: Answer,
    /// The run of the first prompt has ended at the worker.
    first_run_over: bool,
    /// Nothing is answered at all.
    away: bool,
    /// Its program was replaced and it has not restored its turns: it answers a stop with this
    /// code while its receipts still have the prompt as accepted.
    restoring: Option<&'static str>,
    /// The worker was reset: it knows neither the leased agent nor the prompt.
    reset: bool,
    /// Its program is about to be replaced: it has put its windows away and refuses the home's
    /// questions for output.
    window_away: bool,
    /// How often it refused one for that.
    window_refusals: usize,
    /// The worker's connection is gone for good.
    gone: bool,
    submitted: Vec<String>,
    cancelled: Vec<(String, String)>,
    /// A stop has arrived, answered or not.
    stop_asked: bool,
    /// The ended first turn's last output and completion, not collected yet: only they tell that
    /// it is over, and the worker would tie them to the prompt it gets next.
    rest: bool,
    /// The home was sent that rest. As the real one, the worker keeps it under its number, apart
    /// from what it says next, and repeats it to a question that does not name the number.
    rest_sent: bool,
    /// The first turn is over and left a command running, which writes on. Only a stop that names
    /// its run ends it.
    command_runs: bool,
    /// A healthy worker: the stop ends the run at once.
    ends_at_stop: bool,
    /// The answer with the first turn's completion is on its way and does not arrive yet.
    holds_completion: bool,
    /// Its receipt of the first prompt never says that the turn is over.
    receipt_stays_active: bool,
    /// The answer to the first prompt's receipt question is on its way and does not arrive yet.
    holds_receipt: bool,
    /// The home has asked for that receipt.
    receipt_asked: bool,
    /// The first turn ended because its provider stopped answering.
    provider_went_quiet: bool,
    /// The home's Room and agent.
    home: (String, String),
    /// A later prompt arrived while the first one's run still worked or its rest was not sent yet,
    /// or the rest was repeated after that prompt.
    overlapped: bool,
    /// The worker keeps this one run for every prompt.
    one_run: Option<crate::provider::RuntimeProviderRun>,
    /// The first turn ended just before the stop arrives.
    ends_before_stop: bool,
    /// What the one run has said, one projection each.
    said: Vec<Said>,
    /// How many of them the home acknowledged.
    acknowledged: u64,
    /// How many of them the home was sent.
    said_sent: usize,
    /// How many of them belong to the turns before the latest prompt.
    said_before: usize,
    /// The questions for output answered with nothing new.
    asked_in_vain: usize,
    /// It takes the question for a turn's file changes and never answers it.
    keeps_file_changes: bool,
    /// The home has asked for them.
    file_changes_asked: bool,
}

type Said = (
    Vec<crate::transport::relay_peer::RelayProjectedOutputChunk>,
    crate::transport::relay_peer::RelayProjectedCompletion,
);

fn completion_of(home_prompt_id: &str) -> crate::transport::relay_peer::RelayProjectedCompletion {
    crate::transport::relay_peer::RelayProjectedCompletion {
        model_usage: Vec::new(),
        background_notifications: Vec::new(),
        owner_cancellations_delivered: false,
        failure: None,
        message_id: format!("completion-of-{home_prompt_id}"),
        completed_at_ms: crate::session::unix_epoch_ms(),
        home_prompt_id: Some(home_prompt_id.to_string()),
        provider_termination: None,
    }
}

fn run_of(home_prompt_id: &str) -> String {
    format!("run-of-{home_prompt_id}")
}

/// The last output of the first turn with its completion, kept until it is acknowledged. After
/// that the worker still answers, with nothing in it.
fn rest_of_first_turn(
    home: &(String, String),
    home_prompt_id: &str,
    rest: bool,
    failure: Option<crate::provider::TurnOutcome>,
) -> RelayPeerResponse {
    RelayPeerResponse::LeasedRuntimeProjectionDrained {
        event: Some(
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: home.0.clone(),
                home_agent_id: home.1.clone(),
                provider_run_id: run_of(home_prompt_id),
                provider_run: None,
                prompts: Vec::new(),
                output_chunks: rest
                    .then(|| crate::transport::relay_peer::RelayProjectedOutputChunk {
                        kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                        merge_key: None,
                        bytes: b"late answer of the stopped turn".to_vec(),
                    })
                    .into_iter()
                    .collect(),
                notices: Vec::new(),
                completions: rest
                    .then(|| crate::transport::relay_peer::RelayProjectedCompletion {
                        model_usage: Vec::new(),
                        background_notifications: Vec::new(),
                        owner_cancellations_delivered: false,
                        failure,
                        message_id: "late-completion".to_string(),
                        completed_at_ms: 1,
                        home_prompt_id: Some(home_prompt_id.to_string()),
                        provider_termination: None,
                    })
                    .into_iter()
                    .collect(),
            },
        ),
        projection_sequence: Some(1),
    }
}

fn worker_item(
    prompt: &str,
    status: crate::session::PromptStatus,
) -> crate::session::PromptQueueItem {
    crate::session::PromptQueueItem::new(
        "worker-prompt",
        "worker-attachment",
        LEASED_AGENT,
        prompt,
        status,
    )
}

impl Worker {
    fn run_name(&self, home_prompt_id: &str) -> String {
        self.one_run
            .as_ref()
            .map_or_else(|| run_of(home_prompt_id), |run| run.id().to_string())
    }

    /// The one run ends its first turn and lives on.
    fn end_first_turn_of_one_run(&mut self) {
        self.first_run_over = true;
        self.said.push((
            vec![crate::transport::relay_peer::RelayProjectedOutputChunk {
                kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                merge_key: None,
                bytes: b"late answer of the stopped turn".to_vec(),
            }],
            completion_of(&self.submitted[0]),
        ));
    }

    /// The one run ends the turn of `home_prompt_id` while a command it started still works.
    fn end_turn_with_a_background_command(&mut self, home_prompt_id: &str) {
        let shapes: serde_json::Value = serde_json::from_str(include_str!(
            "../../../local/api/tests/protocol_shapes/provider-tool-background-lifecycle.json"
        ))
        .unwrap();
        let launched = &shapes["claude_background_launched"];
        self.said.push((
            vec![crate::transport::relay_peer::RelayProjectedOutputChunk {
                kind: crate::terminal::TerminalOutputKind::ProviderTool,
                merge_key: launched["id"].as_str().map(str::to_string),
                bytes: serde_json::to_vec(launched).unwrap(),
            }],
            completion_of(home_prompt_id),
        ));
        self.asked_in_vain = 0;
    }

    /// What the one run said after `acknowledged`; with nothing new, its state alone.
    fn drain_one_run(
        &mut self,
        run: crate::provider::RuntimeProviderRun,
        acknowledged: u64,
    ) -> RelayPeerResponse {
        self.acknowledged = self.acknowledged.max(acknowledged);
        let next = self.acknowledged as usize;
        let said = self.said.get(next).cloned();
        if said.is_some() {
            self.overlapped |= next < self.said_before;
            self.said_sent = self.said_sent.max(next + 1);
        }
        self.asked_in_vain += usize::from(said.is_none());
        let projection_sequence = said.is_some().then_some(self.acknowledged + 1);
        let (output_chunks, completion) = said.unzip();
        RelayPeerResponse::LeasedRuntimeProjectionDrained {
            event: Some(
                crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                    home_session_id: self.home.0.clone(),
                    home_agent_id: self.home.1.clone(),
                    provider_run_id: run.id().to_string(),
                    provider_run: Some(run),
                    prompts: Vec::new(),
                    output_chunks: output_chunks.unwrap_or_default(),
                    notices: Vec::new(),
                    completions: completion.into_iter().collect(),
                },
            ),
            projection_sequence,
        }
    }

    /// The worker's answer; `None` leaves the home without one.
    fn answer(
        &mut self,
        request: RelayPeerRequest,
    ) -> Option<Result<RelayPeerResponse, chariox_relay::protocol::RelayError>> {
        let answer = match request {
            RelayPeerRequest::SubmitLeasedPrompt {
                prompt,
                git_context,
                ..
            } => {
                let home_prompt_id = git_context
                    .expect("a prompt names its home turn")
                    .home_prompt_id;
                if self.away {
                    return None;
                }
                if self.first_submit == Answer::Refused
                    && self
                        .submitted
                        .first()
                        .is_none_or(|first| *first == home_prompt_id)
                {
                    self.submitted.push(home_prompt_id);
                    return Some(Err(chariox_relay::protocol::RelayError {
                        code: "target_disconnected".to_string(),
                        message: "target daemon disconnected from relay".to_string(),
                        retryable: true,
                    }));
                }
                let first = self.submitted.is_empty();
                self.overlapped |= !first
                    && (!self.first_run_over
                        || self.command_runs
                        || (self.rest && !self.rest_sent)
                        || self.said_sent < self.said.len());
                self.said_before = self.said.len();
                self.submitted.push(home_prompt_id.clone());
                if first && self.first_submit == Answer::Never {
                    return None;
                }
                Ok(RelayPeerResponse::LeasedPromptSubmitted {
                    provider_run_id: self.run_name(&home_prompt_id),
                    outcome: PromptSubmissionOutcome::Started {
                        prompt: worker_item(&prompt, crate::session::PromptStatus::Running),
                    },
                })
            }
            RelayPeerRequest::ReconcileLeasedPromptReceipt { home_prompt_id, .. } => {
                let first = self.submitted.first() == Some(&home_prompt_id);
                if self.away || (first && self.first_receipt == Answer::Never) {
                    return None;
                }
                if self.reset {
                    return Some(Err(chariox_relay::protocol::RelayError {
                        code: "request_failed".to_string(),
                        message: "the worker retained no execution lease".to_string(),
                        retryable: false,
                    }));
                }
                self.receipt_asked |= first;
                if first && self.first_receipt == Answer::Refused {
                    return Some(Ok(RelayPeerResponse::LeasedPromptReceiptQueried {
                        receipt: Some(LeasedPromptReceipt {
                            worker_provider_run_id: String::new(),
                            home_prompt_id,
                            phase: LeasedPromptReceiptPhase::AdmissionRejected(
                                crate::transport::relay_peer::LeasedPromptRejection::Other,
                            ),
                            target_home_prompt_id: None,
                            execution_lease_id: Some(LEASE.to_string()),
                        }),
                    }));
                }
                if first && self.first_receipt == Answer::WaitsForMemory {
                    return Some(Ok(RelayPeerResponse::LeasedPromptReceiptQueried {
                        receipt: Some(LeasedPromptReceipt {
                            worker_provider_run_id: String::new(),
                            home_prompt_id,
                            phase: if self.first_run_over {
                                LeasedPromptReceiptPhase::AdmissionRejected(
                                    crate::transport::relay_peer::LeasedPromptRejection::NotReceived,
                                )
                            } else {
                                LeasedPromptReceiptPhase::WaitingForMemory
                            },
                            target_home_prompt_id: None,
                            execution_lease_id: Some(LEASE.to_string()),
                        }),
                    }));
                }
                if first && self.first_receipt == Answer::Undecided {
                    return Some(Ok(RelayPeerResponse::LeasedPromptReceiptQueried {
                        receipt: None,
                    }));
                }
                Ok(RelayPeerResponse::LeasedPromptReceiptQueried {
                    receipt: Some(LeasedPromptReceipt {
                        worker_provider_run_id: self.run_name(&home_prompt_id),
                        home_prompt_id,
                        phase: if first
                            && self.first_run_over
                            && !self.rest
                            && !self.receipt_stays_active
                        {
                            LeasedPromptReceiptPhase::Completed
                        } else {
                            LeasedPromptReceiptPhase::Active
                        },
                        target_home_prompt_id: None,
                        execution_lease_id: Some(LEASE.to_string()),
                    }),
                })
            }
            RelayPeerRequest::CancelLeasedPrompt {
                home_prompt_id,
                worker_provider_run_id,
                ..
            } => {
                self.stop_asked = true;
                if self.away {
                    return None;
                }
                if self.reset {
                    return Some(Err(chariox_relay::protocol::RelayError {
                        code: "leased_agent_not_found".to_string(),
                        message: "leased agent was not found".to_string(),
                        retryable: false,
                    }));
                }
                if let Some(code) = self.restoring {
                    return Some(Err(chariox_relay::protocol::RelayError {
                        code: code.to_string(),
                        message: "the turn is not restored yet".to_string(),
                        retryable: false,
                    }));
                }
                self.cancelled
                    .push((home_prompt_id.clone(), worker_provider_run_id));
                if self.cancel == Answer::Never {
                    return None;
                }
                self.first_run_over |= self.first_receipt == Answer::WaitsForMemory;
                if self.ends_before_stop && !self.first_run_over {
                    self.end_first_turn_of_one_run();
                }
                if self.command_runs {
                    if self.cancelled.last()
                        != Some(&(home_prompt_id.clone(), self.run_name(&home_prompt_id)))
                    {
                        return Some(Err(chariox_relay::protocol::RelayError {
                            code: "request_failed".to_string(),
                            message: "the run still works".to_string(),
                            retryable: false,
                        }));
                    }
                    self.command_runs = false;
                } else if self.ends_at_stop && !self.first_run_over {
                    self.first_run_over = true;
                    self.rest = true;
                } else if self.first_run_over {
                    return Some(Err(chariox_relay::protocol::RelayError {
                        code: "no_active_prompt".to_string(),
                        message: "no active prompt".to_string(),
                        retryable: false,
                    }));
                }
                Ok(RelayPeerResponse::LeasedPromptCancelled {
                    cancellation: crate::session::PromptCancellation {
                        prompt: worker_item(STOPPED, crate::session::PromptStatus::Cancelling),
                        started_next: None,
                    },
                })
            }
            RelayPeerRequest::DrainLeasedRuntimeProjection {
                acknowledged_projection_sequence,
                provider_run_id,
                ..
            } if !self.away => {
                if self.window_away {
                    self.window_refusals += 1;
                    return Some(Err(chariox_relay::protocol::RelayError {
                        code: "attachment_not_found".to_string(),
                        message: "attachment `the-home's-window` was not found".to_string(),
                        retryable: false,
                    }));
                }
                if let Some(run) = self.one_run.clone() {
                    return Some(Ok(self.drain_one_run(run, acknowledged_projection_sequence)));
                }
                self.rest &= acknowledged_projection_sequence == 0;
                self.overlapped |= self.rest && self.submitted.len() > 1;
                if self.first_run_over && provider_run_id == run_of(&self.submitted[0]) {
                    return Some(Ok(rest_of_first_turn(
                        &self.home,
                        &self.submitted[0],
                        self.rest,
                        self.provider_went_quiet.then(|| {
                            crate::provider::TurnOutcome::new(
                                crate::provider::TurnOutcomeKind::StreamEnded,
                                true,
                                "The provider stopped responding, so this request was stopped.",
                            )
                        }),
                    )));
                }
                Ok(RelayPeerResponse::LeasedRuntimeProjectionDrained {
                    event: None,
                    projection_sequence: None,
                })
            }
            RelayPeerRequest::ObserveLeasedGitAfter {
                provider_run_id, ..
            } if !self.away => {
                self.file_changes_asked = true;
                if self.keeps_file_changes {
                    return None;
                }
                Ok(RelayPeerResponse::LeasedGitObserved {
                    provider_run_id,
                    git_observations: Vec::new(),
                    workspace_live_sync_change: None,
                })
            }
            // Nothing else decides about a turn here.
            _ => return None,
        };
        Some(answer)
    }
}

fn new_router(app: &Arc<Mutex<DaemonApp>>) -> crate::runtime::router::CommandRouter {
    crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(app), 4)
}

fn attach_window(app: &mut DaemonApp, session_id: &str) -> String {
    crate::app::KernelSessionService::new(app)
        .attach(AttachRequest::new(
            session_id,
            "stop-client",
            ClientCapabilityLevel::InteractiveStructured,
        ))
        .expect("the person attaches again")
        .id()
        .to_string()
}

/// A home kernel with one agent leased from a scripted worker, joined by a real relay.
struct StopWorld {
    home: HomeProgram,
    worker: Arc<std::sync::Mutex<Worker>>,
    app: Arc<Mutex<DaemonApp>>,
    router: crate::runtime::router::CommandRouter,
    session_id: String,
    agent_id: String,
    attachment_id: String,
    commands: std::sync::atomic::AtomicUsize,
    sweeps: std::sync::atomic::AtomicU64,
    stop_worker_tx: oneshot::Sender<()>,
    worker_task: tokio::task::JoinHandle<()>,
    server_shutdown_tx: oneshot::Sender<()>,
    server_task: tokio::task::JoinHandle<()>,
}

impl StopWorld {
    async fn start(first_submit: Answer, first_receipt: Answer, cancel: Answer) -> Self {
        let server = RelayServer::new(RelayConfig {
            host: "127.0.0.1".to_string(),
            port: 0,
            shared_token: Some("stop-token".to_string()),
        });
        let listener = server
            .bind_listener()
            .await
            .expect("relay listener should bind");
        let addr = listener.local_addr().expect("relay listener address");
        let registry = server.registry();
        let (server_shutdown_tx, server_shutdown_rx) = oneshot::channel::<()>();
        let server_task = tokio::spawn(async move {
            server
                .run_listener_until(listener, async {
                    let _ = server_shutdown_rx.await;
                })
                .await
                .expect("relay server should run");
        });
        let relay_url = format!("ws://{}:{}", addr.ip(), addr.port());

        let mut worker_config = DaemonConfig::for_tests();
        worker_config.daemon_id = "stop-worker".to_string();
        worker_config.host_machine_id = "stop-worker-machine".to_string();
        let worker_key = worker_config.relay_private_key.clone();
        let (mut socket, handshake) = connect_async(&relay_url)
            .await
            .expect("worker fixture should connect to relay");
        let registration = crate::transport::relay_socket_connect::daemon_register(
            &relay_url,
            &handshake,
            chariox_relay::protocol::DaemonRegistration {
                auth_token: "stop-token".to_string(),
                daemon_id: worker_config.daemon_id.clone(),
                machine_id: worker_config.host_machine_id.clone(),
                machine_alias: Some("stop-worker-machine".to_string()),
                os_machine_name: None,
                machine_name_chosen: false,
                os_name: Some("Linux".to_string()),
                kernel_started_at_ms: crate::session::unix_epoch_ms(),
                daemon_alias: None,
                kernel_alias: Some("stop-worker".to_string()),
                public_key: worker_config.relay_public_key.clone(),
                capabilities: vec!["kernel_ws".to_string()],
                available_providers: vec!["managed-dev-stub".to_string()],
                provider_accounts: Vec::new(),
                accepting_remote_leases: true,
                leased_agent_count: 1,
                local_session_count: 0,
                local_protocol: Some(chariox_relay::protocol::MINIMUM_KERNEL_REGISTRATION_PROTOCOL),
            },
            &worker_key,
        )
        .unwrap();
        socket
            .send(Message::Text(
                serde_json::to_string(&registration)
                    .expect("worker registration should serialize")
                    .into(),
            ))
            .await
            .expect("worker registration should send");
        wait_for_daemon_registration(registry, &worker_config.daemon_id).await;

        let worker = Arc::new(std::sync::Mutex::new(Worker {
            first_submit,
            first_receipt,
            cancel,
            first_run_over: false,
            away: false,
            window_away: false,
            window_refusals: 0,
            restoring: None,
            reset: false,
            gone: false,
            submitted: Vec::new(),
            cancelled: Vec::new(),
            stop_asked: false,
            rest: false,
            rest_sent: false,
            command_runs: false,
            ends_at_stop: false,
            holds_completion: false,
            receipt_stays_active: false,
            holds_receipt: false,
            receipt_asked: false,
            provider_went_quiet: false,
            home: Default::default(),
            overlapped: false,
            one_run: None,
            ends_before_stop: false,
            said: Vec::new(),
            acknowledged: 0,
            said_sent: 0,
            said_before: 0,
            asked_in_vain: 0,
            keeps_file_changes: false,
            file_changes_asked: false,
        }));
        let (stop_worker_tx, mut stop_worker_rx) = oneshot::channel::<()>();
        let worker_task = tokio::spawn({
            let worker = Arc::clone(&worker);
            async move {
                loop {
                    let message = tokio::select! {
                        _ = &mut stop_worker_rx => break,
                        _ = async { while !worker.lock().unwrap().gone { sleep(Duration::from_millis(20)).await } } => break,
                        message = socket.next() => message,
                    };
                    let Some(Ok(message)) = message else { break };
                    let Message::Text(text) = message else {
                        continue;
                    };
                    let Ok(chariox_relay::protocol::RelayEnvelope::DaemonIncomingPeerRequest {
                        relay_request_id,
                        encrypted_request,
                        ..
                    }) = serde_json::from_str::<chariox_relay::protocol::RelayEnvelope>(&text)
                    else {
                        continue;
                    };
                    let decrypted =
                        crate::transport::relay_crypto::decrypt_payload_for_private_key(
                            &worker_key,
                            &encrypted_request,
                        )
                        .expect("worker should decrypt the request");
                    let request = serde_json::from_slice::<RelayPeerRequest>(&decrypted.plaintext)
                        .expect("peer request should decode");
                    let Some(answer) = worker.lock().unwrap().answer(request) else {
                        continue;
                    };
                    if matches!(
                        &answer,
                        Ok(RelayPeerResponse::LeasedRuntimeProjectionDrained {
                            event: Some(
                                crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                                    completions, ..
                                },
                            ),
                            ..
                        }) if !completions.is_empty()
                    ) {
                        while worker.lock().unwrap().holds_completion {
                            sleep(Duration::from_millis(5)).await;
                        }
                        worker.lock().unwrap().rest_sent = true;
                    }
                    if matches!(
                        &answer,
                        Ok(RelayPeerResponse::LeasedPromptReceiptQueried { .. })
                    ) {
                        while worker.lock().unwrap().holds_receipt {
                            sleep(Duration::from_millis(5)).await;
                        }
                    }
                    let (encrypted_response, error) = match answer {
                        Ok(response) => (
                            Some(
                                crate::transport::relay_crypto::encrypt_payload_for_peer(
                                    &worker_key,
                                    &decrypted.sender_public_key,
                                    &serde_json::to_vec(&response)
                                        .expect("worker response should serialize"),
                                )
                                .expect("worker response should encrypt"),
                            ),
                            None,
                        ),
                        Err(error) => (None, Some(error)),
                    };
                    let envelope =
                        chariox_relay::protocol::RelayEnvelope::DaemonIncomingPeerResponse {
                            relay_request_id,
                            encrypted_response,
                            error,
                        };
                    socket
                        .send(Message::Text(
                            serde_json::to_string(&envelope)
                                .expect("worker response envelope should serialize")
                                .into(),
                        ))
                        .await
                        .expect("worker response should send");
                }
            }
        });

        let mut home_config = DaemonConfig::for_tests();
        home_config.daemon_id = "stop-home".to_string();
        home_config.host_machine_id = "stop-home-machine".to_string();
        home_config.relay_url = Some(relay_url);
        home_config.relay_token = Some("stop-token".to_string());
        home_config.relay_request_timeout_ms = 2_000;
        // As in the product: the sweep that tells a worker what it is still owed runs.
        home_config.room_agent_tools = true;
        let home = HomeProgram::start();
        let app = home
            .run(async { DaemonApp::bootstrap(home_config).expect("home should bootstrap") })
            .await;
        let app = Arc::new(Mutex::new(app));
        let (session_id, agent_id, attachment_id) = {
            let mut app = app.lock().await;
            let (session, agent) = crate::app::KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new("workspace-stop", "worktree-stop"))
                .expect("home session should be created");
            let attachment = crate::app::KernelSessionService::new(&mut app)
                .attach(AttachRequest::new(
                    session.id(),
                    "stop-client",
                    ClientCapabilityLevel::InteractiveStructured,
                ))
                .expect("home attachment should be created");
            let agent = app
                .agents()
                .bind_remote_execution(
                    agent.id(),
                    crate::agent::RemoteAgentBinding {
                        worker_kernel_id: worker_config.daemon_id.clone(),
                        worker_machine_id: worker_config.host_machine_id.clone(),
                        execution_lease_id: LEASE.to_string(),
                        leased_agent_id: LEASED_AGENT.to_string(),
                        active_worker_provider_run_id: None,
                        relay_url: None,
                        relay_token: None,
                        relay_peer_protocol_version: Some(
                            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                        ),
                        worker_worktree_id: None,
                    },
                )
                .expect("home agent should bind to worker");
            // As in the product: a home that starts again still knows where its agent runs.
            app.durable_state_store()
                .append_event(
                    "agent.updated",
                    Some(agent.id().to_string()),
                    serde_json::json!({"agent": &agent, "source": "remote_agent_binding_refreshed"}),
                )
                .expect("the binding should be stored");
            (
                session.id().to_string(),
                agent.id().to_string(),
                attachment.id().to_string(),
            )
        };
        worker.lock().unwrap().home = (session_id.clone(), agent_id.clone());
        let router = home.run(async { new_router(&app) }).await;
        Self {
            home,
            worker,
            app,
            router,
            session_id,
            agent_id,
            attachment_id,
            commands: std::sync::atomic::AtomicUsize::new(0),
            sweeps: std::sync::atomic::AtomicU64::new(0),
            stop_worker_tx,
            worker_task,
            server_shutdown_tx,
            server_task,
        }
    }

    async fn dispatch(
        &self,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, crate::error::DaemonError> {
        let number = self
            .commands
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let command =
            KernelCommand::from_local_request(format!("stop-{number}"), None, None, &request);
        self.home.run(self.router.dispatch(command, request)).await
    }

    /// Sends one message and returns its prompt id.
    async fn message(&self, prompt: &str) -> String {
        let response = self
            .dispatch(LocalDaemonRequest::SubmitPrompt(
                crate::local::SubmitPromptRequest {
                    session_id: self.session_id.clone(),
                    attachment_id: self.attachment_id.clone(),
                    target_agent_id: Some(self.agent_id.clone()),
                    prompt: prompt.to_string(),
                    attachments: Vec::new(),
                },
            ))
            .await
            .expect("the message should be taken");
        match response {
            LocalDaemonResponse::PromptSubmitted {
                outcome:
                    PromptSubmissionOutcome::Started { prompt }
                    | PromptSubmissionOutcome::Queued { prompt },
                ..
            } => prompt.id().to_string(),
            other => panic!("unexpected answer to a message: {other:?}"),
        }
    }

    /// The person goes on in another window: attaching again closes the one that sent the messages.
    async fn person_takes_another_window(&mut self) {
        let mut app = self.app.lock().await;
        self.attachment_id = attach_window(&mut app, &self.session_id);
    }

    async fn press_stop(&self, prompt_id: &str) -> Result<(), crate::error::DaemonError> {
        self.dispatch(LocalDaemonRequest::CancelActivePrompt(
            crate::local::CancelActivePromptRequest {
                session_id: self.session_id.clone(),
                attachment_id: self.attachment_id.clone(),
                target_agent_id: Some(self.agent_id.clone()),
                expected_prompt_id: Some(prompt_id.to_string()),
                expected_stop_ends: None,
            },
        ))
        .await
        .map(|_| ())
    }

    /// Stop is pressed again on a turn that is over: it says so, and the next one goes on.
    async fn a_second_stop_leaves_the_waiting_message(&self, stopped: &str, waiting: &str) {
        let again = self.press_stop(stopped).await;
        assert!(
            matches!(again, Err(crate::error::DaemonError::NoActivePrompt { .. })),
            "{again:?}"
        );
        // The stopped turn is taken out first, and the next one becomes active right after it.
        let start = Instant::now();
        while self.active().await.as_deref() != Some(waiting) {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "the waiting message is not the agent's turn"
            );
            sleep(Duration::from_millis(10)).await;
        }
        assert_ne!(
            self.active_status().await,
            Some(crate::session::PromptStatus::Cancelling)
        );
    }

    /// Presses Stop on `prompt_id` and returns once the home shows the turn as over.
    async fn stop_turn(&self, prompt_id: &str) {
        let pressed = Instant::now();
        self.press_stop(prompt_id)
            .await
            .expect("Stop should be taken");
        while self.active().await.as_deref() == Some(prompt_id) {
            assert!(
                pressed.elapsed() < AT_ONCE,
                "the stopped turn is still open {:?} after Stop",
                pressed.elapsed()
            );
            sleep(Duration::from_millis(10)).await;
        }
    }

    /// Ending a turn and starting the next message are two steps: between them no turn is open.
    async fn is_next(&self, prompt_id: &str) {
        let start = Instant::now();
        while self.active().await.as_deref() != Some(prompt_id) {
            assert!(
                start.elapsed() < AT_ONCE,
                "the waiting message is not the next turn"
            );
            sleep(Duration::from_millis(5)).await;
        }
    }

    async fn active(&self) -> Option<String> {
        self.app
            .lock()
            .await
            .prompt_owner_active_prompt_for_agent_snapshot(&self.session_id, &self.agent_id)
            .expect("home active prompt should be readable")
            .map(|prompt| prompt.id().to_string())
    }

    async fn active_status(&self) -> Option<crate::session::PromptStatus> {
        self.app
            .lock()
            .await
            .prompt_owner_active_prompt_for_agent_snapshot(&self.session_id, &self.agent_id)
            .expect("home active prompt should be readable")
            .map(|prompt| prompt.status())
    }

    async fn until(&self, what: &str, limit: Duration, done: impl Fn(&Worker) -> bool) {
        let start = Instant::now();
        while !done(&self.worker.lock().unwrap()) {
            assert!(start.elapsed() < limit, "timed out waiting: {what}");
            sleep(Duration::from_millis(20)).await;
        }
    }

    /// The waiting message reached the worker and is the home's turn.
    async fn waiting_message_runs(&self, prompt_id: &str) {
        self.until(
            "the waiting message reaches the worker",
            Duration::from_secs(20),
            |worker| worker.submitted.iter().any(|id| id == prompt_id),
        )
        .await;
        wait_for_home_remote_prompt_receipt(&self.app, &self.session_id, &self.agent_id, prompt_id)
            .await;
        assert_eq!(self.active().await.as_deref(), Some(prompt_id));
    }

    /// The worker answers again and ends the stopped run: then the waiting message goes out.
    async fn the_waiting_message_goes_out_once(
        &self,
        stopped: &str,
        waiting: &str,
        worker_fails: impl Fn(&mut Worker, bool),
    ) {
        {
            let mut worker = self.worker.lock().unwrap();
            assert_eq!(worker.submitted, [stopped]);
            worker.ends_at_stop = true;
            worker_fails(&mut worker, false);
        }
        self.waiting_message_runs(waiting).await;
        let worker = self.worker.lock().unwrap();
        assert_eq!(worker.submitted, [stopped, waiting]);
        assert!(!worker.overlapped);
    }

    /// The waiting message ends without its worker.
    async fn nothing_is_open_within(&self, limit: Duration) {
        let start = Instant::now();
        while self.active().await.is_some() {
            assert!(
                start.elapsed() < limit,
                "the message still waits for a worker that does not answer"
            );
            sleep(Duration::from_millis(100)).await;
        }
    }

    async fn home_shows(&self, text: &str) -> bool {
        self.app
            .lock()
            .await
            .operational_history_store()
            .load_session_history_entries(&self.session_id, Some(&self.agent_id))
            .expect("the home's history should be readable")
            .iter()
            .any(|entry| entry.text.contains(text))
    }

    fn owed_stops(&self) -> usize {
        self.router.runtime_state().unstopped_worker_runs_for_test()
    }

    /// Runs a sweep late enough that everything still owed is due.
    async fn sweep(&self) {
        let number = 1 + self
            .sweeps
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let state = self.router.runtime_state();
        let at = crate::session::unix_epoch_ms() + number * 3_600_000;
        self.home
            .run(state.sweep_agent_lifecycle_at_for_test(at))
            .await
            .expect("the sweep should run");
    }

    /// The home's program ends and starts again on what it stored.
    async fn restart_home(self) -> Self {
        let Self {
            home,
            worker,
            app,
            router,
            session_id,
            agent_id,
            commands,
            sweeps,
            stop_worker_tx,
            worker_task,
            server_shutdown_tx,
            server_task,
            ..
        } = self;
        let (config, store, last_number) = {
            let app = app.lock().await;
            let last_number = app.prompt_id_allocator().next_prompt_id();
            (app.config().clone(), app.durable_state_store(), last_number)
        };
        store.fence_writer().unwrap();
        drop((home, app, router, store));
        let home = HomeProgram::start();
        // Work the ended home was in the middle of still holds its state for a moment.
        let start = Instant::now();
        let mut app = loop {
            match home
                .run(async { DaemonApp::bootstrap(config.clone()) })
                .await
            {
                Ok(app) => break app,
                Err(error) if error.to_string().contains("already owned") => {
                    assert!(
                        start.elapsed() < Duration::from_secs(10),
                        "the ended home still holds its state"
                    );
                    sleep(Duration::from_millis(50)).await;
                }
                Err(error) => panic!("the home should start from its stored state: {error}"),
            }
        };
        // A real home never gives a number out twice; a test build counts from one again.
        app.prompt_id_allocator().observe_prompt_id(&last_number);
        let attachment_id = attach_window(&mut app, &session_id);
        let app = Arc::new(Mutex::new(app));
        let router = home.run(async { new_router(&app) }).await;
        Self {
            home,
            worker,
            app,
            router,
            session_id,
            agent_id,
            attachment_id,
            commands,
            sweeps,
            stop_worker_tx,
            worker_task,
            server_shutdown_tx,
            server_task,
        }
    }

    async fn end(self) {
        let _ = self.stop_worker_tx.send(());
        self.worker_task.await.expect("worker task should join");
        let _ = self.server_shutdown_tx.send(());
        self.server_task
            .await
            .expect("relay server task should join");
    }
}

/// A worker takes a message just before its program is replaced and refuses the home's next question
/// for output. The new program finishes the turn: the home still asks, takes the answer and goes on.
#[test]
fn a_turn_taken_just_before_a_program_replacement_still_ends_at_home() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("drain-refused-once", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        world.worker.lock().unwrap().window_away = true;
        let first = world.message(STOPPED).await;
        let waiting = world.message(WAITING).await;
        world
            .until(
                "the worker refuses a question for output",
                Duration::from_secs(20),
                |worker| worker.window_refusals > 0,
            )
            .await;
        assert_eq!(world.active().await.as_deref(), Some(first.as_str()));
        {
            let mut worker = world.worker.lock().unwrap();
            worker.window_away = false;
            worker.first_run_over = true;
            worker.rest = true;
        }

        world.waiting_message_runs(&waiting).await;
        assert!(world.home_shows("late answer of the stopped turn").await);
        assert_eq!(world.worker.lock().unwrap().submitted, [first, waiting]);
        world.end().await;
    });
}

/// An ordinary Stop: the worker ends the run at once, and its own ending settles the turn.
#[test]
fn an_ordinary_stop_ends_with_the_workers_own_ending() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-ordinary", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        // Any moment between two of the home's questions for output.
        sleep(Duration::from_millis(300)).await;
        let waiting = world.message(WAITING).await;
        world.worker.lock().unwrap().ends_at_stop = true;

        world.stop_turn(&first).await;
        assert_eq!(world.owed_stops(), 0, "the worker ended the turn itself");
        world.waiting_message_runs(&waiting).await;
        world.end().await;
    });
}

/// The worker's ending is on its way while the home ends the turn: it arrives once, and it is what
/// lets the waiting message go.
#[test]
fn an_ending_on_its_way_while_the_home_ends_the_turn_still_counts() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-crossing", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;
        {
            let mut worker = world.worker.lock().unwrap();
            worker.ends_at_stop = true;
            worker.holds_completion = true;
            worker.receipt_stays_active = true;
        }

        world.stop_turn(&first).await;
        world.worker.lock().unwrap().holds_completion = false;
        world.waiting_message_runs(&waiting).await;
        world
            .until(
                "the home names the number of the ending it took",
                Duration::from_secs(10),
                |worker| !worker.rest,
            )
            .await;
        assert!(!world.worker.lock().unwrap().overlapped);
        assert!(
            !world.home_shows("late answer of the stopped turn").await,
            "nothing of the stopped turn appears under the next message"
        );
        assert_eq!(world.worker.lock().unwrap().submitted, [first, waiting]);
        assert_eq!(world.owed_stops(), 0);
        world.end().await;
    });
}

/// The worker's program was replaced and has not restored the turn when the person presses Stop:
/// "no active prompt" does not end it, or it would run after the Stop.
#[test]
fn a_turn_its_worker_restores_after_the_stop_is_stopped_as_well() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-restored-later", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;
        world.worker.lock().unwrap().restoring = Some("no_active_prompt");

        world.stop_turn(&first).await;
        sleep(Duration::from_secs(1)).await;
        assert_eq!(
            world.worker.lock().unwrap().submitted,
            std::slice::from_ref(&first)
        );
        {
            let mut worker = world.worker.lock().unwrap();
            worker.ends_at_stop = true;
            worker.restoring = None;
        }
        world.waiting_message_runs(&waiting).await;
        {
            let worker = world.worker.lock().unwrap();
            assert!(worker.cancelled.contains(&(first.clone(), run_of(&first))));
            assert!(!worker.overlapped);
        }
        world.end().await;
    });
}

/// The worker says that it has no such turn, and nothing ever tells more about it: the waiting
/// message goes out once the worker has said so for the whole patience. `doubt`: an answer in
/// between that leaves it open, and the message is not sent.
async fn a_worker_without_the_stopped_turn(doubt: bool) {
    let _relay_test_guard = relay_client_test_guard().await;
    let _test_home = RelayTestHome::new();
    let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
    let first = world.message(STOPPED).await;
    wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
        .await;
    let waiting = world.message(WAITING).await;
    world.worker.lock().unwrap().restoring = Some("no_active_prompt");

    world.stop_turn(&first).await;
    sleep(Duration::from_secs(10)).await;
    if doubt {
        world.worker.lock().unwrap().restoring = Some("request_failed");
        sleep(Duration::from_millis(1_500)).await;
        world.worker.lock().unwrap().restoring = Some("no_active_prompt");
    }
    sleep(Duration::from_secs(10)).await;
    assert_eq!(world.worker.lock().unwrap().submitted, [first.as_str()]);
    // Asked while the message still waits: once it has ended, a sweep may settle the stop.
    assert_eq!(world.owed_stops(), 1, "the stop is still owed");
    if doubt {
        world.nothing_is_open_within(Duration::from_secs(30)).await;
        assert_eq!(world.worker.lock().unwrap().submitted, [first.as_str()]);
    } else {
        world.waiting_message_runs(&waiting).await;
        assert_eq!(world.worker.lock().unwrap().submitted, [first, waiting]);
        assert_eq!(world.owed_stops(), 0);
    }
    world.end().await;
}

#[test]
fn a_worker_that_never_has_the_stopped_turn_again_gets_the_waiting_message() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-always-absent", || {
        a_worker_without_the_stopped_turn(false)
    });
}

#[test]
fn a_worker_in_doubt_about_the_stopped_turn_does_not_get_the_waiting_message() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-once-in-doubt", || {
        a_worker_without_the_stopped_turn(true)
    });
}

/// The window that sent the message is gone, and the worker does not end the turn itself: Stop in
/// another window still ends it, and the waiting message goes out once.
async fn stop_ends_a_turn_whose_window_is_gone(worker_fails: impl Fn(&mut Worker, bool)) {
    let _relay_test_guard = relay_client_test_guard().await;
    let _test_home = RelayTestHome::new();
    let mut world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
    let first = world.message(STOPPED).await;
    wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
        .await;
    let waiting = world.message(WAITING).await;
    world.person_takes_another_window().await;
    worker_fails(&mut world.worker.lock().unwrap(), true);

    world.stop_turn(&first).await;
    world
        .a_second_stop_leaves_the_waiting_message(&first, &waiting)
        .await;
    world
        .the_waiting_message_goes_out_once(&first, &waiting, worker_fails)
        .await;
    world.end().await;
}

#[test]
fn stop_ends_a_turn_whose_window_is_gone_and_whose_worker_no_longer_has_it() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-window-gone-no-turn", || {
        stop_ends_a_turn_whose_window_is_gone(|worker, fails| {
            worker.restoring = fails.then_some("no_active_prompt");
        })
    });
}

#[test]
fn stop_ends_a_turn_whose_window_is_gone_and_whose_worker_stays_silent() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-window-gone-silent", || {
        stop_ends_a_turn_whose_window_is_gone(|worker, fails| worker.away = fails)
    });
}

/// The home restarts right after Stop, and its worker stays silent: no window that sent a message
/// is attached to the new program. The turn ends, and the waiting message goes out once.
#[test]
fn a_home_that_restarts_after_stop_ends_the_turn_without_its_window() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-restart-window-gone", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;
        world.worker.lock().unwrap().away = true;
        // The stop is stored before the worker is asked, and the turn ends some time after that.
        tokio::select! {
            stopped = world.press_stop(&first) => stopped.expect("Stop should be taken"),
            () = world.until("the worker is asked", Duration::from_secs(10), |worker| worker.stop_asked) => {}
        }

        let world = world.restart_home().await;
        assert_eq!(world.active().await.as_ref(), Some(&first));
        assert_eq!(
            world.active_status().await,
            Some(crate::session::PromptStatus::Cancelling)
        );
        let state = world.router.runtime_state();
        world
            .home
            .run(async {
                tokio::spawn(async move { state.recover_durable_runtime_after_restart().await });
            })
            .await;
        let started = Instant::now();
        while world.active().await.as_ref() == Some(&first) {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "the stopped turn is still open after the restart"
            );
            sleep(Duration::from_millis(20)).await;
        }
        world
            .a_second_stop_leaves_the_waiting_message(&first, &waiting)
            .await;
        world
            .the_waiting_message_goes_out_once(&first, &waiting, |worker, fails| {
                worker.away = fails
            })
            .await;
        world.end().await;
    });
}

/// Row 1930: the provider of a turn at the worker stops answering, and the home restarts before it
/// sends the request again: the repeat is neither lost nor sent twice.
#[test]
fn a_home_that_restarts_before_it_repeats_an_unanswered_turn_sends_it_once() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("repeat-home-restart", || async {
        a_home_restarts_before_the_repeat(false).await;
    });
}

/// The same for a turn that had asked another agent: its task stays open for the person.
#[test]
fn a_home_that_restarts_repeats_an_unanswered_turn_that_had_started_other_work() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("repeat-home-restart-work", || async {
        a_home_restarts_before_the_repeat(true).await;
    });
}

/// Reads the next queued prompt id from SQLite durable prompt-state events (not in-memory
/// `PromptStateOwner`), matching what a restarted home will actually restore.
fn stored_next_queued_prompt_id(
    app: &DaemonApp,
    session_id: &str,
    agent_id: &str,
) -> Option<String> {
    app.durable_state_store()
        .load_events_by_kind(crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND)
        .expect("durable prompt-state events should be readable")
        .into_iter()
        .filter(|event| event.subject_id.as_deref() == Some(session_id))
        .filter_map(|event| {
            serde_json::from_value::<crate::durable_prompt_state::DurablePromptStateEventPayload>(
                event.payload,
            )
            .ok()
        })
        .rfind(|payload| payload.agent_id == agent_id)
        .and_then(|payload| {
            payload
                .queued_prompts
                .front()
                .map(|prompt| prompt.id().to_string())
        })
}

async fn a_home_restarts_before_the_repeat(other_work: bool) {
    let _relay_test_guard = relay_client_test_guard().await;
    let _test_home = RelayTestHome::new();
    let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
    // Longer than this home lives.
    world
        .router
        .runtime_state()
        .delay_leased_turn_repeats_for_test(600_000);
    let first = world.message("work whose provider goes quiet").await;
    wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
        .await;
    if other_work {
        use crate::durable_state::agent_lifecycle::Operation;
        let app = world.app.lock().await;
        let now = crate::session::unix_epoch_ms();
        for operation in [
            Operation::RegisterObligation {
                owner: "owner".into(),
                room: world.session_id.clone(),
                agent: world.agent_id.clone(),
                prompt: first.clone(),
                run: None,
                id: "asked-another-agent".into(),
                kind: "delegate".into(),
                resource: Some("another-agent".into()),
                now,
            },
            Operation::SourceOutcome {
                room: world.session_id.clone(),
                source: "another-agent".into(),
                occurrence: "finished".into(),
                success: true,
                public_answer: Some(serde_json::json!({"kind": "delegate_finished"})),
                now,
            },
        ] {
            app.durable_state_store()
                .agent_lifecycle(operation)
                .unwrap();
        }
        for event in app
            .durable_state_store()
            .agent_inbox(&world.session_id, &world.agent_id, 0)
            .unwrap()
        {
            app.durable_state_store()
                .agent_lifecycle(Operation::Ack {
                    room: world.session_id.clone(),
                    agent: world.agent_id.clone(),
                    sequence: event.sequence,
                    handled: true,
                    now,
                    reader: None,
                })
                .unwrap();
        }
    }
    {
        let mut worker = world.worker.lock().unwrap();
        worker.provider_went_quiet = true;
        worker.first_run_over = true;
        worker.rest = true;
    }
    let repeat = format!("repeat:{first}");
    let started = Instant::now();
    loop {
        let waits = {
            let app = world.app.lock().await;
            stored_next_queued_prompt_id(&app, &world.session_id, &world.agent_id)
        };
        if waits.as_deref() == Some(repeat.as_str()) {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the home stores no repeat"
        );
        sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        world.worker.lock().unwrap().submitted,
        std::slice::from_ref(&first),
        "the repeat waits for its delay"
    );

    let world = world.restart_home().await;
    let state = world.router.runtime_state();
    let _recovery = world
        .home
        .run(async move { state.spawn_durable_restart_recovery() })
        .await;
    world.waiting_message_runs(&repeat).await;
    world.sweep().await;
    {
        let worker = world.worker.lock().unwrap();
        assert_eq!(worker.submitted, [first.clone(), repeat.clone()]);
        assert!(!worker.overlapped);
    }
    assert_eq!(world.active().await, Some(repeat));
    world.end().await;
}

/// Row 2598 cut point 1: the home restarts right after projected completion removes `first` and
/// records its settlement, before `repeats_unanswered_leased_turn` runs. Restart recovery must
/// pick up the settlement record and send `repeat` exactly once.
#[test]
fn a_home_that_restarts_right_after_projected_end_still_repeats_once() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("repeat-cut-before-plan", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world
            .message("work interrupted right after projected end")
            .await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let (reached, release) =
            crate::runtime::state::remote_prompt_ending_runtime::finisher_pause::pause_next(&first);
        {
            let mut worker = world.worker.lock().unwrap();
            worker.provider_went_quiet = true;
            worker.first_run_over = true;
            worker.rest = true;
        }
        tokio::time::timeout(Duration::from_secs(10), reached.notified())
            .await
            .expect("finisher should pause right after projected end commit");
        {
            let app = world.app.lock().await;
            assert!(
                app.durable_state_store()
                    .pending_remote_prompt_settlement(&world.session_id, &first)
                    .unwrap()
                    .is_some(),
                "projected completion must durably record RemotePromptSettlement before clearing active prompt"
            );
            assert_eq!(
                stored_next_queued_prompt_id(&app, &world.session_id, &world.agent_id),
                None,
                "repeat is not planned yet at cut point 1"
            );
            app.durable_state_store().fence_writer().unwrap();
        }
        release.notify_one();

        let repeat = format!("repeat:{first}");
        let world = world.restart_home().await;
        let state = world.router.runtime_state();
        let _recovery = world
            .home
            .run(async move { state.spawn_durable_restart_recovery() })
            .await;
        world.waiting_message_runs(&repeat).await;
        world.sweep().await;
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first.clone(), repeat.clone()]);
            assert!(!worker.overlapped);
        }
        assert_eq!(world.active().await, Some(repeat));
        world.end().await;
    });
}

/// Row 2598 cut point 2: the home restarts after `admit_agent_task(&repeat)` and before
/// `submit_remote_prepared_prompt(&repeat)` stores `repeat`. Restart recovery must resume the
/// settlement record idempotently and send `repeat` exactly once.
#[test]
fn a_home_that_restarts_after_repeat_admit_before_store_still_repeats_once() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("repeat-cut-after-admit", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message("work interrupted after repeat admit").await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let (cv, pause_state) =
            crate::runtime::state::remote_prompt_ending_runtime::finisher_pause::pause_after_admit(
                &first,
            );
        {
            let mut worker = world.worker.lock().unwrap();
            worker.provider_went_quiet = true;
            worker.first_run_over = true;
            worker.rest = true;
        }
        let started = Instant::now();
        while !pause_state.lock().unwrap().0 {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "repeats_unanswered_leased_turn should pause after admit_agent_task"
            );
            sleep(Duration::from_millis(10)).await;
        }
        {
            let app = world.app.lock().await;
            assert_eq!(
                stored_next_queued_prompt_id(&app, &world.session_id, &world.agent_id),
                None,
                "repeat is not stored in SQLite yet at cut point 2"
            );
            app.durable_state_store().fence_writer().unwrap();
        }
        {
            let mut guard = pause_state.lock().unwrap();
            guard.1 = true;
            cv.notify_all();
        }

        let repeat = format!("repeat:{first}");
        let world = world.restart_home().await;
        let state = world.router.runtime_state();
        let _recovery = world
            .home
            .run(async move { state.spawn_durable_restart_recovery() })
            .await;
        world.waiting_message_runs(&repeat).await;
        world.sweep().await;
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first.clone(), repeat.clone()]);
            assert!(!worker.overlapped);
        }
        assert_eq!(world.active().await, Some(repeat));
        world.end().await;
    });
}

/// Row 2598 cut point 3: the home restarts after `repeat` is stored and `first`'s task is
/// `Blocked` (because `other_work` was registered), before `finish_remote_prompt_record` deletes
/// the settlement record. Restart recovery must send `repeat` exactly once and must NOT also emit
/// a bogus "stopped, send again" failure notice.
#[test]
fn a_home_that_restarts_before_settlement_record_finish_repeats_once_without_stopped_notice() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("repeat-cut-before-finish", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        world
            .router
            .runtime_state()
            .delay_leased_turn_repeats_for_test(600_000);
        let first = world.message("work interrupted before finish record").await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        {
            use crate::durable_state::agent_lifecycle::Operation;
            let app = world.app.lock().await;
            let now = crate::session::unix_epoch_ms();
            for operation in [
                Operation::RegisterObligation {
                    owner: "owner".into(),
                    room: world.session_id.clone(),
                    agent: world.agent_id.clone(),
                    prompt: first.clone(),
                    run: None,
                    id: "asked-another-agent".into(),
                    kind: "delegate".into(),
                    resource: Some("another-agent".into()),
                    now,
                },
                Operation::SourceOutcome {
                    room: world.session_id.clone(),
                    source: "another-agent".into(),
                    occurrence: "finished".into(),
                    success: true,
                    public_answer: Some(serde_json::json!({"kind": "delegate_finished"})),
                    now,
                },
            ] {
                app.durable_state_store()
                    .agent_lifecycle(operation)
                    .unwrap();
            }
            for event in app
                .durable_state_store()
                .agent_inbox(&world.session_id, &world.agent_id, 0)
                .unwrap()
            {
                app.durable_state_store()
                    .agent_lifecycle(Operation::Ack {
                        room: world.session_id.clone(),
                        agent: world.agent_id.clone(),
                        sequence: event.sequence,
                        handled: true,
                        now,
                        reader: None,
                    })
                    .unwrap();
            }
        }
        let (reached, release) =
            crate::runtime::state::remote_prompt_ending_runtime::finisher_pause::pause_before_finish(
                &first,
            );
        {
            let mut worker = world.worker.lock().unwrap();
            worker.provider_went_quiet = true;
            worker.first_run_over = true;
            worker.rest = true;
        }
        tokio::time::timeout(Duration::from_secs(10), reached.notified())
            .await
            .expect("finisher should pause right before finish_remote_prompt_record");
        let repeat = format!("repeat:{first}");
        {
            let app = world.app.lock().await;
            assert_eq!(
                stored_next_queued_prompt_id(&app, &world.session_id, &world.agent_id).as_deref(),
                Some(repeat.as_str()),
                "repeat must already be durable in SQLite at cut point 3"
            );
            assert!(
                app.durable_state_store()
                    .pending_remote_prompt_settlement(&world.session_id, &first)
                    .unwrap()
                    .is_some(),
                "settlement record is still pending at cut point 3"
            );
            app.durable_state_store().fence_writer().unwrap();
        }
        release.notify_one();

        let world = world.restart_home().await;
        let state = world.router.runtime_state();
        let _recovery = world
            .home
            .run(async move { state.spawn_durable_restart_recovery() })
            .await;
        world.waiting_message_runs(&repeat).await;
        world.sweep().await;
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first.clone(), repeat.clone()]);
            assert!(!worker.overlapped);
        }
        assert_eq!(world.active().await, Some(repeat));
        assert!(
            !world.home_shows("send again").await
                && !world.home_shows("Send the request again").await
                && !world.home_shows("stopped responding").await,
            "re-running settlement when repeat is already queued must not tell the person the turn stopped"
        );
        world.end().await;
    });
}

/// Row 2598 store-first, memory-second: when SQLite refuses a remote prompt submission (fenced
/// writer), `submit_remote_prepared_prompt` must leave in-memory `PromptStateOwner` untouched.
#[test]
fn submit_remote_prepared_prompt_leaves_memory_clean_when_store_fails() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("repeat-store-first-memory-second", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message("running turn").await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        {
            let app = world.app.lock().await;
            app.durable_state_store().fence_writer().unwrap();
        }
        let prepared = crate::app::KernelPreparedPromptSubmission {
            session_id: world.session_id.clone(),
            prompt: crate::session::PromptQueueItem::new(
                "repeat:must-not-leak-to-memory",
                &world.attachment_id,
                &world.agent_id,
                "fenced repeat",
                crate::session::PromptStatus::Queued,
            ),
            force_queue: true,
            refresh_projection: false,
        };
        let state = world.router.runtime_state();
        let result = state.owned.submit_remote_prepared_prompt(&prepared);
        assert!(
            result.is_err(),
            "fenced SQLite writer must reject submit_remote_prepared_prompt"
        );
        let in_memory_queued = world
            .app
            .lock()
            .await
            .prompt_owner_peek_next_queued_prompt(&world.session_id, &world.agent_id)
            .expect("in-memory queue should be readable");
        assert!(
            in_memory_queued.is_none(),
            "failed store write must not leave the prompt visible in in-memory prompt_state_owner: {in_memory_queued:?}"
        );
        world.end().await;
    });
}

/// Row 2598 stop-wins: if Stop marks the active turn `Cancelling` before the worker's
/// `StreamEnded` completion lands, Stop wins: `first` ends `Cancelled`, no repeat is planned or
/// sent to the worker, and the agent is not left in `Error`.
#[test]
fn stop_wins_when_unanswered_projected_completion_lands_on_cancelling_turn() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("repeat-stop-wins", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message("work the person stops").await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        {
            let mut app = world.app.lock().await;
            app.prompt_owner_begin_cancelling_active_prompt(&world.session_id, &world.agent_id)
                .expect("Stop should mark the active prompt Cancelling");
        }
        {
            let mut worker = world.worker.lock().unwrap();
            worker.provider_went_quiet = true;
            worker.first_run_over = true;
            worker.rest = true;
        }
        world.nothing_is_open_within(Duration::from_secs(10)).await;
        // Give any mistaken repeat timer a window to show up if Stop did not win.
        sleep(Duration::from_millis(500)).await;
        {
            let app = world.app.lock().await;
            assert_eq!(
                stored_next_queued_prompt_id(&app, &world.session_id, &world.agent_id),
                None,
                "a stopped turn must never queue a repeat"
            );
            assert_ne!(
                app.agents()
                    .get_agent(&world.agent_id)
                    .expect("agent should exist")
                    .state(),
                crate::agent::AgentState::Error,
                "a stopped turn must not leave the agent in Error"
            );
        }
        assert_eq!(
            world.worker.lock().unwrap().submitted,
            std::slice::from_ref(&first),
            "a stopped turn must never send a repeat to the worker"
        );
        world.end().await;
    });
}

/// The worker acknowledges the stop, and its run never ends.
#[test]
fn stop_ends_a_turn_whose_worker_takes_the_stop_but_never_ends_the_run() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-worker-never-ends", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;

        world.stop_turn(&first).await;
        assert_eq!(
            world.worker.lock().unwrap().cancelled.first(),
            Some(&(first.clone(), run_of(&first))),
            "the worker is told to stop the run"
        );
        // The worker ends the run after all: the next message runs, and no other turn appears.
        world.worker.lock().unwrap().first_run_over = true;
        world.waiting_message_runs(&waiting).await;
        assert!(!world.worker.lock().unwrap().overlapped);
        assert_eq!(world.owed_stops(), 0, "nothing is owed for an ended run");
        world.sweep().await;
        assert_eq!(world.active().await, Some(waiting));
        world.end().await;
    });
}

/// The lease was renewed while the turn was open, so it names no run of the turn (row 1829).
#[test]
fn stop_ends_a_turn_whose_lease_names_no_run() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-run-not-bound", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        world
            .app
            .lock()
            .await
            .agents()
            .set_remote_execution_active_worker_provider_run_id(&world.agent_id, None)
            .expect("the renewed lease names no run");
        world.worker.lock().unwrap().first_run_over = true;
        let waiting = world.message(WAITING).await;

        world.stop_turn(&first).await;
        world.waiting_message_runs(&waiting).await;
        world.end().await;
    });
}

/// The prompt went out, its submission is never answered and its receipt stays undecided (the
/// worker's program was replaced during the turn).
#[test]
fn stop_ends_a_turn_whose_submission_the_worker_never_answers() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-submission-unanswered", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Never, Answer::Undecided, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        world
            .until(
                "the first message reaches the worker",
                Duration::from_secs(5),
                |worker| worker.submitted == [first.clone()],
            )
            .await;
        let waiting = world.message(WAITING).await;

        world.stop_turn(&first).await;
        assert_eq!(world.owed_stops(), 1, "the worker still has to be told");
        sleep(Duration::from_secs(1)).await;
        assert_eq!(
            world.worker.lock().unwrap().submitted,
            std::slice::from_ref(&first),
            "nobody knows yet whether the stopped turn runs"
        );

        // The worker names the run it had started: it is told to stop that run, and the waiting
        // message goes out once it is over.
        world.worker.lock().unwrap().first_receipt = Answer::Yes;
        world
            .until(
                "the worker is told to stop the run",
                Duration::from_secs(10),
                |worker| worker.cancelled.contains(&(first.clone(), run_of(&first))),
            )
            .await;
        world.worker.lock().unwrap().first_run_over = true;
        world.waiting_message_runs(&waiting).await;
        assert!(!world.worker.lock().unwrap().overlapped);
        assert_eq!(world.owed_stops(), 0);
        assert_eq!(world.active().await, Some(waiting));
        world.end().await;
    });
}

/// Row 1925: the person stopped the message before the home knew its run, and the turn is over by
/// the time the worker says so, but a command it started still runs. The worker is told to stop
/// that run, and only then the waiting message goes out.
#[test]
fn a_stop_before_the_run_is_known_also_ends_a_command_the_turn_left_running() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-command-left", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Never, Answer::Undecided, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        world
            .until(
                "the first message reaches the worker",
                Duration::from_secs(5),
                |worker| worker.submitted == [first.clone()],
            )
            .await;
        let waiting = world.message(WAITING).await;
        world.stop_turn(&first).await;

        {
            let mut worker = world.worker.lock().unwrap();
            worker.first_run_over = true;
            worker.command_runs = true;
            worker.first_receipt = Answer::Yes;
        }
        world.waiting_message_runs(&waiting).await;
        {
            let worker = world.worker.lock().unwrap();
            assert!(
                worker.cancelled.contains(&(first.clone(), run_of(&first))),
                "the worker is told to stop the run: {:?}",
                worker.cancelled
            );
            assert!(!worker.command_runs, "the command has ended");
            assert!(!worker.overlapped);
            assert_eq!(worker.submitted, [first.clone(), waiting.clone()]);
        }
        assert_eq!(world.owed_stops(), 0);
        world.end().await;
    });
}

/// The same when that answer arrives before the home has ended the turn: the turn's own ending
/// settles it, and the command it left is still stopped.
#[test]
fn a_receipt_that_arrives_during_stop_also_ends_a_command_the_turn_left_running() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-command-left-early", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Refused, Answer::Yes, Answer::Yes).await;
        {
            let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
                "the-one-run",
                "worker-session".to_string(),
                Some(LEASED_AGENT.to_string()),
                "managed-dev-stub".to_string(),
            );
            run.mark_running();
            let mut worker = world.worker.lock().unwrap();
            worker.one_run = Some(run);
            worker.holds_receipt = true;
            worker.first_run_over = true;
            worker.command_runs = true;
        }
        let first = world.message(STOPPED).await;
        world
            .until(
                "the home asks what became of the first message",
                Duration::from_secs(10),
                |worker| worker.receipt_asked,
            )
            .await;
        world.worker.lock().unwrap().end_first_turn_of_one_run();
        let waiting = world.message(WAITING).await;

        tokio::join!(world.stop_turn(&first), async {
            while world.active_status().await != Some(crate::session::PromptStatus::Cancelling) {
                sleep(Duration::from_millis(1)).await;
            }
            world.worker.lock().unwrap().holds_receipt = false;
        });
        world.waiting_message_runs(&waiting).await;
        {
            let worker = world.worker.lock().unwrap();
            assert!(
                worker
                    .cancelled
                    .contains(&(first.clone(), "the-one-run".to_string())),
                "the worker is told to stop the run: {:?}",
                worker.cancelled
            );
            assert!(!worker.command_runs, "the command has ended");
            assert!(!worker.overlapped);
            assert_eq!(worker.submitted, [first.clone(), waiting.clone()]);
        }
        assert_eq!(world.owed_stops(), 0);
        world.end().await;
    });
}

/// The worker refused the start because its program was being replaced, and the home learns that
/// while the person's Stop is ending the turn: the turn is stopped, not failed, and the waiting
/// message goes out once.
#[test]
fn a_refused_start_that_arrives_during_stop_does_not_hold_the_waiting_message() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-refused-start", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Refused, Answer::Refused, Answer::Yes).await;
        {
            let mut worker = world.worker.lock().unwrap();
            worker.holds_receipt = true;
            // No run of it ever existed.
            worker.first_run_over = true;
        }
        let first = world.message(STOPPED).await;
        world
            .until(
                "the home asks what became of the first message",
                Duration::from_secs(10),
                |worker| worker.receipt_asked,
            )
            .await;
        let waiting = world.message(WAITING).await;

        tokio::join!(world.stop_turn(&first), async {
            while world.active_status().await != Some(crate::session::PromptStatus::Cancelling) {
                sleep(Duration::from_millis(1)).await;
            }
            world.worker.lock().unwrap().holds_receipt = false;
        });
        world.waiting_message_runs(&waiting).await;
        // Any moment later: it is sent once.
        sleep(Duration::from_secs(1)).await;
        let sent = world.worker.lock().unwrap().submitted.clone();
        assert_eq!(sent.iter().filter(|id| **id == waiting).count(), 1);
        assert_ne!(
            world
                .app
                .lock()
                .await
                .agents()
                .get_agent(&world.agent_id)
                .expect("home agent should exist")
                .state(),
            crate::agent::AgentState::Error
        );
        assert_eq!(world.owed_stops(), 0);
        world.end().await;
    });
}

/// The worker is away for good: Stop still ends the turn, the waiting message ends with a plain
/// sentence, and the worker is told once it is back.
#[test]
fn stop_ends_a_turn_whose_worker_is_away_and_the_waiting_message_says_so() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-worker-away", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;
        world.worker.lock().unwrap().away = true;

        world.stop_turn(&first).await;
        assert_eq!(world.owed_stops(), 1, "the worker still has to be told");
        world.is_next(&waiting).await;
        // The person can stop that one as well while it looks for the worker.
        world.stop_turn(&waiting).await;
        assert_eq!(world.active().await, None);

        {
            let mut worker = world.worker.lock().unwrap();
            worker.away = false;
            worker.cancelled.clear();
        }
        world.sweep().await;
        assert!(
            world
                .worker
                .lock()
                .unwrap()
                .cancelled
                .contains(&(first.clone(), run_of(&first))),
            "a worker that is back is told to stop the run"
        );
        world.worker.lock().unwrap().first_run_over = true;
        world.sweep().await;
        assert_eq!(world.owed_stops(), 0);
        assert_eq!(world.active().await, None, "a late answer opens no turn");
        world.end().await;
    });
}

/// The worker is silent for a while with the stopped run still working: the waiting message goes
/// out only once that run was told to stop and is over, or it would be answered on another run.
#[test]
fn after_stop_the_waiting_message_never_overlaps_the_stopped_run() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-no-overlap", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;
        world.worker.lock().unwrap().away = true;

        world.stop_turn(&first).await;
        // Longer than one unanswered question to the worker.
        sleep(Duration::from_secs(7)).await;
        // Back, and its turns are not restored yet: neither answer ends the stopped run.
        for code in ["no_active_prompt", "request_failed"] {
            {
                let mut worker = world.worker.lock().unwrap();
                worker.restoring = Some(code);
                worker.away = false;
            }
            sleep(Duration::from_millis(1_500)).await;
            assert_eq!(
                world.worker.lock().unwrap().submitted,
                std::slice::from_ref(&first)
            );
        }
        world.worker.lock().unwrap().restoring = None;
        world
            .until(
                "the worker that is back is told to stop the run",
                Duration::from_secs(10),
                |worker| worker.cancelled.contains(&(first.clone(), run_of(&first))),
            )
            .await;
        world.sweep().await;
        sleep(Duration::from_secs(1)).await;
        assert_eq!(
            world.worker.lock().unwrap().submitted,
            std::slice::from_ref(&first)
        );

        {
            let mut worker = world.worker.lock().unwrap();
            worker.rest = true;
            worker.first_run_over = true;
        }
        world.waiting_message_runs(&waiting).await;
        assert!(!world.worker.lock().unwrap().overlapped);
        world.end().await;
    });
}

/// The worker was reset while the turn's submission was open: nothing of it can run there.
#[test]
fn after_stop_the_waiting_message_goes_out_to_a_worker_that_was_reset() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-worker-reset", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Never, Answer::Undecided, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        world
            .until(
                "the first message reaches the worker",
                Duration::from_secs(5),
                |worker| worker.submitted == [first.clone()],
            )
            .await;
        let waiting = world.message(WAITING).await;
        world.stop_turn(&first).await;
        {
            let mut worker = world.worker.lock().unwrap();
            worker.reset = true;
            worker.first_run_over = true;
        }
        world
            .until(
                "the waiting message reaches the worker",
                Duration::from_secs(20),
                |worker| worker.submitted.contains(&waiting),
            )
            .await;
        assert_eq!(world.owed_stops(), 0);
        world.end().await;
    });
}

/// The turn ended at the worker while it was away: only its completion tells, and the message goes
/// out once that and the late output are taken.
#[test]
fn after_stop_late_output_is_taken_before_the_waiting_message_goes_out() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-late-output", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;
        world.worker.lock().unwrap().away = true;
        world.stop_turn(&first).await;
        {
            let mut worker = world.worker.lock().unwrap();
            worker.rest = true;
            worker.first_run_over = true;
            worker.away = false;
        }
        world.waiting_message_runs(&waiting).await;
        assert!(!world.worker.lock().unwrap().overlapped);
        world.end().await;
    });
}

/// The sweep told the worker before the next message is written: it waits for the run as well.
#[test]
fn a_message_sent_after_the_sweep_told_the_worker_still_waits_for_the_stopped_run() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-sweep-first", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        world.stop_turn(&first).await;
        world.sweep().await;
        assert_eq!(world.owed_stops(), 0, "the worker was told");

        let waiting = world.message(WAITING).await;
        sleep(Duration::from_secs(1)).await;
        assert_eq!(world.worker.lock().unwrap().submitted, [first]);
        world.worker.lock().unwrap().first_run_over = true;
        world.waiting_message_runs(&waiting).await;
        assert!(!world.worker.lock().unwrap().overlapped);
        world.end().await;
    });
}

/// Row 1889: the home restarts after the worker took the stop and before the run is over. The
/// next message still waits for that end.
#[test]
fn a_message_sent_after_a_home_restart_still_waits_for_the_stopped_run() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-home-restart", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        world.stop_turn(&first).await;
        world.sweep().await;
        assert_eq!(world.owed_stops(), 0, "the worker was told");
        let world = world.restart_home().await;

        let waiting = world.message(WAITING).await;
        assert_ne!(waiting, first, "each message has its own number");
        sleep(Duration::from_secs(1)).await;
        assert_eq!(
            world.worker.lock().unwrap().submitted,
            std::slice::from_ref(&first)
        );
        world.worker.lock().unwrap().first_run_over = true;
        world.waiting_message_runs(&waiting).await;
        assert!(!world.worker.lock().unwrap().overlapped);
        world.end().await;
    });
}

/// Row 1890: the worker answered with a wait for memory and one more copy of the prompt is on its
/// way when the person presses Stop. The worker is told, so that the copy does not start a turn.
#[test]
fn a_stop_tells_a_worker_that_waits_for_memory() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-worker-memory", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Never, Answer::WaitsForMemory, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        let waiting = world.message(WAITING).await;
        world
            .until("the prompt is on its way", AT_ONCE * 5, |worker| {
                !worker.submitted.is_empty()
            })
            .await;

        world.stop_turn(&first).await;
        world.waiting_message_runs(&waiting).await;
        {
            let worker = world.worker.lock().unwrap();
            assert!(
                worker.cancelled.iter().any(|(prompt, _)| *prompt == first),
                "the worker must be told before the next message goes out"
            );
            assert!(!worker.overlapped);
        }
        assert_eq!(world.owed_stops(), 0);
        world.end().await;
    });
}

/// The worker stays connected and never answers again: the waiting message ends by itself.
#[test]
fn after_stop_the_waiting_message_ends_when_its_worker_stays_silent() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-worker-silent", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;
        world.worker.lock().unwrap().away = true;

        world.stop_turn(&first).await;
        world.is_next(&waiting).await;
        world.nothing_is_open_within(Duration::from_secs(45)).await;
        assert_eq!(world.worker.lock().unwrap().submitted, [first]);
        assert_eq!(world.owed_stops(), 1, "the worker still has to be told");
        world.end().await;
    });
}

/// The worker's machine is gone for good: the waiting message does not wait in silence for it.
/// It ends by itself once the ordinary time for reaching a worker is over (30 s).
#[test]
fn after_stop_the_waiting_message_ends_when_its_worker_never_comes_back() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-worker-gone", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;
        world.worker.lock().unwrap().gone = true;

        world.stop_turn(&first).await;
        world.is_next(&waiting).await;
        world.nothing_is_open_within(Duration::from_secs(45)).await;
        assert_eq!(world.owed_stops(), 1, "the worker still has to be told");
        world.end().await;
    });
}

/// The worker's run outlives the stopped turn, takes the next message and holds a background
/// command: the command's task goes on, as the run does (review of #3928).
async fn the_run_that_outlives_a_stop_holds_a_later_background_command(ends_before_stop: bool) {
    const ONE_RUN: &str = "the-one-run";
    let _relay_test_guard = relay_client_test_guard().await;
    let _test_home = RelayTestHome::new();
    let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
    let state = world.router.runtime_state();
    {
        let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            ONE_RUN,
            "worker-session".to_string(),
            Some(LEASED_AGENT.to_string()),
            "managed-dev-stub".to_string(),
        );
        run.mark_running();
        world.worker.lock().unwrap().one_run = Some(run);
    }
    // Only a child's task waits for its background commands.
    {
        let parent = state
            .spawn_agent_for_test(crate::agent::CreateAgentRequest::new(
                &world.session_id,
                "managed-dev-stub",
            ))
            .expect("the parent should be created");
        world
            .app
            .lock()
            .await
            .agents_mut()
            .set_parent_agent(
                &world.agent_id,
                Some(crate::agent::AgentRef::local(parent.id())),
            )
            .expect("the agent should be a child");
    }
    let projected = crate::provider::projected_leased_provider_run_id(LEASED_AGENT, ONE_RUN);
    let running = Some(crate::provider::ProviderRunState::Running);

    let first = world.message(STOPPED).await;
    wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
        .await;
    // The home has the worker's run from the turn's first projection.
    let start = Instant::now();
    while state.projected_run_state_for_test(&projected) != running {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the run never showed at home"
        );
        sleep(Duration::from_millis(20)).await;
    }
    let waiting = world.message(WAITING).await;
    {
        // The turn's own ending is on its way while the home ends the turn: an ending that arrives
        // in time settles it before Stop has to.
        let mut worker = world.worker.lock().unwrap();
        worker.ends_before_stop = ends_before_stop;
        worker.holds_completion = ends_before_stop;
    }
    world.stop_turn(&first).await;
    world.worker.lock().unwrap().holds_completion = false;
    if !ends_before_stop {
        // The run settles only after the home has ended the turn.
        world.worker.lock().unwrap().end_first_turn_of_one_run();
    }
    world.waiting_message_runs(&waiting).await;
    assert!(!world.worker.lock().unwrap().overlapped);

    world
        .worker
        .lock()
        .unwrap()
        .end_turn_with_a_background_command(&waiting);
    world.nothing_is_open_within(Duration::from_secs(10)).await;
    // The home asks the held run on, and each answer says that the run works.
    let task = || state.turn_task_state_for_test(&world.session_id, &world.agent_id, &waiting);
    let working = Some(crate::durable_state::agent_lifecycle::ExecutionState::Working);
    let start = Instant::now();
    while task() == working && world.worker.lock().unwrap().asked_in_vain < 3 {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the home stopped asking the held run"
        );
        sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(task(), working, "the run and its command are alive");
    assert_eq!(state.projected_run_state_for_test(&projected), running);
    assert_eq!(
        world.worker.lock().unwrap().submitted,
        [first.clone(), waiting.clone()],
        "each message went out once"
    );

    // The worker itself says that the run ended: now the task ends with it.
    world
        .worker
        .lock()
        .unwrap()
        .one_run
        .as_mut()
        .unwrap()
        .mark_ended();
    let start = Instant::now();
    while task() == working {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the ended run still holds its task"
        );
        sleep(Duration::from_millis(20)).await;
    }
    world.end().await;
}

/// The turn ended just before the stop arrived: the worker has no active prompt.
#[test]
fn a_run_whose_turn_ended_before_the_stop_holds_a_later_background_command() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-one-run-ended-before", || {
        the_run_that_outlives_a_stop_holds_a_later_background_command(true)
    });
}

/// The worker takes the stop and needs longer for it than the home waits.
#[test]
fn a_run_that_settles_its_stop_late_holds_a_later_background_command() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-one-run-late", || {
        the_run_that_outlives_a_stop_holds_a_later_background_command(false)
    });
}

/// A turn on another machine ends by itself, and that machine never says which files it changed.
/// Nothing about the turn depends on that: the message behind it goes out.
#[test]
fn the_waiting_message_does_not_wait_for_the_file_changes_of_an_ended_turn() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-file-changes", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        {
            let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
                "the-one-run",
                "worker-session".to_string(),
                Some(LEASED_AGENT.to_string()),
                "managed-dev-stub".to_string(),
            );
            run.mark_running();
            let mut worker = world.worker.lock().unwrap();
            worker.one_run = Some(run);
            worker.keeps_file_changes = true;
        }
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;
        world.worker.lock().unwrap().end_first_turn_of_one_run();
        world
            .until(
                "the home asks which files the turn changed",
                Duration::from_secs(20),
                |worker| worker.file_changes_asked,
            )
            .await;
        // The home gives that question a minute.
        world.waiting_message_runs(&waiting).await;
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first, waiting]);
            assert!(!worker.overlapped);
        }
        world.end().await;
    });
}

async fn home_history_occurrences(world: &StopWorld, needle: &str) -> usize {
    world
        .app
        .lock()
        .await
        .operational_history_store()
        .load_session_history_entries(&world.session_id, Some(&world.agent_id))
        .expect("the home's history should be readable")
        .iter()
        .filter(|entry| entry.text.contains(needle))
        .count()
}

async fn home_projection_acknowledgement(world: &StopWorld) -> u64 {
    let binding = world
        .app
        .lock()
        .await
        .agents()
        .get_agent(&world.agent_id)
        .expect("agent should exist")
        .remote_execution()
        .cloned()
        .expect("agent should be leased");
    world
        .router
        .runtime_state()
        .remote_projection_acknowledgement(&binding)
        .expect("projection acknowledgement should load")
}

/// Row 2598 forced order 1: rest of the first turn IS read and committed before the home stops at
/// cut point 3 (without releasing the finisher before restart). The home must already have
/// persisted the projection acknowledgement before cut point 3, and after restart `repeat` must
/// not overlap or replay `first`'s last words.
#[test]
fn row2598_forced_rest_read_before_stop_acknowledges_before_cut_point_3_restart() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row2598-forced-read-before-stop", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        world
            .router
            .runtime_state()
            .delay_leased_turn_repeats_for_test(600_000);
        let first = world.message("work interrupted before finish record").await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        {
            use crate::durable_state::agent_lifecycle::Operation;
            let app = world.app.lock().await;
            let now = crate::session::unix_epoch_ms();
            for operation in [
                Operation::RegisterObligation {
                    owner: "owner".into(),
                    room: world.session_id.clone(),
                    agent: world.agent_id.clone(),
                    prompt: first.clone(),
                    run: None,
                    id: "asked-another-agent".into(),
                    kind: "delegate".into(),
                    resource: Some("another-agent".into()),
                    now,
                },
                Operation::SourceOutcome {
                    room: world.session_id.clone(),
                    source: "another-agent".into(),
                    occurrence: "finished".into(),
                    success: true,
                    public_answer: Some(serde_json::json!({"kind": "delegate_finished"})),
                    now,
                },
            ] {
                app.durable_state_store()
                    .agent_lifecycle(operation)
                    .unwrap();
            }
            for event in app
                .durable_state_store()
                .agent_inbox(&world.session_id, &world.agent_id, 0)
                .unwrap()
            {
                app.durable_state_store()
                    .agent_lifecycle(Operation::Ack {
                        room: world.session_id.clone(),
                        agent: world.agent_id.clone(),
                        sequence: event.sequence,
                        handled: true,
                        now,
                        reader: None,
                    })
                    .unwrap();
            }
        }
        let (reached, _release) =
            crate::runtime::state::remote_prompt_ending_runtime::finisher_pause::pause_before_finish(
                &first,
            );
        {
            let mut worker = world.worker.lock().unwrap();
            worker.provider_went_quiet = true;
            worker.first_run_over = true;
            worker.rest = true;
        }
        tokio::time::timeout(Duration::from_secs(10), reached.notified())
            .await
            .expect("finisher should pause right before finish_remote_prompt_record");
        assert!(
            world.worker.lock().unwrap().rest_sent,
            "rest of first turn must already have been sent before stop"
        );
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            1,
            "projection acknowledgement must already be persisted once words and turn end are stored, before settlement finishes"
        );

        // Do NOT release the paused finisher before restart_home(): forces the exact crash order
        // where the old home stops before drain_remote_prompt_projection_once ever returns.
        let repeat = format!("repeat:{first}");
        let world = world.restart_home().await;
        let state = world.router.runtime_state();
        let _recovery = world
            .home
            .run(async move { state.spawn_durable_restart_recovery() })
            .await;
        world.waiting_message_runs(&repeat).await;
        world.sweep().await;
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first.clone(), repeat.clone()]);
            assert!(!worker.overlapped);
        }
        assert_eq!(world.active().await, Some(repeat));
        assert_eq!(
            home_history_occurrences(&world, "late answer of the stopped turn").await,
            1,
            "first turn's last words must appear once in home history"
        );
        world.end().await;
    });
}

/// Row 2598 forced order 2: rest of the first turn is NOT read before the home stops (`worker.away`
/// prevents any drain before restart). After restart, the home must fetch and acknowledge `rest`
/// before `repeat` starts, preserving the first turn's last words with zero overlap.
#[test]
fn row2598_forced_rest_not_read_before_stop_fetches_rest_and_acknowledges_before_repeat() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row2598-forced-unread-before-stop", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message("work interrupted before rest is read").await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        {
            let mut worker = world.worker.lock().unwrap();
            worker.away = true;
            worker.provider_went_quiet = true;
            worker.first_run_over = true;
            worker.rest = true;
        }
        assert!(
            !world.worker.lock().unwrap().rest_sent,
            "rest of first turn must not be read before stop"
        );
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            0,
            "acknowledgement must stay 0 before rest is read and stored"
        );

        let repeat = format!("repeat:{first}");
        let world = world.restart_home().await;
        world.worker.lock().unwrap().away = false;
        let state = world.router.runtime_state();
        let _recovery = world
            .home
            .run(async move { state.spawn_durable_restart_recovery() })
            .await;
        world.waiting_message_runs(&repeat).await;
        world.sweep().await;
        {
            let worker = world.worker.lock().unwrap();
            assert!(
                worker.rest_sent,
                "restarted home must fetch rest of first turn"
            );
            assert_eq!(worker.submitted, [first.clone(), repeat.clone()]);
            assert!(!worker.overlapped);
        }
        assert_eq!(home_projection_acknowledgement(&world).await, 1);
        assert_eq!(
            home_history_occurrences(&world, "late answer of the stopped turn").await,
            1,
            "first turn's last words must be preserved once in home history"
        );
        world.end().await;
    });
}

/// Row 2598 cross-DB crash: simulates a crash strictly AFTER `durable_state_store` commits
/// `RemotePromptSettlement` (with `projection_sequence`) and BEFORE `operational_history_store`
/// persists the projection acknowledgement (`remote_projection_acknowledgements` still at 0).
/// Restart recovery must restore the acknowledgement from the settlement record before starting
/// `repeat`, so `repeat` never overlaps or replays `first`'s last words.
#[test]
fn row2598_forced_cross_db_crash_between_settlement_commit_and_projection_ack() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row2598-forced-cross-db-crash", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        world
            .router
            .runtime_state()
            .delay_leased_turn_repeats_for_test(600_000);
        let first = world
            .message("work interrupted between the two stores")
            .await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let (reached, _release) =
            crate::runtime::state::remote_prompt_ending_runtime::finisher_pause::pause_before_finish(
                &first,
            );
        {
            let mut worker = world.worker.lock().unwrap();
            worker.provider_went_quiet = true;
            worker.first_run_over = true;
            worker.rest = true;
        }
        tokio::time::timeout(Duration::from_secs(10), reached.notified())
            .await
            .expect("finisher should pause right before finish_remote_prompt_record");
        // Simulate crash strictly between durable_state_store commit and operational_history_store
        // acknowledgement by deleting the acknowledgement row before restarting.
        {
            let app = world.app.lock().await;
            let op_db_path = app.operational_history_store().path().to_path_buf();
            let conn = rusqlite::Connection::open(&op_db_path)
                .expect("operational history db should open");
            let _ = conn.execute("DELETE FROM remote_projection_acknowledgements", []);
        }
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            0,
            "operational history acknowledgement must be 0 to simulate cross-DB crash"
        );

        let repeat = format!("repeat:{first}");
        let world = world.restart_home().await;
        let state = world.router.runtime_state();
        let _recovery = world
            .home
            .run(async move { state.spawn_durable_restart_recovery() })
            .await;
        world.waiting_message_runs(&repeat).await;
        world.sweep().await;
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first.clone(), repeat.clone()]);
            assert!(!worker.overlapped);
        }
        assert_eq!(home_projection_acknowledgement(&world).await, 1);
        assert_eq!(
            home_history_occurrences(&world, "late answer of the stopped turn").await,
            1,
            "first turn's last words must appear once, never replayed under repeat"
        );
        world.end().await;
    });
}

/// Queued successor after a normal end on a reused provider run (`one_run`): if the home restarts
/// while `harvest_remote_completion_observations` is still waiting on `ObserveLeasedGitAfter`,
/// the projection acknowledgement must already be persisted so the queued successor never drains
/// with `acknowledged = 0` and never gets the first turn's last words replayed under it.
#[test]
fn row2598_forced_queued_successor_after_normal_end_acknowledges_before_harvest_restart() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row2598-forced-queued-successor", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        {
            let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
                "the-one-run",
                "worker-session".to_string(),
                Some(LEASED_AGENT.to_string()),
                "managed-dev-stub".to_string(),
            );
            run.mark_running();
            let mut worker = world.worker.lock().unwrap();
            worker.one_run = Some(run);
            worker.keeps_file_changes = true;
        }
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;
        world.worker.lock().unwrap().end_first_turn_of_one_run();
        world
            .until(
                "the home asks which files the turn changed",
                Duration::from_secs(20),
                |worker| worker.file_changes_asked,
            )
            .await;
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            1,
            "projection acknowledgement must be persisted before harvest_remote_completion_observations"
        );

        let world = world.restart_home().await;
        world.worker.lock().unwrap().keeps_file_changes = false;
        let state = world.router.runtime_state();
        let _recovery = world
            .home
            .run(async move { state.spawn_durable_restart_recovery() })
            .await;
        world.waiting_message_runs(&waiting).await;
        world.sweep().await;
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first, waiting]);
            assert!(!worker.overlapped);
        }
        assert_eq!(
            home_history_occurrences(&world, "late answer of the stopped turn").await,
            1,
            "first turn's last words must not replay under the queued successor"
        );
        world.end().await;
    });
}

/// Condition 2 compatibility: a `RemotePromptSettlement` stored by v0.1.3 or main without the new
/// `projection_sequence` field must still load from SQLite and finish cleanly after restart.
#[test]
fn row2598_legacy_v013_settlement_record_without_projection_sequence_loads_and_finishes() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row2598-legacy-settlement", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        world
            .router
            .runtime_state()
            .delay_leased_turn_repeats_for_test(600_000);
        let first = world.message("legacy settlement record check").await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let (reached, _release) =
            crate::runtime::state::remote_prompt_ending_runtime::finisher_pause::pause_before_finish(
                &first,
            );
        {
            let mut worker = world.worker.lock().unwrap();
            worker.provider_went_quiet = true;
            worker.first_run_over = true;
            worker.rest = true;
        }
        tokio::time::timeout(Duration::from_secs(10), reached.notified())
            .await
            .expect("finisher should pause right before finish_remote_prompt_record");
        // Rewrite the stored SQLite settlement JSON without `projection_sequence` to match v0.1.3
        // / main records.
        {
            let app = world.app.lock().await;
            let db_path = app.durable_state_store().path().to_path_buf();
            let conn = rusqlite::Connection::open(&db_path).expect("durable state db should open");
            let raw: String = conn
                .query_row(
                    "SELECT settlement_json FROM durable_remote_prompt_settlements WHERE session_id = ?1 AND prompt_id = ?2",
                    rusqlite::params![&world.session_id, &first],
                    |row| row.get(0),
                )
                .expect("stored settlement row should exist");
            let mut json: serde_json::Value =
                serde_json::from_str(&raw).expect("settlement json should parse");
            json.as_object_mut()
                .expect("settlement json object")
                .remove("projection_sequence");
            assert!(!json
                .as_object()
                .unwrap()
                .contains_key("projection_sequence"));
            conn.execute(
                "UPDATE durable_remote_prompt_settlements SET settlement_json = ?1 WHERE session_id = ?2 AND prompt_id = ?3",
                rusqlite::params![json.to_string(), &world.session_id, &first],
            )
            .expect("legacy settlement rewrite should succeed");
        }

        let repeat = format!("repeat:{first}");
        let world = world.restart_home().await;
        {
            let app = world.app.lock().await;
            let loaded = app
                .durable_state_store()
                .pending_remote_prompt_settlement(&world.session_id, &first)
                .expect("legacy settlement should decode")
                .expect("legacy settlement should be pending before recovery");
            assert_eq!(loaded.projection_sequence, None);
        }
        let state = world.router.runtime_state();
        let _recovery = world
            .home
            .run(async move { state.spawn_durable_restart_recovery() })
            .await;
        world.waiting_message_runs(&repeat).await;
        world.sweep().await;
        {
            let app = world.app.lock().await;
            assert!(
                app.durable_state_store()
                    .pending_remote_prompt_settlement(&world.session_id, &first)
                    .unwrap()
                    .is_none(),
                "legacy settlement must finish and be removed after recovery"
            );
        }
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first.clone(), repeat.clone()]);
            assert!(!worker.overlapped);
        }
        world.end().await;
    });
}

/// If storing the projection acknowledgement fails after a completion committed, the ending must
/// stay recorded and retry automatically, and a queued waiting message must NOT start until the
/// acknowledgement is stored — never before it, never forgotten until a restart.
#[test]
fn row2598_forced_projection_ack_write_failure_retries_ending_and_starts_waiting_only_after_ack() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row2598-ack-write-failure-retry", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        {
            let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
                "the-one-run",
                "worker-session".to_string(),
                Some(LEASED_AGENT.to_string()),
                "managed-dev-stub".to_string(),
            );
            run.mark_running();
            let mut worker = world.worker.lock().unwrap();
            worker.one_run = Some(run);
        }
        let first = world.message("work whose ack fails once").await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message("waiting behind failed ack").await;

        let op_db_path = {
            let app = world.app.lock().await;
            app.operational_history_store().path().to_path_buf()
        };
        {
            let conn = rusqlite::Connection::open(&op_db_path)
                .expect("operational history db should open");
            conn.execute_batch(
                "CREATE TRIGGER fail_projection_ack_insert BEFORE INSERT ON remote_projection_acknowledgements
                 BEGIN SELECT RAISE(FAIL, 'injected projection ack failure'); END;
                 CREATE TRIGGER fail_projection_ack_update BEFORE UPDATE ON remote_projection_acknowledgements
                 BEGIN SELECT RAISE(FAIL, 'injected projection ack failure'); END;",
            )
            .expect("projection ack fault triggers should install");
        }

        world.worker.lock().unwrap().end_first_turn_of_one_run();

        // Wait until the first turn's ending is durably committed while the ack trigger is active.
        let commit_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let pending = {
                let app = world.app.lock().await;
                app.durable_state_store()
                    .pending_remote_prompt_settlement(&world.session_id, &first)
                    .expect("settlement query should succeed")
                    .is_some()
            };
            if pending {
                break;
            }
            assert!(
                tokio::time::Instant::now() < commit_deadline,
                "first turn's settlement should commit while ack write fails"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // Wait past the first retry backoff (500 ms) while the fault is still active: the waiting
        // message must NOT start before the receipt is stored.
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            0,
            "projection acknowledgement must still be 0 while fault is active"
        );
        {
            let app = world.app.lock().await;
            assert!(
                app.durable_state_store()
                    .pending_remote_prompt_settlement(&world.session_id, &first)
                    .unwrap()
                    .is_some(),
                "settlement must stay recorded while ack write fails"
            );
        }
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(
                worker.submitted,
                std::slice::from_ref(&first),
                "waiting message must never start before the projection receipt is stored"
            );
        }

        // Clear the fault without restarting the kernel: the retry must store the receipt, finish
        // the first turn's settlement, and start the waiting message.
        {
            let conn = rusqlite::Connection::open(&op_db_path)
                .expect("operational history db should open");
            conn.execute_batch(
                "DROP TRIGGER fail_projection_ack_insert;
                 DROP TRIGGER fail_projection_ack_update;",
            )
            .expect("projection ack fault triggers should drop");
        }

        world.waiting_message_runs(&waiting).await;
        let finish_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let pending = {
                let app = world.app.lock().await;
                app.durable_state_store()
                    .pending_remote_prompt_settlement(&world.session_id, &first)
                    .expect("settlement query should succeed")
                    .is_some()
            };
            if !pending {
                break;
            }
            assert!(
                tokio::time::Instant::now() < finish_deadline,
                "retried settlement must finish and be removed once ack succeeds"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            home_projection_acknowledgement(&world).await >= 1,
            "projection acknowledgement must be persisted before waiting message ran"
        );
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first, waiting]);
            assert!(!worker.overlapped);
        }
        assert_eq!(
            home_history_occurrences(&world, "late answer of the stopped turn").await,
            1,
            "first turn's last words must appear once"
        );
        world.end().await;
    });
}

/// If discharging the stopped-run note fails after a completion committed, the receipt must not be
/// stored yet and the waiting message must not start; once the write succeeds on retry, the stop
/// note is discharged, the receipt is stored, the ending finishes, and the waiting message starts.
#[test]
fn row2598_forced_stopped_run_note_write_failure_retries_ending_and_starts_waiting_only_after_ack()
{
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row2598-stop-note-write-failure-retry", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        {
            let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
                "the-one-run",
                "worker-session".to_string(),
                Some(LEASED_AGENT.to_string()),
                "managed-dev-stub".to_string(),
            );
            run.mark_running();
            let mut worker = world.worker.lock().unwrap();
            worker.one_run = Some(run);
        }
        let first = world.message("work whose stop note fails once").await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message("waiting behind failed stop note").await;

        let (binding, durable_db_path) = {
            let app = world.app.lock().await;
            let binding = app
                .agents()
                .get_agent(&world.agent_id)
                .expect("agent should exist")
                .remote_execution()
                .cloned()
                .expect("agent should be leased");
            (binding, app.durable_state_store().path().to_path_buf())
        };
        let worker_run_id = binding
            .active_worker_provider_run_id
            .clone()
            .expect("first turn should have an active worker run");
        world
            .router
            .runtime_state()
            .open_worker_stop_obligation(
                &world.session_id,
                &world.agent_id,
                &binding,
                &first,
                &worker_run_id,
            )
            .expect("worker stop obligation should open");
        {
            let conn =
                rusqlite::Connection::open(&durable_db_path).expect("durable state db should open");
            conn.execute_batch(
                "CREATE TRIGGER fail_stop_obligation_discharge BEFORE DELETE ON agent_worker_stop_obligations
                 BEGIN SELECT RAISE(FAIL, 'injected stop discharge failure'); END;",
            )
            .expect("stop discharge fault trigger should install");
        }

        world.worker.lock().unwrap().end_first_turn_of_one_run();

        let commit_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let pending = {
                let app = world.app.lock().await;
                app.durable_state_store()
                    .pending_remote_prompt_settlement(&world.session_id, &first)
                    .expect("settlement query should succeed")
                    .is_some()
            };
            if pending {
                break;
            }
            assert!(
                tokio::time::Instant::now() < commit_deadline,
                "first turn's settlement should commit while stop discharge fails"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        tokio::time::sleep(Duration::from_millis(800)).await;
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            0,
            "projection acknowledgement must not be stored while stop-note discharge fails"
        );
        {
            let app = world.app.lock().await;
            assert!(
                app.durable_state_store()
                    .unstopped_worker_runs()
                    .unwrap()
                    .iter()
                    .any(|run| run.home_prompt_id == first),
                "worker stop obligation must remain open while discharge fails"
            );
        }
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(
                worker.submitted,
                std::slice::from_ref(&first),
                "waiting message must never start while stop-note discharge fails"
            );
        }

        // Remove the fault without restarting: retry discharges the stop note, stores the receipt,
        // finishes settlement, and starts the waiting message.
        {
            let conn =
                rusqlite::Connection::open(&durable_db_path).expect("durable state db should open");
            conn.execute_batch("DROP TRIGGER fail_stop_obligation_discharge;")
                .expect("stop discharge fault trigger should drop");
        }

        world.waiting_message_runs(&waiting).await;
        let finish_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let (pending_settlement, open_stop) = {
                let app = world.app.lock().await;
                (
                    app.durable_state_store()
                        .pending_remote_prompt_settlement(&world.session_id, &first)
                        .unwrap()
                        .is_some(),
                    app.durable_state_store()
                        .unstopped_worker_runs()
                        .unwrap()
                        .iter()
                        .any(|run| run.home_prompt_id == first),
                )
            };
            if !pending_settlement && !open_stop {
                break;
            }
            assert!(
                tokio::time::Instant::now() < finish_deadline,
                "retried ending must discharge stop obligation and finish settlement"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(home_projection_acknowledgement(&world).await >= 1);
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first, waiting]);
            assert!(!worker.overlapped);
        }
        world.end().await;
    });
}

/// An unaccepted projection (`!outcome.accepted`) must NOT store a projection receipt when nothing
/// was stored, unless `note_completions_of_stopped_runs` actually discharged a stopped-run note.
#[test]
fn row2598_unaccepted_projection_does_not_acknowledge_unless_stopped_run_note_written() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row2598-unaccepted-no-ack", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let binding = {
            let app = world.app.lock().await;
            app.agents()
                .get_agent(&world.agent_id)
                .expect("agent should exist")
                .remote_execution()
                .cloned()
                .expect("agent should be leased")
        };
        let state = world.router.runtime_state();
        let make_event = || crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
            home_session_id: world.session_id.clone(),
            home_agent_id: world.agent_id.clone(),
            provider_run_id: "unmatched-worker-run".to_string(),
            provider_run: None,
            prompts: Vec::new(),
            output_chunks: Vec::new(),
            notices: Vec::new(),
            completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
                model_usage: Vec::new(),
                background_notifications: Vec::new(),
                owner_cancellations_delivered: false,
                failure: None,
                message_id: "stopped-turn-completion".to_string(),
                completed_at_ms: 1,
                home_prompt_id: Some("stopped-prompt-1".to_string()),
                provider_termination: None,
            }],
        };
        let make_authority = || crate::runtime::relay_peer_authority::RemoteProjectionAuthority {
            peer: crate::runtime::relay_peer_authority::test_peer_authority(
                &binding.worker_kernel_id,
            ),
            expected_binding: Some(binding.clone()),
            expected_prompt_id: None,
            held_provider_run_id: None,
        };

        // Case A: agent is idle and has NO open stop obligation -> outcome is not accepted and no
        // stopped-run note is written -> receipt MUST NOT be stored.
        let applied = state
            .project_drained_remote_runtime_projection(
                make_authority(),
                make_event(),
                chariox_kernel_state::runtime::state::relay_peer_runtime_state::DrainedProjectionAcknowledgement {
                    binding: binding.clone(),
                    sequence: Some(7),
                    note_stopped_completions: true,
                },
            )
            .await
            .expect("unaccepted projection should return cleanly");
        assert!(applied);
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            0,
            "unaccepted projection with no stopped-run note must not store a receipt"
        );

        // Case B: agent is still idle (`!outcome.accepted`), but an open stop obligation matches
        // the completion -> stopped-run note IS discharged -> receipt IS stored.
        state
            .open_worker_stop_obligation(
                &world.session_id,
                &world.agent_id,
                &binding,
                "stopped-prompt-1",
                "unmatched-worker-run",
            )
            .expect("worker stop obligation should open");
        let applied = state
            .project_drained_remote_runtime_projection(
                make_authority(),
                make_event(),
                chariox_kernel_state::runtime::state::relay_peer_runtime_state::DrainedProjectionAcknowledgement {
                    binding: binding.clone(),
                    sequence: Some(7),
                    note_stopped_completions: true,
                },
            )
            .await
            .expect("stopped-run note projection should return cleanly");
        assert!(applied);
        {
            let app = world.app.lock().await;
            assert!(
                !app.durable_state_store()
                    .unstopped_worker_runs()
                    .unwrap()
                    .iter()
                    .any(|run| run.home_prompt_id == "stopped-prompt-1"),
                "stopped-run obligation must be discharged"
            );
        }
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            7,
            "receipt must be stored once the stopped-run note was written"
        );
        world.end().await;
    });
}

async fn home_operational_projection_acknowledgement(world: &StopWorld) -> u64 {
    let app = world.app.lock().await;
    let binding = app
        .agents()
        .get_agent(&world.agent_id)
        .expect("agent should exist")
        .remote_execution()
        .cloned()
        .expect("agent should be leased");
    let delivery_key = format!("{}:{}", binding.worker_kernel_id, binding.leased_agent_id);
    app.operational_history_store()
        .load_remote_projection_acknowledgement(&delivery_key)
        .expect("operational projection acknowledgement should load")
}

/// Row 3096 forced order 1: rest of the first turn IS read and committed before the home stops
/// while its repeat is queued. The home must already have persisted the projection acknowledgement
/// before restart, and after restart `repeat` must not overlap or replay `first`'s last words.
#[test]
fn row3096_forced_rest_read_before_stop_acknowledges_before_restart() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row3096-forced-read-before-stop", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        world
            .router
            .runtime_state()
            .delay_leased_turn_repeats_for_test(600_000);
        let first = world.message("work interrupted after rest is read").await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        {
            let mut worker = world.worker.lock().unwrap();
            worker.provider_went_quiet = true;
            worker.first_run_over = true;
            worker.rest = true;
        }
        let repeat = format!("repeat:{first}");
        let started = Instant::now();
        loop {
            let waits = world
                .app
                .lock()
                .await
                .prompt_owner_peek_next_queued_prompt(&world.session_id, &world.agent_id)
                .expect("the home's queue should be readable");
            if waits.is_some_and(|prompt| prompt.id() == repeat) {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the home plans no repeat"
            );
            sleep(Duration::from_millis(20)).await;
        }
        assert!(
            world.worker.lock().unwrap().rest_sent,
            "rest of first turn must already have been sent before stop"
        );
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            1,
            "projection acknowledgement must already be persisted once words and turn end are stored"
        );

        let world = world.restart_home().await;
        let state = world.router.runtime_state();
        let _recovery = world
            .home
            .run(async move { state.spawn_durable_restart_recovery() })
            .await;
        world.waiting_message_runs(&repeat).await;
        world.sweep().await;
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first.clone(), repeat.clone()]);
            assert!(!worker.overlapped);
        }
        assert_eq!(world.active().await, Some(repeat));
        assert_eq!(
            home_history_occurrences(&world, "late answer of the stopped turn").await,
            1,
            "first turn's last words must appear once in home history"
        );
        world.end().await;
    });
}

/// Row 3096 forced order 2: rest of the first turn is NOT read before the home stops (`worker.away`
/// prevents any drain before restart). After restart, the home must fetch and acknowledge `rest`
/// before `repeat` starts, preserving the first turn's last words with zero overlap.
#[test]
fn row3096_forced_rest_not_read_before_stop_fetches_rest_and_acknowledges_before_repeat() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row3096-forced-unread-before-stop", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message("work interrupted before rest is read").await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        {
            let mut worker = world.worker.lock().unwrap();
            worker.away = true;
            worker.provider_went_quiet = true;
            worker.first_run_over = true;
            worker.rest = true;
        }
        assert!(
            !world.worker.lock().unwrap().rest_sent,
            "rest of first turn must not be read before stop"
        );
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            0,
            "acknowledgement must stay 0 before rest is read and stored"
        );

        let repeat = format!("repeat:{first}");
        let world = world.restart_home().await;
        world.worker.lock().unwrap().away = false;
        let state = world.router.runtime_state();
        let _recovery = world
            .home
            .run(async move { state.spawn_durable_restart_recovery() })
            .await;
        world.waiting_message_runs(&repeat).await;
        world.sweep().await;
        {
            let worker = world.worker.lock().unwrap();
            assert!(
                worker.rest_sent,
                "restarted home must fetch rest of first turn"
            );
            assert_eq!(worker.submitted, [first.clone(), repeat.clone()]);
            assert!(!worker.overlapped);
        }
        assert_eq!(home_projection_acknowledgement(&world).await, 1);
        assert_eq!(
            home_history_occurrences(&world, "late answer of the stopped turn").await,
            1,
            "first turn's last words must be preserved once in home history"
        );
        world.end().await;
    });
}

/// Row 3096 cross-DB crash: simulates a crash strictly AFTER `durable_state_store` commits the
/// prompt-state ending (with `acknowledged_projection_sequence`) and BEFORE
/// `operational_history_store` persists the projection acknowledgement. Restart replay must
/// restore the acknowledgement before starting `repeat`, so `repeat` never overlaps or replays
/// `first`'s last words.
#[test]
fn row3096_forced_cross_db_crash_between_durable_commit_and_projection_ack() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row3096-forced-cross-db-crash", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        world
            .router
            .runtime_state()
            .delay_leased_turn_repeats_for_test(600_000);
        let first = world
            .message("work interrupted between the two stores")
            .await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        {
            let mut worker = world.worker.lock().unwrap();
            worker.provider_went_quiet = true;
            worker.first_run_over = true;
            worker.rest = true;
        }
        let repeat = format!("repeat:{first}");
        let started = Instant::now();
        loop {
            let waits = world
                .app
                .lock()
                .await
                .prompt_owner_peek_next_queued_prompt(&world.session_id, &world.agent_id)
                .expect("the home's queue should be readable");
            if waits.is_some_and(|prompt| prompt.id() == repeat) {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the home plans no repeat"
            );
            sleep(Duration::from_millis(20)).await;
        }
        // Simulate crash strictly between durable_state_store commit and operational_history_store
        // acknowledgement by deleting the acknowledgement row before restarting.
        {
            let app = world.app.lock().await;
            let op_db_path = app.operational_history_store().path().to_path_buf();
            let conn = rusqlite::Connection::open(&op_db_path)
                .expect("operational history db should open");
            let _ = conn.execute("DELETE FROM remote_projection_acknowledgements", []);
        }
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            0,
            "operational history acknowledgement must be 0 to simulate cross-DB crash"
        );

        let world = world.restart_home().await;
        let state = world.router.runtime_state();
        let _recovery = world
            .home
            .run(async move { state.spawn_durable_restart_recovery() })
            .await;
        world.waiting_message_runs(&repeat).await;
        world.sweep().await;
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first.clone(), repeat.clone()]);
            assert!(!worker.overlapped);
        }
        assert_eq!(home_projection_acknowledgement(&world).await, 1);
        assert_eq!(
            home_history_occurrences(&world, "late answer of the stopped turn").await,
            1,
            "first turn's last words must appear once, never replayed under repeat"
        );
        world.end().await;
    });
}

/// Queued successor after a normal end on a reused provider run (`one_run`): if the home restarts
/// while `harvest_remote_completion_observations` is still waiting on `ObserveLeasedGitAfter`,
/// the projection acknowledgement must already be persisted so the queued successor never drains
/// with `acknowledged = 0` and never gets the first turn's last words replayed under it.
#[test]
fn row3096_forced_queued_successor_after_normal_end_acknowledges_before_harvest_restart() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row3096-forced-queued-successor", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        {
            let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
                "the-one-run",
                "worker-session".to_string(),
                Some(LEASED_AGENT.to_string()),
                "managed-dev-stub".to_string(),
            );
            run.mark_running();
            let mut worker = world.worker.lock().unwrap();
            worker.one_run = Some(run);
            worker.keeps_file_changes = true;
        }
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;
        world.worker.lock().unwrap().end_first_turn_of_one_run();
        world
            .until(
                "the home asks which files the turn changed",
                Duration::from_secs(20),
                |worker| worker.file_changes_asked,
            )
            .await;
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            1,
            "projection acknowledgement must be persisted before harvest_remote_completion_observations"
        );

        let world = world.restart_home().await;
        world.worker.lock().unwrap().keeps_file_changes = false;
        let state = world.router.runtime_state();
        let _recovery = world
            .home
            .run(async move { state.spawn_durable_restart_recovery() })
            .await;
        world.waiting_message_runs(&waiting).await;
        world.sweep().await;
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first, waiting]);
            assert!(!worker.overlapped);
        }
        assert_eq!(
            home_history_occurrences(&world, "late answer of the stopped turn").await,
            1,
            "first turn's last words must not replay under the queued successor"
        );
        world.end().await;
    });
}

/// If storing the projection acknowledgement fails after a completion committed, the ending must
/// retry automatically and a queued waiting message must NOT start until the acknowledgement is
/// stored — never before it, never forgotten until a restart.
#[test]
fn row3096_forced_projection_ack_write_failure_retries_and_starts_waiting_only_after_ack() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row3096-ack-write-failure-retry", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        {
            let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
                "the-one-run",
                "worker-session".to_string(),
                Some(LEASED_AGENT.to_string()),
                "managed-dev-stub".to_string(),
            );
            run.mark_running();
            let mut worker = world.worker.lock().unwrap();
            worker.one_run = Some(run);
        }
        let first = world.message("work whose ack fails once").await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message("waiting behind failed ack").await;

        let op_db_path = {
            let app = world.app.lock().await;
            app.operational_history_store().path().to_path_buf()
        };
        {
            let conn = rusqlite::Connection::open(&op_db_path)
                .expect("operational history db should open");
            conn.execute_batch(
                "CREATE TRIGGER fail_projection_ack_insert BEFORE INSERT ON remote_projection_acknowledgements
                 BEGIN SELECT RAISE(FAIL, 'injected projection ack failure'); END;
                 CREATE TRIGGER fail_projection_ack_update BEFORE UPDATE ON remote_projection_acknowledgements
                 BEGIN SELECT RAISE(FAIL, 'injected projection ack failure'); END;",
            )
            .expect("projection ack fault triggers should install");
        }

        world.worker.lock().unwrap().end_first_turn_of_one_run();

        // Wait until the first turn's ending is durably committed while the ack trigger is active.
        let commit_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if world.active().await.as_deref() != Some(first.as_str()) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < commit_deadline,
                "first turn's ending should commit while ack write fails"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // Wait past the first retry backoff (500 ms) while the fault is still active: the waiting
        // message must NOT start before the receipt is stored.
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            0,
            "projection acknowledgement must still be 0 while fault is active"
        );
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(
                worker.submitted,
                std::slice::from_ref(&first),
                "waiting message must never start before the projection receipt is stored"
            );
        }

        // Clear the fault without restarting the kernel: the retry must store the receipt and
        // start the waiting message.
        {
            let conn = rusqlite::Connection::open(&op_db_path)
                .expect("operational history db should open");
            conn.execute_batch(
                "DROP TRIGGER fail_projection_ack_insert;
                 DROP TRIGGER fail_projection_ack_update;",
            )
            .expect("projection ack fault triggers should drop");
        }

        world.waiting_message_runs(&waiting).await;
        assert!(
            home_projection_acknowledgement(&world).await >= 1,
            "projection acknowledgement must be persisted before waiting message ran"
        );
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first, waiting]);
            assert!(!worker.overlapped);
        }
        assert_eq!(
            home_history_occurrences(&world, "late answer of the stopped turn").await,
            1,
            "first turn's last words must appear once"
        );
        world.end().await;
    });
}

/// If discharging the stopped-run note fails after a completion committed, the receipt must not be
/// stored yet and the waiting message must not start; once the write succeeds on retry, the stop
/// note is discharged, the receipt is stored, and the waiting message starts.
#[test]
fn row3096_forced_stopped_run_note_write_failure_retries_and_starts_waiting_only_after_ack() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row3096-stop-note-write-failure-retry", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        {
            let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
                "the-one-run",
                "worker-session".to_string(),
                Some(LEASED_AGENT.to_string()),
                "managed-dev-stub".to_string(),
            );
            run.mark_running();
            let mut worker = world.worker.lock().unwrap();
            worker.one_run = Some(run);
        }
        let first = world.message("work whose stop note fails once").await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message("waiting behind failed stop note").await;

        let (binding, durable_db_path) = {
            let app = world.app.lock().await;
            let binding = app
                .agents()
                .get_agent(&world.agent_id)
                .expect("agent should exist")
                .remote_execution()
                .cloned()
                .expect("agent should be leased");
            (binding, app.durable_state_store().path().to_path_buf())
        };
        let worker_run_id = binding
            .active_worker_provider_run_id
            .clone()
            .expect("first turn should have an active worker run");
        world
            .router
            .runtime_state()
            .open_worker_stop_obligation(
                &world.session_id,
                &world.agent_id,
                &binding,
                &first,
                &worker_run_id,
            )
            .expect("worker stop obligation should open");
        {
            let conn =
                rusqlite::Connection::open(&durable_db_path).expect("durable state db should open");
            conn.execute_batch(
                "CREATE TRIGGER fail_stop_obligation_discharge BEFORE DELETE ON agent_worker_stop_obligations
                 BEGIN SELECT RAISE(FAIL, 'injected stop discharge failure'); END;",
            )
            .expect("stop discharge fault trigger should install");
        }

        world.worker.lock().unwrap().end_first_turn_of_one_run();

        let commit_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if world.active().await.as_deref() != Some(first.as_str()) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < commit_deadline,
                "first turn's ending should commit while stop discharge fails"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        tokio::time::sleep(Duration::from_millis(800)).await;
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            0,
            "projection acknowledgement must not be stored while stop-note discharge fails"
        );
        {
            let app = world.app.lock().await;
            assert!(
                app.durable_state_store()
                    .unstopped_worker_runs()
                    .unwrap()
                    .iter()
                    .any(|run| run.home_prompt_id == first),
                "worker stop obligation must remain open while discharge fails"
            );
        }
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(
                worker.submitted,
                std::slice::from_ref(&first),
                "waiting message must never start while stop-note discharge fails"
            );
        }

        // Remove the fault without restarting: retry discharges the stop note, stores the receipt,
        // and starts the waiting message.
        {
            let conn =
                rusqlite::Connection::open(&durable_db_path).expect("durable state db should open");
            conn.execute_batch("DROP TRIGGER fail_stop_obligation_discharge;")
                .expect("stop discharge fault trigger should drop");
        }

        world.waiting_message_runs(&waiting).await;
        let finish_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let open_stop = {
                let app = world.app.lock().await;
                app.durable_state_store()
                    .unstopped_worker_runs()
                    .unwrap()
                    .iter()
                    .any(|run| run.home_prompt_id == first)
            };
            if !open_stop {
                break;
            }
            assert!(
                tokio::time::Instant::now() < finish_deadline,
                "retried ending must discharge stop obligation"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(home_projection_acknowledgement(&world).await >= 1);
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first, waiting]);
            assert!(!worker.overlapped);
        }
        world.end().await;
    });
}

/// An unaccepted projection (`!outcome.accepted`) must NOT store a projection receipt when nothing
/// was stored, unless `note_completions_of_stopped_runs` actually discharged a stopped-run note.
#[test]
fn row3096_unaccepted_projection_does_not_acknowledge_unless_stopped_run_note_written() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row3096-unaccepted-no-ack", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let binding = {
            let app = world.app.lock().await;
            app.agents()
                .get_agent(&world.agent_id)
                .expect("agent should exist")
                .remote_execution()
                .cloned()
                .expect("agent should be leased")
        };
        let state = world.router.runtime_state();
        let make_event = || crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
            home_session_id: world.session_id.clone(),
            home_agent_id: world.agent_id.clone(),
            provider_run_id: "unmatched-worker-run".to_string(),
            provider_run: None,
            prompts: Vec::new(),
            output_chunks: Vec::new(),
            notices: Vec::new(),
            completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
                model_usage: Vec::new(),
                background_notifications: Vec::new(),
                owner_cancellations_delivered: false,
                failure: None,
                message_id: "stopped-turn-completion".to_string(),
                completed_at_ms: 1,
                home_prompt_id: Some("stopped-prompt-1".to_string()),
                provider_termination: None,
            }],
        };
        let make_authority = || crate::runtime::relay_peer_authority::RemoteProjectionAuthority {
            peer: crate::runtime::relay_peer_authority::test_peer_authority(
                &binding.worker_kernel_id,
            ),
            expected_binding: Some(binding.clone()),
            expected_prompt_id: None,
            held_provider_run_id: None,
        };

        // Case A: agent is idle and has NO open stop obligation -> outcome is not accepted and no
        // stopped-run note is written -> receipt MUST NOT be stored.
        let applied = state
            .project_drained_remote_runtime_projection(
                make_authority(),
                make_event(),
                chariox_kernel_state::runtime::state::relay_peer_runtime_state::DrainedProjectionAcknowledgement {
                    binding: binding.clone(),
                    sequence: Some(7),
                    note_stopped_completions: true,
                },
            )
            .await
            .expect("unaccepted projection should return cleanly");
        assert!(applied);
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            0,
            "unaccepted projection with no stopped-run note must not store a receipt"
        );

        // Case B: agent is still idle (`!outcome.accepted`), but an open stop obligation matches
        // the completion -> stopped-run note IS discharged -> receipt IS stored.
        state
            .open_worker_stop_obligation(
                &world.session_id,
                &world.agent_id,
                &binding,
                "stopped-prompt-1",
                "unmatched-worker-run",
            )
            .expect("worker stop obligation should open");
        let applied = state
            .project_drained_remote_runtime_projection(
                make_authority(),
                make_event(),
                chariox_kernel_state::runtime::state::relay_peer_runtime_state::DrainedProjectionAcknowledgement {
                    binding: binding.clone(),
                    sequence: Some(7),
                    note_stopped_completions: true,
                },
            )
            .await
            .expect("stopped-run note projection should return cleanly");
        assert!(applied);
        {
            let app = world.app.lock().await;
            assert!(
                !app.durable_state_store()
                    .unstopped_worker_runs()
                    .unwrap()
                    .iter()
                    .any(|run| run.home_prompt_id == "stopped-prompt-1"),
                "stopped-run obligation must be discharged"
            );
        }
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            7,
            "receipt must be stored once the stopped-run note was written"
        );
        world.end().await;
    });
}

/// Review findings 1 & 3 (PR #4973):
/// (A) When an unaccepted projection discharges a stopped-run obligation and the subsequent
///     acknowledgement write fails transiently, the retry preserves `already_noted_stopped` and
///     still persists the acknowledgement once the fault clears — while repeated redeliveries
///     deduplicate to a single in-flight retry task.
/// (B) When a crash falls between discharging the stopped-run obligation in `state.db` and
///     persisting the acknowledgement in `operational.db`, setting `kernel_stopping` exits the
///     retry loop cleanly and restart replay restores the monotonic acknowledgement from `state.db`.
#[test]
fn row3096_discharged_stop_preserves_ack_across_transient_failure_dedup_and_crash() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row3096-stop-ack-retry-and-crash", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let (binding, op_db_path) = {
            let app = world.app.lock().await;
            let binding = app
                .agents()
                .get_agent(&world.agent_id)
                .expect("agent should exist")
                .remote_execution()
                .cloned()
                .expect("agent should be leased");
            (
                binding,
                app.operational_history_store().path().to_path_buf(),
            )
        };
        let state = world.router.runtime_state();
        let make_event = |prompt_id: &str| {
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: world.session_id.clone(),
                home_agent_id: world.agent_id.clone(),
                provider_run_id: "unmatched-worker-run".to_string(),
                provider_run: None,
                prompts: Vec::new(),
                output_chunks: Vec::new(),
                notices: Vec::new(),
                completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
                    model_usage: Vec::new(),
                    background_notifications: Vec::new(),
                    owner_cancellations_delivered: false,
                    failure: None,
                    message_id: format!("completion-{prompt_id}"),
                    completed_at_ms: 1,
                    home_prompt_id: Some(prompt_id.to_string()),
                    provider_termination: None,
                }],
            }
        };
        let make_authority = || crate::runtime::relay_peer_authority::RemoteProjectionAuthority {
            peer: crate::runtime::relay_peer_authority::test_peer_authority(
                &binding.worker_kernel_id,
            ),
            expected_binding: Some(binding.clone()),
            expected_prompt_id: None,
            held_provider_run_id: None,
        };

        // Case A: unaccepted stop discharge + transient ack write failure + retry dedup.
        state
            .acknowledge_remote_projection(&binding, 0)
            .expect("projection acknowledgement schema should initialize");
        state
            .open_worker_stop_obligation(
                &world.session_id,
                &world.agent_id,
                &binding,
                "stopped-prompt-retry",
                "unmatched-worker-run",
            )
            .expect("worker stop obligation should open");
        {
            let conn = rusqlite::Connection::open(&op_db_path).expect("op db should open");
            conn.execute_batch(
                "CREATE TRIGGER fail_stop_ack_insert BEFORE INSERT ON remote_projection_acknowledgements
                 BEGIN SELECT RAISE(FAIL, 'injected ack insert failure'); END;
                 CREATE TRIGGER fail_stop_ack_update BEFORE UPDATE ON remote_projection_acknowledgements
                 BEGIN SELECT RAISE(FAIL, 'injected ack update failure'); END;",
            )
            .expect("ack fault triggers should install");
        }
        let first_err = state
            .project_drained_remote_runtime_projection(
                make_authority(),
                make_event("stopped-prompt-retry"),
                chariox_kernel_state::runtime::state::relay_peer_runtime_state::DrainedProjectionAcknowledgement {
                    binding: binding.clone(),
                    sequence: Some(11),
                    note_stopped_completions: true,
                },
            )
            .await;
        assert!(first_err.is_err(), "ack write must fail under trigger");
        {
            let app = world.app.lock().await;
            assert!(
                !app.durable_state_store()
                    .unstopped_worker_runs()
                    .unwrap()
                    .iter()
                    .any(|run| run.home_prompt_id == "stopped-prompt-retry"),
                "stop obligation was already discharged in state.db before ack failed"
            );
        }
        assert_eq!(home_operational_projection_acknowledgement(&world).await, 0);
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            11,
            "state.db stop-ack floor must immediately protect live drains"
        );

        // Redelivering while the fault persists must not spawn a duplicate retry task.
        let _ = state
            .project_drained_remote_runtime_projection(
                make_authority(),
                make_event("stopped-prompt-retry"),
                chariox_kernel_state::runtime::state::relay_peer_runtime_state::DrainedProjectionAcknowledgement {
                    binding: binding.clone(),
                    sequence: Some(11),
                    note_stopped_completions: true,
                },
            )
            .await;
        assert_eq!(
            state.owned.projection_retry_probe.len(),
            1,
            "repeated redeliveries must coalesce to one in-flight retry task"
        );

        // Clear the fault without restarting: retry must still persist sequence 11 into
        // operational.db even though `note_completions_of_stopped_runs` already discharged the stop.
        {
            let conn = rusqlite::Connection::open(&op_db_path).expect("op db should open");
            conn.execute_batch(
                "DROP TRIGGER fail_stop_ack_insert; DROP TRIGGER fail_stop_ack_update;",
            )
            .expect("ack fault triggers should drop");
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if home_operational_projection_acknowledgement(&world).await == 11
                && state.owned.projection_retry_probe.is_empty()
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "discharged stop retry must persist sequence 11 into operational.db and clear retry guard"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // Case B: cross-DB crash between stop discharge in state.db and ack in operational.db,
        // plus clean retry exit on `kernel_stopping`.
        state
            .open_worker_stop_obligation(
                &world.session_id,
                &world.agent_id,
                &binding,
                "stopped-prompt-crash",
                "unmatched-worker-run",
            )
            .expect("second worker stop obligation should open");
        {
            let conn = rusqlite::Connection::open(&op_db_path).expect("op db should open");
            conn.execute_batch(
                "CREATE TRIGGER fail_stop_ack_insert BEFORE INSERT ON remote_projection_acknowledgements
                 BEGIN SELECT RAISE(FAIL, 'injected ack insert failure'); END;
                 CREATE TRIGGER fail_stop_ack_update BEFORE UPDATE ON remote_projection_acknowledgements
                 BEGIN SELECT RAISE(FAIL, 'injected ack update failure'); END;",
            )
            .expect("ack fault triggers should reinstall");
        }
        let crash_err = state
            .project_drained_remote_runtime_projection(
                make_authority(),
                make_event("stopped-prompt-crash"),
                chariox_kernel_state::runtime::state::relay_peer_runtime_state::DrainedProjectionAcknowledgement {
                    binding: binding.clone(),
                    sequence: Some(15),
                    note_stopped_completions: true,
                },
            )
            .await;
        assert!(crash_err.is_err());
        assert_eq!(
            home_operational_projection_acknowledgement(&world).await,
            11
        );
        assert_eq!(home_projection_acknowledgement(&world).await, 15);
        assert!(state
            .owned
            .projection_retry_probe
            .contains_sequenced(&world.agent_id, 15));

        // Setting `kernel_stopping` must exit the retry loop cleanly and release its guard.
        state
            .owned
            .kernel_stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let stop_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if state.owned.projection_retry_probe.is_empty() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < stop_deadline,
                "ack retry task must exit when kernel_stopping is set"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        {
            let conn = rusqlite::Connection::open(&op_db_path).expect("op db should open");
            conn.execute_batch(
                "DROP TRIGGER fail_stop_ack_insert; DROP TRIGGER fail_stop_ack_update;",
            )
            .expect("ack fault triggers should drop before restart");
        }
        drop(state);
        let world = world.restart_home().await;
        assert_eq!(
            home_operational_projection_acknowledgement(&world).await,
            15,
            "restart replay must restore monotonic projection ack into operational.db"
        );
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            15,
            "restart replay must restore monotonic projection ack persisted with stop discharge"
        );
        world.end().await;
    });
}

/// Review finding 2 (PR #4973): when a retried projection acknowledgement succeeds and a
/// secondary post-ack write (`record_background_answer_turn`) fails transiently inside
/// `finish_applied_remote_runtime_projection`, promoted Turn 2 must still dispatch and never be
/// dropped/stranded.
#[test]
fn row3096_retried_post_ack_error_still_dispatches_promoted_waiting_message() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row3096-post-ack-error-no-strand", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;
        let (binding, durable_db_path, op_db_path) = {
            let app = world.app.lock().await;
            let binding = app
                .agents()
                .get_agent(&world.agent_id)
                .expect("agent should exist")
                .remote_execution()
                .cloned()
                .expect("agent should be leased");
            (
                binding,
                app.durable_state_store().path().to_path_buf(),
                app.operational_history_store().path().to_path_buf(),
            )
        };
        let worker_run_id = binding
            .active_worker_provider_run_id
            .clone()
            .expect("first turn should have an active worker run");

        // Block BOTH projection ack (forcing retry) AND background-notification event insert
        // (forcing `record_background_answer_turn` to error inside the retried post-ack path).
        {
            let conn = rusqlite::Connection::open(&op_db_path).expect("op db should open");
            conn.execute_batch(
                "CREATE TRIGGER fail_post_ack_insert BEFORE INSERT ON remote_projection_acknowledgements
                 BEGIN SELECT RAISE(FAIL, 'injected ack failure'); END;",
            )
            .expect("ack trigger should install");
        }
        {
            let conn = rusqlite::Connection::open(&durable_db_path).expect("state db should open");
            conn.execute_batch(
                "CREATE TRIGGER fail_bg_notif_insert BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = 'provider.prompt.background_notifications'
                 BEGIN SELECT RAISE(FAIL, 'injected bg notification failure'); END;",
            )
            .expect("bg notification trigger should install");
        }

        let state = world.router.runtime_state();
        let authority = crate::runtime::relay_peer_authority::RemoteProjectionAuthority {
            peer: crate::runtime::relay_peer_authority::test_peer_authority(
                &binding.worker_kernel_id,
            ),
            expected_binding: Some(binding.clone()),
            expected_prompt_id: None,
            held_provider_run_id: None,
        };
        let event = crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
            home_session_id: world.session_id.clone(),
            home_agent_id: world.agent_id.clone(),
            provider_run_id: worker_run_id.clone(),
            provider_run: None,
            prompts: Vec::new(),
            output_chunks: Vec::new(),
            notices: Vec::new(),
            completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
                model_usage: Vec::new(),
                background_notifications: vec![crate::provider::ProviderBackgroundNotification {
                    tool_use_id: Some("bg-tool-1".to_string()),
                    task_id: None,
                }],
                owner_cancellations_delivered: false,
                failure: None,
                message_id: "completion-first-with-bg".to_string(),
                completed_at_ms: 1,
                home_prompt_id: Some(first.clone()),
                provider_termination: None,
            }],
        };

        let result = state
            .project_drained_remote_runtime_projection(
                authority,
                event,
                chariox_kernel_state::runtime::state::relay_peer_runtime_state::DrainedProjectionAcknowledgement {
                    binding: binding.clone(),
                    sequence: Some(9),
                    note_stopped_completions: true,
                },
            )
            .await;
        assert!(result.is_err(), "ack failure must defer post-ack to retry");
        assert_eq!(home_projection_acknowledgement(&world).await, 0);
        assert_eq!(
            world.worker.lock().unwrap().submitted,
            std::slice::from_ref(&first),
            "promoted waiting message must not dispatch before ack succeeds"
        );

        // Allow the worker to accept the next prompt once dispatched, and clear ONLY the ack fault
        // while keeping `fail_bg_notif_insert` active so `record_background_answer_turn` still fails.
        world.worker.lock().unwrap().first_run_over = true;
        {
            let conn = rusqlite::Connection::open(&op_db_path).expect("op db should open");
            conn.execute_batch("DROP TRIGGER fail_post_ack_insert;")
                .expect("ack trigger should drop");
        }

        world.waiting_message_runs(&waiting).await;
        assert_eq!(home_projection_acknowledgement(&world).await, 9);
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first, waiting]);
            assert!(!worker.overlapped);
        }
        {
            let conn = rusqlite::Connection::open(&durable_db_path).expect("state db should open");
            conn.execute_batch("DROP TRIGGER fail_bg_notif_insert;")
                .expect("bg notification trigger should drop");
        }
        world.end().await;
    });
}

/// Finding 1 (RED before this fix):
/// Neither a notification completion (`notification-complete:...`), a mismatched worker run/lease,
/// nor a completion for a turn that is still active (unsettled) at home may discharge a stop
/// obligation or advance the projection acknowledgement.
#[test]
fn row3096_notification_and_unsettled_turn_never_discharge_stop_or_ack() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row3096-no-premature-stop-discharge", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let binding = {
            let app = world.app.lock().await;
            app.agents()
                .get_agent(&world.agent_id)
                .expect("agent should exist")
                .remote_execution()
                .cloned()
                .expect("agent should be leased")
        };
        let state = world.router.runtime_state();
        let make_authority = |expected_prompt_id: Option<String>| {
            crate::runtime::relay_peer_authority::RemoteProjectionAuthority {
                peer: crate::runtime::relay_peer_authority::test_peer_authority(
                    &binding.worker_kernel_id,
                ),
                expected_binding: Some(binding.clone()),
                expected_prompt_id,
                held_provider_run_id: None,
            }
        };

        // 1a. Unsettled active turn at home with an open stop obligation: an unaccepted projection
        //     carrying that prompt's completion must NOT discharge the stop or persist ack.
        //     Run this first while no other fake stop obligations block prompt dispatch.
        let active_prompt = world.message("still active at home").await;
        wait_for_home_remote_prompt_receipt(
            &world.app,
            &world.session_id,
            &world.agent_id,
            &active_prompt,
        )
        .await;
        let active_binding = {
            let app = world.app.lock().await;
            app.agents()
                .get_agent(&world.agent_id)
                .expect("agent should exist")
                .remote_execution()
                .cloned()
                .expect("agent should be leased")
        };
        let active_run_id = active_binding
            .active_worker_provider_run_id
            .clone()
            .expect("active turn should have worker run id");
        state
            .open_worker_stop_obligation(
                &world.session_id,
                &world.agent_id,
                &active_binding,
                &active_prompt,
                &active_run_id,
            )
            .expect("stop obligation for unsettled turn should open");
        let unsettled_event =
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: world.session_id.clone(),
                home_agent_id: world.agent_id.clone(),
                provider_run_id: active_run_id.clone(),
                provider_run: None,
                prompts: Vec::new(),
                output_chunks: Vec::new(),
                notices: Vec::new(),
                completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
                    model_usage: Vec::new(),
                    background_notifications: Vec::new(),
                    owner_cancellations_delivered: false,
                    failure: None,
                    message_id: "completion-unsettled".to_string(),
                    completed_at_ms: 3,
                    home_prompt_id: Some(active_prompt.clone()),
                    provider_termination: None,
                }],
            };
        state
            .project_drained_remote_runtime_projection(
                make_authority(Some("different-expected-prompt".to_string())),
                unsettled_event,
                chariox_kernel_state::runtime::state::relay_peer_runtime_state::DrainedProjectionAcknowledgement {
                    binding: active_binding.clone(),
                    sequence: Some(23),
                    note_stopped_completions: true,
                },
            )
            .await
            .expect("unaccepted projection for unsettled turn should return cleanly");
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            0,
            "unsettled active turn must not persist projection ack"
        );
        assert_eq!(
            state
                .remote_projection_acknowledgement(&active_binding)
                .unwrap(),
            0
        );
        assert_eq!(
            world.owed_stops(),
            1,
            "unsettled active turn must keep its stop obligation open"
        );

        // 1b. Notification completion carrying a stopped prompt's home_prompt_id must NOT
        //     discharge the stop obligation or persist projection ack.
        state
            .open_worker_stop_obligation(
                &world.session_id,
                &world.agent_id,
                &binding,
                "stopped-prompt-notif",
                "worker-run-stopped",
            )
            .expect("stop obligation should open");
        let notif_event = crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
            home_session_id: world.session_id.clone(),
            home_agent_id: world.agent_id.clone(),
            provider_run_id: "worker-run-stopped".to_string(),
            provider_run: None,
            prompts: Vec::new(),
            output_chunks: Vec::new(),
            notices: Vec::new(),
            completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
                model_usage: Vec::new(),
                background_notifications: Vec::new(),
                owner_cancellations_delivered: false,
                failure: None,
                message_id: format!(
                    "{}bg-1",
                    crate::transport::relay_peer::LEASED_NOTIFICATION_COMPLETION_PREFIX
                ),
                completed_at_ms: 1,
                home_prompt_id: Some("stopped-prompt-notif".to_string()),
                provider_termination: None,
            }],
        };
        state
            .project_drained_remote_runtime_projection(
                make_authority(None),
                notif_event,
                chariox_kernel_state::runtime::state::relay_peer_runtime_state::DrainedProjectionAcknowledgement {
                    binding: binding.clone(),
                    sequence: Some(21),
                    note_stopped_completions: true,
                },
            )
            .await
            .expect("notification projection should return cleanly");
        assert_eq!(home_projection_acknowledgement(&world).await, 0);
        assert_eq!(
            state.remote_projection_acknowledgement(&binding).unwrap(),
            0
        );
        assert_eq!(
            world.owed_stops(),
            2,
            "notification completion must not discharge stop"
        );

        // 1c. Mismatched worker_provider_run_id must NOT discharge the stop obligation or ack.
        let wrong_run_event =
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: world.session_id.clone(),
                home_agent_id: world.agent_id.clone(),
                provider_run_id: "different-worker-run".to_string(),
                provider_run: None,
                prompts: Vec::new(),
                output_chunks: Vec::new(),
                notices: Vec::new(),
                completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
                    model_usage: Vec::new(),
                    background_notifications: Vec::new(),
                    owner_cancellations_delivered: false,
                    failure: None,
                    message_id: "completion-wrong-run".to_string(),
                    completed_at_ms: 2,
                    home_prompt_id: Some("stopped-prompt-notif".to_string()),
                    provider_termination: None,
                }],
            };
        state
            .project_drained_remote_runtime_projection(
                make_authority(None),
                wrong_run_event,
                chariox_kernel_state::runtime::state::relay_peer_runtime_state::DrainedProjectionAcknowledgement {
                    binding: binding.clone(),
                    sequence: Some(22),
                    note_stopped_completions: true,
                },
            )
            .await
            .expect("wrong-run projection should return cleanly");
        assert_eq!(home_projection_acknowledgement(&world).await, 0);
        assert_eq!(
            world.owed_stops(),
            2,
            "wrong worker run must not discharge stop"
        );
        world.end().await;
    });
}

/// Finding 2 (RED before this fix):
/// Attempt 1 fails on `state.db` (`already_noted_stopped = false`) and parks a retry for
/// `(agent_id, 31)`; before that retry wakes, redelivery of sequence 31 discharges the stop in
/// `state.db` (`noted_stopped = true`) and fails on `operational.db`. The active retry must merge
/// `already_noted_stopped = true` instead of dropping it, and persist sequence 31 once
/// `operational.db` recovers without a restart.
#[test]
fn row3096_two_store_redelivery_race_merges_noted_stopped_into_active_retry() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row3096-two-store-retry-merge", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let (binding, durable_db_path, op_db_path) = {
            let app = world.app.lock().await;
            let binding = app
                .agents()
                .get_agent(&world.agent_id)
                .expect("agent should exist")
                .remote_execution()
                .cloned()
                .expect("agent should be leased");
            (
                binding,
                app.durable_state_store().path().to_path_buf(),
                app.operational_history_store().path().to_path_buf(),
            )
        };
        let state = world.router.runtime_state();
        state
            .acknowledge_remote_projection(&binding, 0)
            .expect("projection ack schema should initialize");
        state
            .open_worker_stop_obligation(
                &world.session_id,
                &world.agent_id,
                &binding,
                "stopped-prompt-race",
                "worker-run-race",
            )
            .expect("stop obligation should open");
        let make_event = || crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
            home_session_id: world.session_id.clone(),
            home_agent_id: world.agent_id.clone(),
            provider_run_id: "worker-run-race".to_string(),
            provider_run: None,
            prompts: Vec::new(),
            output_chunks: Vec::new(),
            notices: Vec::new(),
            completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
                model_usage: Vec::new(),
                background_notifications: Vec::new(),
                owner_cancellations_delivered: false,
                failure: None,
                message_id: "completion-race".to_string(),
                completed_at_ms: 1,
                home_prompt_id: Some("stopped-prompt-race".to_string()),
                provider_termination: None,
            }],
        };
        let make_authority = || crate::runtime::relay_peer_authority::RemoteProjectionAuthority {
            peer: crate::runtime::relay_peer_authority::test_peer_authority(
                &binding.worker_kernel_id,
            ),
            expected_binding: Some(binding.clone()),
            expected_prompt_id: None,
            held_provider_run_id: None,
        };

        // Step 1: fail stop discharge in state.db so retry #1 registers with already_noted_stopped=false.
        {
            let conn = rusqlite::Connection::open(&durable_db_path).expect("state db should open");
            conn.execute_batch(
                "CREATE TRIGGER fail_race_stop_del BEFORE DELETE ON agent_worker_stop_obligations
                 BEGIN SELECT RAISE(FAIL, 'injected state.db delete failure'); END;",
            )
            .expect("state trigger should install");
        }
        let err1 = state
            .project_drained_remote_runtime_projection(
                make_authority(),
                make_event(),
                chariox_kernel_state::runtime::state::relay_peer_runtime_state::DrainedProjectionAcknowledgement {
                    binding: binding.clone(),
                    sequence: Some(31),
                    note_stopped_completions: true,
                },
            )
            .await;
        assert!(err1.is_err());
        assert_eq!(state.owned.projection_retry_probe.len(), 1);
        assert_eq!(world.owed_stops(), 1);

        // Step 2: state.db recovers while operational.db fails; redelivery discharges stop
        //         (noted_stopped = true) and fails on operational.db before retry #1 wakes.
        {
            let conn = rusqlite::Connection::open(&durable_db_path).expect("state db should open");
            conn.execute_batch("DROP TRIGGER fail_race_stop_del;")
                .expect("state trigger should drop");
        }
        {
            let conn = rusqlite::Connection::open(&op_db_path).expect("op db should open");
            conn.execute_batch(
                "CREATE TRIGGER fail_race_ack_upd BEFORE UPDATE ON remote_projection_acknowledgements
                 BEGIN SELECT RAISE(FAIL, 'injected op.db update failure'); END;",
            )
            .expect("op trigger should install");
        }
        let err2 = state
            .project_drained_remote_runtime_projection(
                make_authority(),
                make_event(),
                chariox_kernel_state::runtime::state::relay_peer_runtime_state::DrainedProjectionAcknowledgement {
                    binding: binding.clone(),
                    sequence: Some(31),
                    note_stopped_completions: true,
                },
            )
            .await;
        assert!(err2.is_err());
        assert_eq!(
            world.owed_stops(),
            0,
            "redelivery discharged stop in state.db"
        );
        assert_eq!(
            state.owned.projection_retry_probe.len(),
            1,
            "redelivery must merge into the existing retry entry"
        );
        assert_eq!(home_operational_projection_acknowledgement(&world).await, 0);
        assert_eq!(
            home_projection_acknowledgement(&world).await,
            31,
            "state.db floor reflects discharged stop immediately"
        );

        // Step 3: operational.db recovers without restart -> merged retry must persist 31.
        {
            let conn = rusqlite::Connection::open(&op_db_path).expect("op db should open");
            conn.execute_batch("DROP TRIGGER fail_race_ack_upd;")
                .expect("op trigger should drop");
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if home_operational_projection_acknowledgement(&world).await == 31
                && state.owned.projection_retry_probe.is_empty()
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "merged retry must persist sequence 31 into operational.db"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        world.end().await;
    });
}

/// Finding 3 (RED before this fix):
/// When `take_rest_of_stopped_run` discharges a stop obligation in `state.db` and the subsequent
/// `acknowledge_remote_projection` fails transiently in `operational.db` without a restart:
/// - `remote_projection_acknowledgement` immediately reflects the `state.db` stop-ack floor so no
///   live drain or resend uses a stale sequence; and
/// - the shared retry task repairs `operational.db` itself once the transient fault clears.
#[test]
fn row3096_take_rest_live_ack_failure_repairs_without_restart_and_raises_floor() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("row3096-take-rest-live-ack-repair", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        world.worker.lock().unwrap().away = true;
        world.stop_turn(&first).await;
        assert_eq!(world.owed_stops(), 1);

        let (binding, run, op_db_path) = {
            let app = world.app.lock().await;
            let binding = app
                .agents()
                .get_agent(&world.agent_id)
                .expect("agent should exist")
                .remote_execution()
                .cloned()
                .expect("agent should be leased");
            let run = app
                .durable_state_store()
                .unstopped_worker_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.home_prompt_id == first)
                .expect("stop obligation should exist");
            (
                binding,
                run,
                app.operational_history_store().path().to_path_buf(),
            )
        };

        let state = world.router.runtime_state();
        state
            .acknowledge_remote_projection(&binding, 0)
            .expect("projection ack schema should initialize");
        {
            let conn = rusqlite::Connection::open(&op_db_path).expect("op db should open");
            conn.execute_batch(
                "CREATE TRIGGER fail_take_rest_ack_upd BEFORE UPDATE ON remote_projection_acknowledgements
                 BEGIN SELECT RAISE(FAIL, 'injected take_rest op.db failure'); END;",
            )
            .expect("op trigger should install");
        }
        {
            let mut worker = world.worker.lock().unwrap();
            worker.rest = true;
            worker.first_run_over = true;
            worker.away = false;
        }
        let result = state
            .take_rest_of_stopped_run(
                &run,
                chariox_kernel_state::runtime::state::remote_prompt_stop_runtime::AskedWorker {
                    answer: chariox_kernel_state::runtime::state::remote_prompt_stop_runtime::WorkerStopAnswer::Stopped,
                    worker_provider_run_id: Some(run.worker_provider_run_id.clone()),
                },
                None,
            )
            .await;
        assert!(
            result.is_err(),
            "take_rest must return operational.db error"
        );
        assert_eq!(world.owed_stops(), 0, "stop was discharged in state.db");
        assert_eq!(
            home_operational_projection_acknowledgement(&world).await,
            0,
            "operational.db still has stale 0 while trigger is active"
        );
        assert!(
            state.remote_projection_acknowledgement(&binding).unwrap() >= 1,
            "state.db floor must immediately protect live drains while operational.db is stale"
        );
        assert_eq!(state.owned.projection_retry_probe.len(), 1);

        // Clear fault without restart: retry repairs operational.db itself.
        {
            let conn = rusqlite::Connection::open(&op_db_path).expect("op db should open");
            conn.execute_batch("DROP TRIGGER fail_take_rest_ack_upd;")
                .expect("op trigger should drop");
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if home_operational_projection_acknowledgement(&world).await >= 1
                && state.owned.projection_retry_probe.is_empty()
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "take_rest ack retry must repair operational.db without restart"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        world.end().await;
    });
}

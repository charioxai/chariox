//! A person's Stop ends a leased turn at home at once, whatever its worker does, and the waiting
//! message goes on.
use super::remote_agents::wait_for_home_remote_prompt_receipt;
use super::support::*;
use crate::session::PromptSubmissionOutcome;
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
    /// A healthy worker: the stop ends the run at once.
    ends_at_stop: bool,
    /// So many stops of the first run it confirms although that run is over: it finds out only
    /// when it is asked for output.
    confirms_stops: usize,
    /// The answer with the first turn's completion is on its way and does not arrive yet.
    holds_completion: bool,
    /// Its receipt of the first prompt never says that the turn is over.
    receipt_stays_active: bool,
    /// The answer to the first prompt's receipt question is on its way and does not arrive yet.
    holds_receipt: bool,
    /// The home has asked for that receipt.
    receipt_asked: bool,
    /// The home's Room and agent.
    home: (String, String),
    /// A later prompt arrived while the first one's run still worked or its rest was not sent yet,
    /// or the rest was repeated after that prompt.
    overlapped: bool,
    /// The worker keeps this one run for every prompt.
    one_run: Option<crate::provider::RuntimeProviderRun>,
    /// The run that took the first prompt, once a relaunch went on with its turn in `one_run`. The
    /// receipt keeps naming it.
    admitted_run: Option<String>,
    /// The first turn ended just before the stop arrives.
    ends_before_stop: bool,
    /// So many stops do not reach it: the relay says that its connection is gone.
    stops_not_delivered: usize,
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
    /// Until then the relay answers for it that it is not connected.
    connects_at: Option<Instant>,
}

type Said = (
    Vec<crate::transport::relay_peer::RelayProjectedOutputChunk>,
    crate::transport::relay_peer::RelayProjectedCompletion,
);

fn completion_of(home_prompt_id: &str) -> crate::transport::relay_peer::RelayProjectedCompletion {
    crate::transport::relay_peer::RelayProjectedCompletion {
        model_usage: Vec::new(),
        background_notifications: Vec::new(),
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
                        failure: None,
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
    /// From now on it keeps one run for every prompt.
    fn keep_one_run(&mut self, name: &str) {
        let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            name,
            "worker-session".to_string(),
            Some(LEASED_AGENT.to_string()),
            "managed-dev-stub".to_string(),
        );
        run.mark_running();
        self.one_run = Some(run);
    }

    /// The provider is started again during the first turn, which goes on in the run `name`.
    fn relaunch(&mut self, name: &str) {
        self.admitted_run = Some(self.run_name(&self.submitted[0]));
        self.keep_one_run(name);
    }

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
        if self.connects_at.is_some_and(|at| Instant::now() < at) {
            return Some(Err(chariox_relay::protocol::RelayError {
                code: "target_not_connected".to_string(),
                message: "target daemon is not connected to relay".to_string(),
                retryable: true,
            }));
        }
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
                        worker_provider_run_id: self
                            .admitted_run
                            .clone()
                            .filter(|_| first)
                            .unwrap_or_else(|| self.run_name(&home_prompt_id)),
                        home_prompt_id,
                        phase: if first
                            && self.first_run_over
                            && !self.rest
                            && !self.receipt_stays_active
                            // The real one puts the ending together when it is asked for output.
                            && (self.one_run.is_none() || self.said_sent > 0)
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
                if self.stops_not_delivered > 0 {
                    self.stops_not_delivered -= 1;
                    return Some(Err(chariox_relay::protocol::RelayError {
                        code: "target_disconnected".to_string(),
                        message: "target daemon disconnected from relay".to_string(),
                        retryable: true,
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
                if self.ends_at_stop && !self.first_run_over {
                    if self.one_run.is_some() {
                        self.end_first_turn_of_one_run();
                    } else {
                        self.first_run_over = true;
                        self.rest = true;
                    }
                } else if self.first_run_over && self.confirms_stops > 0 {
                    self.confirms_stops -= 1;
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
                    )));
                }
                Ok(RelayPeerResponse::LeasedRuntimeProjectionDrained {
                    event: None,
                    projection_sequence: None,
                })
            }
            RelayPeerRequest::ObserveLeasedGitAfter {
                provider_run_id, ..
            } if !self.away => Ok(RelayPeerResponse::LeasedGitObserved {
                provider_run_id,
                git_observations: Vec::new(),
                workspace_live_sync_change: None,
            }),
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

/// What the home's program runs on. A program that ends takes its background work with it, and so
/// does this.
struct HomeProgram(Option<tokio::runtime::Runtime>);

impl HomeProgram {
    fn start() -> Self {
        Self(Some(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_stack_size(32 * 1024 * 1024)
                .build()
                .expect("the home's runtime should build"),
        ))
    }

    /// Everything `work` starts belongs to the home.
    async fn run<F: std::future::Future>(&self, work: F) -> F::Output {
        let runtime = self.0.as_ref().expect("the home should be running");
        let mut work = std::pin::pin!(work);
        std::future::poll_fn(|context| {
            let _home = runtime.enter();
            work.as_mut().poll(context)
        })
        .await
    }
}

impl Drop for HomeProgram {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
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
            restoring: None,
            reset: false,
            gone: false,
            submitted: Vec::new(),
            cancelled: Vec::new(),
            stop_asked: false,
            rest: false,
            rest_sent: false,
            ends_at_stop: false,
            holds_completion: false,
            receipt_stays_active: false,
            holds_receipt: false,
            receipt_asked: false,
            home: Default::default(),
            overlapped: false,
            one_run: None,
            admitted_run: None,
            ends_before_stop: false,
            stops_not_delivered: 0,
            confirms_stops: 0,
            said: Vec::new(),
            acknowledged: 0,
            said_sent: 0,
            said_before: 0,
            asked_in_vain: 0,
            connects_at: None,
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

    /// The worker starts the provider again during the first turn, and the home learns of it.
    async fn home_follows_a_relaunch(&self, run: &str) {
        self.worker.lock().unwrap().relaunch(run);
        let start = Instant::now();
        loop {
            let delivered_on = self
                .app
                .lock()
                .await
                .prompt_owner_active_prompt_for_agent_snapshot(&self.session_id, &self.agent_id)
                .expect("home active prompt should be readable")
                .and_then(|prompt| {
                    prompt
                        .durable_delivery_provider_run_id()
                        .map(str::to_string)
                });
            if delivered_on.as_deref() == Some(run) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "the home still names the run {delivered_on:?}"
            );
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

    /// The person has the agent open and sees that its turn was stopped. That line is a new one
    /// for them. It is written some time after the turn's end, and it counts as new only a moment
    /// after it can be read.
    async fn person_sees_the_stopped_turn(&self) {
        let start = Instant::now();
        while !self.the_line_stopped_counts_as_new().await {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "no line says that the turn was stopped, or it does not count as new: {:?}",
                self.rows().await
            );
            sleep(Duration::from_millis(20)).await;
        }
        let session = self.session().await;
        self.router
            .runtime_state()
            .acknowledge_agent_output_seen(
                &self.session_id,
                &self.agent_id,
                session.owner_user_id(),
            )
            .await
            .expect("the output should be marked as seen");
        self.nothing_is_new("the person has seen the stopped turn")
            .await;
    }

    async fn the_line_stopped_counts_as_new(&self) -> bool {
        let store = self.app.lock().await.operational_history_store();
        let (events, _) = store
            .load_newest_agent_events(&self.session_id, &self.agent_id, 1024 * 1024)
            .expect("the home's history should be readable");
        let line = events.iter().rev().find(|event| {
            serde_json::to_string(event)
                .unwrap()
                .contains("Stopped. Its provider turn ended")
        });
        let newest = self.session().await.newest_output_for_test(&self.agent_id);
        line.is_some_and(|line| newest >= line.sequence)
    }

    /// The parent's time limit has ended, so no turn of it can start.
    async fn the_parent_cannot_start(&self, parent: &str) {
        let owner = self.session().await.owner_user_id().to_string();
        let state = self.router.runtime_state();
        self.home
            .run(state.set_agent_deadline(
                &owner,
                crate::local::SetAgentDeadlineRequest {
                    session_id: self.session_id.clone(),
                    agent_id: parent.to_string(),
                    deadline_ms: Some(crate::session::unix_epoch_ms() - 1),
                },
            ))
            .await
            .expect("the parent's limit should be set");
    }

    async fn session(&self) -> crate::session::RuntimeSession {
        self.app
            .lock()
            .await
            .sessions()
            .get_session(&self.session_id)
            .unwrap()
    }

    async fn nothing_is_new(&self, why: &str) {
        let session = self.session().await;
        assert!(
            !session.agent_has_unread_output(session.owner_user_id(), &self.agent_id),
            "{why}, and still something is new: {:?}",
            self.rows().await
        );
    }

    async fn rows(&self) -> Vec<String> {
        self.app
            .lock()
            .await
            .operational_history_store()
            .load_session_history_entries(&self.session_id, Some(&self.agent_id))
            .expect("the home's history should be readable")
            .iter()
            .map(|entry| format!("{:?} {}", entry.kind, entry.text))
            .collect()
    }

    /// Waits for the late answer: it is there once, in the turn of `stopped` and not under the
    /// next message, that turn is still a stopped one, and the answer is no new output for a person who saw the
    /// turn end.
    async fn late_answer_stands_in(&self, stopped: &str, next: Option<&str>) {
        const ANSWER: &str = "late answer of the stopped turn";
        let start = Instant::now();
        while !self.home_shows(ANSWER).await {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "the answer the agent wrote before the turn ended is lost"
            );
            sleep(Duration::from_millis(20)).await;
        }
        let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = self
            .dispatch(LocalDaemonRequest::GetSessionHistoryOutline(
                crate::local::GetSessionHistoryOutlineRequest {
                    session_id: self.session_id.clone(),
                    agent_ids: Some(vec![self.agent_id.clone()]),
                    latest_prompt_count: Some(10),
                    cursor: None,
                    after_sequence: None,
                    include_prefetched_content: false,
                },
            ))
            .await
            .expect("the turns should be readable")
        else {
            panic!("unexpected answer to a question for the turns");
        };
        let turns = &agents[0].turns;
        let shown: Vec<_> = turns
            .iter()
            .flat_map(|turn| {
                let text = serde_json::to_string(turn).unwrap();
                vec![turn.prompt_id.as_deref(); text.matches(ANSWER).count()]
            })
            .collect();
        assert_eq!(shown, [Some(stopped)], "{turns:?}");
        let turn = turns
            .iter()
            .find(|turn| turn.prompt_id.as_deref() == Some(stopped))
            .unwrap();
        assert_eq!(
            turn.lifecycle,
            crate::local::SessionHistoryOutlineTurnLifecycle::Cancelled
        );
        if let Some(next) = next {
            assert!(turns
                .iter()
                .any(|turn| turn.prompt_id.as_deref() == Some(next)));
        }
        self.nothing_is_new("only the late answer came").await;
    }

    fn owed_stops(&self) -> usize {
        self.router.runtime_state().unstopped_worker_runs_for_test()
    }

    /// The agent is the child of another agent of the Room from now on.
    async fn has_a_parent(&self) -> String {
        let parent = self
            .router
            .runtime_state()
            .spawn_agent_for_test(crate::agent::CreateAgentRequest::new(
                &self.session_id,
                "managed-dev-stub",
            ))
            .expect("the parent should be created");
        let app = self.app.lock().await;
        app.agents_mut()
            .set_parent_agent(
                &self.agent_id,
                Some(crate::agent::AgentRef::local(parent.id())),
            )
            .expect("the agent should be a child");
        let store = app.durable_state_store();
        for id in [parent.id(), self.agent_id.as_str()] {
            let agent = app.agents().get_agent(id).unwrap();
            store
                .append_event(
                    "agent.updated",
                    Some(id.to_string()),
                    serde_json::json!({"agent": &agent, "source": "remote_agent_binding_refreshed"}),
                )
                .expect("the family should be stored");
        }
        parent.id().to_string()
    }

    /// The turns `parent` was told of that more of their output came after their end.
    async fn notes_of_late_output(&self, parent: &str) -> Vec<String> {
        self.app
            .lock()
            .await
            .durable_state_store()
            .agent_inbox(&self.session_id, parent, 0)
            .expect("the parent's inbox should be readable")
            .into_iter()
            .filter(|event| event.kind == "child_late_output")
            .map(|event| event.payload["prompt_id"].as_str().unwrap().to_string())
            .collect()
    }

    /// Starts what the program does after its start, without waiting for its end.
    async fn recovers_after_restart(&self) {
        let state = self.router.runtime_state();
        self.home
            .run(async {
                tokio::spawn(async move { state.recover_durable_runtime_after_restart().await });
            })
            .await;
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
        assert!(!world.home_shows("late answer of the stopped turn").await);
        world.person_sees_the_stopped_turn().await;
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
        world.late_answer_stands_in(&first, Some(&waiting)).await;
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

/// Stop, then the home goes down, and the turn ends at the worker meanwhile. The home comes back
/// before its connection to the worker does: the ending the worker kept settles the turn, with the
/// answer the agent wrote.
#[test]
fn a_home_that_restarts_after_stop_takes_the_ending_its_worker_kept() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-restart-kept-ending", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        world.worker.lock().unwrap().keep_one_run("kept-run");
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;
        world.worker.lock().unwrap().away = true;
        tokio::select! {
            stopped = world.press_stop(&first) => stopped.expect("Stop should be taken"),
            () = world.until("the worker is asked", Duration::from_secs(10), |worker| worker.stop_asked) => {}
        }

        let world = world.restart_home().await;
        assert_eq!(world.active().await.as_ref(), Some(&first));
        {
            let mut worker = world.worker.lock().unwrap();
            worker.away = false;
            worker.end_first_turn_of_one_run();
            worker.connects_at = Some(Instant::now() + Duration::from_secs(1));
        }
        let state = world.router.runtime_state();
        world
            .home
            .run(async {
                tokio::spawn(async move { state.recover_durable_runtime_after_restart().await });
            })
            .await;
        world.waiting_message_runs(&waiting).await;
        assert!(
            world.home_shows("late answer of the stopped turn").await,
            "the answer the agent wrote before the turn ended is lost"
        );
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first, waiting]);
            assert!(!worker.overlapped);
        }
        assert_eq!(world.owed_stops(), 0, "the worker ended the turn itself");
        world.end().await;
    });
}

/// The turn ended just before the stop arrived, and its ending is not here yet: the worker has no
/// active prompt, and what it kept settles the turn.
#[test]
fn a_stop_that_finds_the_turn_over_takes_the_ending_its_worker_kept() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-kept-ending", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        world.worker.lock().unwrap().keep_one_run("kept-run");
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;
        world.worker.lock().unwrap().ends_before_stop = true;

        world.stop_turn(&first).await;
        world.waiting_message_runs(&waiting).await;
        assert!(
            world.home_shows("late answer of the stopped turn").await,
            "the answer the agent wrote before the turn ended is lost"
        );
        assert_eq!(world.worker.lock().unwrap().submitted, [first, waiting]);
        assert_eq!(world.owed_stops(), 0, "the worker ended the turn itself");
        world.end().await;
    });
}

/// The same after a relaunch that the home had followed: it names the newer run, the worker's
/// receipt the one that took the prompt.
#[test]
fn a_stop_after_a_relaunch_takes_the_ending_its_worker_kept() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-relaunch-kept-ending", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        world.worker.lock().unwrap().keep_one_run("first-run");
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;
        world.home_follows_a_relaunch("later-run").await;
        world.worker.lock().unwrap().ends_before_stop = true;

        world.stop_turn(&first).await;
        world.waiting_message_runs(&waiting).await;
        assert!(
            world.home_shows("late answer of the stopped turn").await,
            "the answer the agent wrote before the turn ended is lost"
        );
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first.clone(), waiting]);
            assert_eq!(worker.cancelled, [(first, "later-run".to_string())]);
        }
        assert_eq!(world.owed_stops(), 0, "the worker ended the turn itself");
        world.end().await;
    });
}

/// The relay says that the worker is not connected: the turn does not wait for the whole time a
/// connected worker has, and the worker is still owed the stop.
#[test]
fn a_home_that_restarts_after_stop_ends_the_turn_soon_when_its_worker_is_away() {
    crate::test_support::isolated_env_test!();
    a_restarted_home_ends_the_turn_of_an_away_worker("stop-restart-worker-away", Duration::ZERO);
}

/// A computer with many processes needs seconds to end those of the old program. A turn on another
/// machine has none here, and does not wait for that.
#[test]
fn a_home_that_restarts_after_stop_ends_the_turn_while_it_ends_its_old_processes() {
    crate::test_support::isolated_env_test!();
    a_restarted_home_ends_the_turn_of_an_away_worker(
        "stop-restart-old-processes",
        Duration::from_secs(600),
    );
}

fn a_restarted_home_ends_the_turn_of_an_away_worker(name: &'static str, leftovers: Duration) {
    run_async_with_large_test_stack(name, move || async move {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        world.worker.lock().unwrap().away = true;
        tokio::select! {
            stopped = world.press_stop(&first) => stopped.expect("Stop should be taken"),
            () = world.until("the worker is asked", Duration::from_secs(10), |worker| worker.stop_asked) => {}
        }

        let world = world.restart_home().await;
        assert_eq!(world.active().await.as_ref(), Some(&first));
        world.worker.lock().unwrap().connects_at = Some(Instant::now() + Duration::from_secs(600));
        let state = world.router.runtime_state();
        let restarted = Instant::now();
        world
            .home
            .run(async {
                tokio::spawn(async move {
                    state
                        .run_durable_restart_recovery_beside_for_test(sleep(leftovers))
                        .await
                });
            })
            .await;
        while world.active().await.as_ref() == Some(&first) {
            assert!(
                restarted.elapsed() < Duration::from_secs(2),
                "the stopped turn waits for a worker that is known to be away"
            );
            sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(world.owed_stops(), 1, "the worker is still owed the stop");
        world.end().await;
    });
}

/// What the person does between the end of the stopped turn and the worker's return.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Meanwhile {
    Nothing,
    SendsTheNextMessage,
    /// The same, and the parent agent cannot start a turn when it is to hear of the answer.
    SendsTheNextMessageWithAParentThatCannotStart,
    RestartsTheHomeAgain,
    /// The same, and the worker that is back confirms the stop once more before it says that the
    /// turn is over.
    RestartsTheHomeAgainAndTheStopIsConfirmed,
}

/// After an outage the worker pauses before it connects again, longer than a stopped turn waits.
/// The answer it kept is added to that turn when it is back.
#[test]
fn a_worker_back_after_the_stopped_turn_ended_adds_its_answer_to_that_turn() {
    crate::test_support::isolated_env_test!();
    a_worker_is_back_after_the_turn_ended("stop-late-answer", Meanwhile::Nothing);
}

/// The person has gone on: the answer stands above the next message, not under it.
#[test]
fn a_late_answer_of_a_stopped_turn_stands_above_the_next_message() {
    crate::test_support::isolated_env_test!();
    a_worker_is_back_after_the_turn_ended("stop-late-above", Meanwhile::SendsTheNextMessage);
}

/// The parent agent cannot start when it is to hear that more came. That is the parent's trouble:
/// the child's next message goes out all the same, and the answer is there.
#[test]
fn a_late_answer_reaches_its_turn_although_the_parent_cannot_start() {
    crate::test_support::isolated_env_test!();
    a_worker_is_back_after_the_turn_ended(
        "stop-late-parent",
        Meanwhile::SendsTheNextMessageWithAParentThatCannotStart,
    );
}

/// The home was started again after it had ended the turn: it still knows where the answer goes.
#[test]
fn a_late_answer_of_a_stopped_turn_survives_another_restart_of_the_home() {
    crate::test_support::isolated_env_test!();
    a_worker_is_back_after_the_turn_ended("stop-late-restart", Meanwhile::RestartsTheHomeAgain);
}

/// The same, and the worker takes the stop once more before it says that the turn is over: the
/// home goes on asking and does not leave the answer there until the next message.
#[test]
fn a_late_answer_of_a_stopped_turn_comes_after_the_worker_confirms_the_stop_again() {
    crate::test_support::isolated_env_test!();
    a_worker_is_back_after_the_turn_ended(
        "stop-late-confirmed",
        Meanwhile::RestartsTheHomeAgainAndTheStopIsConfirmed,
    );
}

fn a_worker_is_back_after_the_turn_ended(name: &'static str, meanwhile: Meanwhile) {
    run_async_with_large_test_stack(name, move || async move {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        world.worker.lock().unwrap().keep_one_run("kept-run");
        let parent = world.has_a_parent().await;
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        world.worker.lock().unwrap().away = true;
        tokio::select! {
            stopped = world.press_stop(&first) => stopped.expect("Stop should be taken"),
            () = world.until("the worker is asked", Duration::from_secs(10), |worker| worker.stop_asked) => {}
        }

        let mut world = world.restart_home().await;
        {
            let mut worker = world.worker.lock().unwrap();
            worker.away = false;
            worker.end_first_turn_of_one_run();
            worker.connects_at = Some(Instant::now() + Duration::from_secs(600));
        }
        world.recovers_after_restart().await;
        world.nothing_is_open_within(Duration::from_secs(5)).await;
        assert!(!world.home_shows("late answer of the stopped turn").await);
        world.person_sees_the_stopped_turn().await;

        let mut next = None;
        match meanwhile {
            Meanwhile::Nothing => {}
            Meanwhile::SendsTheNextMessage => next = Some(world.message(WAITING).await),
            Meanwhile::SendsTheNextMessageWithAParentThatCannotStart => {
                world.the_parent_cannot_start(&parent).await;
                next = Some(world.message(WAITING).await);
            }
            Meanwhile::RestartsTheHomeAgain
            | Meanwhile::RestartsTheHomeAgainAndTheStopIsConfirmed => {
                world = world.restart_home().await;
                world.recovers_after_restart().await;
            }
        }
        {
            let mut worker = world.worker.lock().unwrap();
            worker.connects_at = None;
            worker.confirms_stops =
                usize::from(meanwhile == Meanwhile::RestartsTheHomeAgainAndTheStopIsConfirmed);
        }
        if matches!(
            meanwhile,
            Meanwhile::RestartsTheHomeAgain | Meanwhile::RestartsTheHomeAgainAndTheStopIsConfirmed
        ) {
            world.sweep().await;
        }
        world.late_answer_stands_in(&first, next.as_deref()).await;
        if let Some(next) = &next {
            world.waiting_message_runs(next).await;
            world.late_answer_stands_in(&first, Some(next)).await;
        } else {
            assert_eq!(world.active().await, None, "a late answer opens no turn");
        }
        assert!(!world.worker.lock().unwrap().overlapped);
        let start = Instant::now();
        while world.owed_stops() > 0 {
            assert!(start.elapsed() < Duration::from_secs(10));
            sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            world.notes_of_late_output(&parent).await,
            [first],
            "the parent is told once that more came, and of which turn"
        );
        world.end().await;
    });
}

/// The turn is still open over there when the home comes back and ends just before the stop
/// arrives. The worker is busy, so the ending it kept takes longer to arrive than a Stop pressed
/// now would wait: after a restart the home has longer, and the answer is not lost.
#[test]
fn a_home_that_restarts_after_stop_waits_for_the_ending_of_a_busy_worker() {
    crate::test_support::isolated_env_test!();
    a_restarted_home_takes_the_ending("stop-restart-busy-worker", |worker| {
        worker.holds_completion = true;
    });
}

/// The connection to the worker fails just when the stop is sent again after the restart: the
/// home asks once more instead of ending the turn without its answer.
#[test]
fn a_home_that_restarts_after_stop_asks_again_when_the_connection_fails() {
    crate::test_support::isolated_env_test!();
    a_restarted_home_takes_the_ending("stop-restart-connection-fails", |worker| {
        worker.stops_not_delivered = 2;
    });
}

fn a_restarted_home_takes_the_ending(name: &'static str, trouble: fn(&mut Worker)) {
    run_async_with_large_test_stack(name, move || async move {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        world.worker.lock().unwrap().keep_one_run("kept-run");
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;
        world.worker.lock().unwrap().away = true;
        tokio::select! {
            stopped = world.press_stop(&first) => stopped.expect("Stop should be taken"),
            () = world.until("the worker is asked", Duration::from_secs(10), |worker| worker.stop_asked) => {}
        }

        let world = world.restart_home().await;
        assert_eq!(world.active().await.as_ref(), Some(&first));
        {
            let mut worker = world.worker.lock().unwrap();
            worker.away = false;
            worker.stop_asked = false;
            worker.ends_before_stop = true;
            trouble(&mut worker);
        }
        let state = world.router.runtime_state();
        world
            .home
            .run(async {
                tokio::spawn(async move { state.recover_durable_runtime_after_restart().await });
            })
            .await;
        let restarted = Instant::now();
        world
            .until("the stop is sent again", Duration::from_secs(2), |worker| {
                worker.stop_asked
            })
            .await;
        // Late in the 3 seconds the worker has.
        tokio::time::sleep_until((restarted + Duration::from_millis(2_200)).into()).await;
        world.worker.lock().unwrap().holds_completion = false;
        world.waiting_message_runs(&waiting).await;
        assert!(
            world.home_shows("late answer of the stopped turn").await,
            "the answer the agent wrote before the turn ended is lost"
        );
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first, waiting]);
            assert!(!worker.overlapped);
        }
        assert_eq!(world.owed_stops(), 0, "the worker ended the turn itself");
        world.end().await;
    });
}

/// Stop after a relaunch that the home had followed, then the home restarts while the turn still
/// runs over there: the stop reaches the newer run before the home ends the turn, and what the
/// agent wrote until then is not lost.
#[test]
fn a_home_that_restarts_after_stop_stops_the_run_a_relaunch_started() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stop-relaunch-restart", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        let world = StopWorld::start(Answer::Yes, Answer::Yes, Answer::Yes).await;
        world.worker.lock().unwrap().keep_one_run("first-run");
        let first = world.message(STOPPED).await;
        wait_for_home_remote_prompt_receipt(&world.app, &world.session_id, &world.agent_id, &first)
            .await;
        let waiting = world.message(WAITING).await;
        world.home_follows_a_relaunch("later-run").await;
        world.worker.lock().unwrap().away = true;
        tokio::select! {
            stopped = world.press_stop(&first) => stopped.expect("Stop should be taken"),
            () = world.until("the worker is asked", Duration::from_secs(10), |worker| worker.stop_asked) => {}
        }

        let world = world.restart_home().await;
        assert_eq!(world.active().await.as_ref(), Some(&first));
        {
            let mut worker = world.worker.lock().unwrap();
            worker.away = false;
            worker.ends_at_stop = true;
            assert!(worker.cancelled.is_empty());
        }
        let state = world.router.runtime_state();
        let restarted = Instant::now();
        world
            .home
            .run(async {
                tokio::spawn(async move { state.recover_durable_runtime_after_restart().await });
            })
            .await;
        world.waiting_message_runs(&waiting).await;
        assert!(
            restarted.elapsed() < Duration::from_secs(2),
            "the worker ended the turn, and the home still waited: {:?}",
            restarted.elapsed()
        );
        assert!(
            world.home_shows("late answer of the stopped turn").await,
            "what the agent wrote until the stop is lost"
        );
        {
            let worker = world.worker.lock().unwrap();
            assert_eq!(worker.submitted, [first.clone(), waiting]);
            assert_eq!(worker.cancelled, [(first, "later-run".to_string())]);
            assert!(!worker.overlapped);
        }
        assert_eq!(world.owed_stops(), 0, "the worker ended the turn itself");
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
        assert_eq!(
            world.active().await,
            Some(waiting.clone()),
            "the waiting message is next"
        );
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
        assert_eq!(world.active().await, Some(waiting));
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
        assert_eq!(world.active().await, Some(waiting));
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
    world.worker.lock().unwrap().keep_one_run(ONE_RUN);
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

//! Row 1858: what a kernel remembers of another kernel's requests never stops that kernel's agents.
use super::*;
use crate::app::RemoteLeaseRuntime;

struct Peers {
    router: Arc<CommandRouter>,
    state: Arc<RwLock<RelayClientState>>,
    app: Arc<Mutex<crate::app::DaemonApp>>,
    home: DaemonConfig,
    worker: DaemonConfig,
}

impl Peers {
    fn new() -> Self {
        let home = DaemonConfig::for_tests();
        let mut worker = DaemonConfig::for_tests();
        worker.accept_remote_leases = true;
        let app = Arc::new(Mutex::new(
            crate::app::DaemonApp::bootstrap(worker.clone()).unwrap(),
        ));
        Self {
            router: Arc::new(CommandRouter::with_interactive_capacity(
                Arc::clone(&app),
                4,
            )),
            state: Arc::new(RwLock::new(RelayClientState::default())),
            app,
            home,
            worker,
        }
    }

    fn seal(&self, request: &RelayPeerRequest) -> EncryptedRelayPayload {
        relay_crypto::encrypt_payload_for_peer(
            &self.home.relay_private_key,
            &self.worker.relay_public_key,
            &serde_json::to_vec(request).unwrap(),
        )
        .unwrap()
    }

    /// The same sealed request twice is what a home sends after its direct link was lost.
    async fn send(&self, sealed: &EncryptedRelayPayload) -> Result<RelayPeerResponse, RelayError> {
        let identity = scoped_machine_identity(
            &self.home.daemon_id,
            Some(crate::runtime::terminal_pairings::public_key_thumbprint(
                &self.home.relay_public_key,
            )),
        );
        let outcome = Box::pin(handle_daemon_peer_request(
            &self.router,
            &self.state,
            &self.home.daemon_id,
            Some(identity),
            sealed.clone(),
        ))
        .await;
        match outcome.error {
            Some(error) => Err(error),
            None => Ok(decode_lease_worker_response(
                &self.home.relay_private_key,
                outcome,
            )),
        }
    }

    fn new_lease(&self) -> RelayPeerRequest {
        RelayPeerRequest::CreateExecutionLease {
            home_kernel_id: self.home.daemon_id.clone(),
            home_session_id: "home-session".into(),
            home_agent_id: "home-agent".into(),
            home_agent_metaagent: false,
            works_for_a_guest: false,
            owner_user_id: "user-1".into(),
        }
    }
}

fn lease_id(response: Result<RelayPeerResponse, RelayError>) -> String {
    match response {
        Ok(RelayPeerResponse::ExecutionLeaseCreated { lease, .. }) => lease.id,
        other => panic!("expected a new lease, got {other:?}"),
    }
}

#[tokio::test]
async fn thousands_of_reads_leave_room_for_a_change_and_it_runs_once() {
    let peers = Peers::new();
    for n in 0..2_100 {
        let ping = peers.seal(&RelayPeerRequest::Ping {
            value: n.to_string(),
        });
        let answer = peers.send(&ping).await;
        assert!(
            matches!(&answer, Ok(RelayPeerResponse::Pong { value, .. }) if *value == n.to_string()),
            "read {n} was refused: {answer:?}"
        );
    }
    let change = peers.seal(&peers.new_lease());
    let first = lease_id(peers.send(&change).await);
    let again = lease_id(peers.send(&change).await);
    assert_eq!(first, again, "a change sent twice ran twice");
}

#[tokio::test]
async fn a_full_list_refuses_before_running_and_still_runs_a_known_change_once() {
    let peers = Peers::new();
    peers.state.write().await.peer_direct = Arc::new(
        super::super::super::peer_direct::PeerDirectManager::with_replay_limits(1, 1 << 20),
    );
    let known = peers.seal(&peers.new_lease());
    let first = lease_id(peers.send(&known).await);
    let refused = peers.send(&peers.seal(&peers.new_lease())).await;
    assert!(
        matches!(&refused, Err(error) if error.retryable && error.code == "peer_dedup_capacity_exhausted"),
        "a full list must refuse the next change: {refused:?}"
    );
    assert_eq!(first, lease_id(peers.send(&known).await), "it ran twice");
    assert_eq!(
        RemoteLeaseRuntime::new(&mut *peers.app.lock().await).execution_lease_count(),
        1,
        "the refused change must not have run"
    );
    let read = peers.seal(&RelayPeerRequest::Ping { value: "r".into() });
    let answer = peers.send(&read).await;
    assert!(answer.is_ok(), "a full list must still answer reads");
}

/// The answer to the first question is lost on its way; the same question comes again and more
/// output has arrived in between.
#[tokio::test]
async fn the_question_for_new_output_sent_twice_neither_loses_nor_doubles_an_answer() {
    let peers = Peers::new();
    let lease = lease_id(peers.send(&peers.seal(&peers.new_lease())).await);
    let (leased, run) = {
        let mut app = peers.app.lock().await;
        let leased = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease,
                "managed-dev-stub",
                "default",
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let (run, _) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased.id, "remote leased prompt\n", Vec::new())
            .unwrap();
        (leased, run)
    };
    let say = async |text: &str| {
        peers.app.lock().await.terminal_mut().fan_out_output(
            &leased.backing_session_id,
            &run,
            Some(&leased.backing_agent_id),
            crate::terminal::TerminalOutputKind::ProviderOutput,
            Some(format!("output-{text}")),
            vec![leased.backing_attachment_id.clone()],
            text.as_bytes(),
        );
    };
    let ask = |acknowledged| {
        peers.seal(&RelayPeerRequest::DrainLeasedRuntimeProjection {
            leased_agent_id: leased.id.clone(),
            provider_run_id: run.clone(),
            pump_output: false,
            acknowledged_projection_sequence: acknowledged,
        })
    };
    let drained = |answer: Result<RelayPeerResponse, RelayError>| match answer {
        Ok(RelayPeerResponse::LeasedRuntimeProjectionDrained {
            event,
            projection_sequence,
        }) => {
            let texts: Vec<String> = event
                .into_iter()
                .flat_map(|event| {
                    let crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                        output_chunks,
                        ..
                    } = event;
                    output_chunks
                })
                .filter(|chunk| chunk.kind == crate::terminal::TerminalOutputKind::ProviderOutput)
                .map(|chunk| String::from_utf8_lossy(&chunk.bytes).into_owned())
                .collect();
            (texts, projection_sequence)
        }
        other => panic!("unexpected drain answer: {other:?}"),
    };

    say("FIRST").await;
    let question = ask(0);
    let lost = drained(peers.send(&question).await);
    assert_eq!(lost, (vec!["FIRST".to_string()], Some(1)));
    say("SECOND").await;
    assert_eq!(drained(peers.send(&question).await), lost, "asked again");
    let next = ask(1);
    assert_eq!(
        drained(peers.send(&next).await),
        (vec!["SECOND".to_string()], Some(2))
    );
    // A copy of the first question that arrives this late takes nothing away.
    let _ = peers.send(&question).await;
    assert_eq!(
        drained(peers.send(&next).await),
        (vec!["SECOND".to_string()], Some(2))
    );
    let (texts, _) = drained(peers.send(&ask(2)).await);
    assert!(texts.is_empty(), "an answer came twice: {texts:?}");
}

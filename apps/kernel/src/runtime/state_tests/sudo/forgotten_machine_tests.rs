//! MP-08/MP-09/MP-10/MP-11 G06: forgetting a machine revokes the trust of its
//! worker leases. The owner's `/machine forget` ends the leased agent's sudo
//! window with a reason, and later calls through the lease are refused.
use super::tests::{fixture_with_options, Fixture};
use super::window_tests::{open, outcomes};
use super::*;
use crate::runtime::command::{KernelCommand, KernelCommandSource};
#[allow(unused_imports)]
use crate::runtime::state::KernelRuntimeOwnedStateUpperTestExt as _;

const MACHINE: &str = "worker-machine";

pub(super) fn lease_agent_to_machine(f: &Fixture, worker_kernel_id: &str) {
    f.state
        .owned
        .agent_store
        .bind_remote_execution(
            f.request.target_agent_id.as_deref().unwrap(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: worker_kernel_id.into(),
                worker_machine_id: MACHINE.into(),
                execution_lease_id: "lease".into(),
                leased_agent_id: "leased-agent".into(),
                active_worker_provider_run_id: Some("worker-run".into()),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .unwrap();
}

pub(super) fn forwarded_context(
    f: &Fixture,
    worker_kernel_id: &str,
) -> crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext {
    crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext {
        home_kernel_id: f.state.owned.config_projection.snapshot().daemon_id,
        home_session_id: f.request.session_id.clone(),
        home_agent_id: f.request.target_agent_id.clone().unwrap(),
        home_prompt_id: None,
        leased_agent_id: "leased-agent".into(),
        worker_kernel_id: worker_kernel_id.into(),
        worker_machine_id: MACHINE.into(),
        worker_provider_run_id: "worker-run".into(),
        worker_worktree_path: "/work".into(),
        worker_workspace_identity: crate::io::WorkspaceIdentity::local("/work".to_string()),
    }
}

async fn forget_machine(
    f: &Fixture,
    machine_ref: &str,
) -> Result<LocalDaemonResponse, DaemonError> {
    let request = LocalDaemonRequest::ForgetRemoteMachine(ForgetRemoteMachineRequest {
        machine_ref: machine_ref.into(),
    });
    let command = KernelCommand::from_local_request_with_caller(
        "forget-machine",
        KernelCommandSource::LocalCli,
        f.router
            .local_command_caller(
                KernelCommandSource::LocalCli,
                KernelConnectionClass::Terminal,
            )
            .await,
        None,
        None,
        &request,
    );
    f.router.dispatch(command, request).await
}

async fn forget(f: &Fixture) {
    let response = forget_machine(f, MACHINE).await.unwrap();
    assert!(matches!(
        response,
        LocalDaemonResponse::RemoteMachineForgotten { .. }
    ));
}

#[tokio::test]
async fn forgetting_the_worker_machine_ends_the_leased_sudo_window_and_refuses_later_calls() {
    crate::test_support::isolated_env_test!();
    let f = fixture_with_options(None, true);
    let worker = crate::config::DaemonConfig::for_tests();
    crate::config::DaemonConfig::approve_remote_machine(MACHINE).unwrap();
    lease_agent_to_machine(&f, &worker.daemon_id);
    // This authorization fixture has no worker to answer a new dispatch. Keep
    // its current lease stable while opening and revoking the real sudo window.
    let _dispatch = f
        .state
        .try_claim_remote_prompt_cancellation_send(
            &f.request.session_id,
            f.request.target_agent_id.as_deref().unwrap(),
        )
        .expect("the fixture owns remote dispatch");
    let window = open(&f, None).await;
    let state = f.state.with_relay_peer_authority(
        crate::runtime::relay_peer_authority::test_peer_authority(&worker.daemon_id),
    );
    let context = forwarded_context(&f, &worker.daemon_id);
    state
        .authorize_forwarded_workspace_context(&context)
        .expect("an approved machine's lease is admitted");
    assert_eq!(f.state.list_sudo_turns("local").len(), 1);

    forget(&f).await;

    assert!(
        f.state.list_sudo_turns("local").is_empty(),
        "the leased agent's sudo window ends with its lease"
    );
    assert!(outcomes(&f, &window.entry_id).contains(&"machine_forgotten".to_string()));
    let refusal = state
        .authorize_forwarded_workspace_context(&context)
        .expect_err("a call through a revoked lease is refused");
    assert!(
        refusal.to_string().contains("was forgotten by the owner"),
        "{refusal}"
    );
}

#[tokio::test]
async fn forgetting_an_unregistered_leased_machine_uses_its_known_identity() {
    crate::test_support::isolated_env_test!();
    let f = fixture_with_options(None, true);
    lease_agent_to_machine(&f, "private-slice-worker");
    assert!(crate::config::DaemonConfig::resolve_registered_machine_ref(MACHINE).is_none());

    forget(&f).await;

    let agent = f
        .state
        .owned
        .agent_store
        .get_agent(f.request.target_agent_id.as_deref().unwrap())
        .unwrap();
    let refusal = crate::runtime::state::worker_lease_trust::ensure_worker_machine_trusted(
        agent.remote_execution().unwrap(),
    )
    .unwrap_err();
    assert!(refusal.to_string().contains("was forgotten by the owner"));
    let unknown = forget_machine(&f, "unknown-machine").await.unwrap_err();
    assert!(unknown.to_string().contains("no live remote machine found"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forgetting_a_private_slice_worker_delivers_both_cleanup_requests() {
    crate::test_support::isolated_env_test!();
    use crate::transport::relay_client::{
        ConnectedWorkerRig, RelayClientState, SlicePrivateRelayConnector,
    };
    use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};

    let f = fixture_with_options(None, true);
    let config = f.state.owned.config_projection.snapshot();
    let relay_url = "ws://127.0.0.1:9";
    let private_state = Arc::new(tokio::sync::RwLock::new(RelayClientState::default()));
    let mut worker = ConnectedWorkerRig::connect(&private_state, &config, relay_url).await;
    let (shutdown_tx, _) = tokio::sync::watch::channel(false);
    f.state
        .owned
        .slice_private_relay_connectors()
        .lock()
        .await
        .insert(
            "private-slice".into(),
            SlicePrivateRelayConnector {
                relay_url: relay_url.into(),
                state: private_state,
                shutdown_tx,
                task: std::thread::spawn(|| {}),
            },
        );
    crate::config::DaemonConfig::approve_remote_machine(MACHINE).unwrap();
    lease_agent_to_machine(&f, worker.worker_kernel_id());
    let agent_id = f.request.target_agent_id.as_deref().unwrap();
    let mut binding = f
        .state
        .owned
        .agent_store
        .get_agent(agent_id)
        .unwrap()
        .remote_execution()
        .unwrap()
        .clone();
    binding.relay_url = Some(relay_url.into());
    binding.relay_token = Some("private-relay-fixture".into());
    f.state
        .owned
        .agent_store
        .bind_remote_execution(agent_id, binding)
        .unwrap();

    forget(&f).await;

    let agent_request = worker
        .answer(|request| match request {
            RelayPeerRequest::DestroyLeasedAgent { leased_agent_id } => {
                RelayPeerResponse::LeasedAgentDestroyed {
                    leased_agent_id: leased_agent_id.clone(),
                }
            }
            other => panic!("expected agent cleanup, got {other:?}"),
        })
        .await;
    assert!(
        matches!(agent_request, RelayPeerRequest::DestroyLeasedAgent { leased_agent_id } if leased_agent_id == "leased-agent")
    );
    let lease_request = worker
        .answer(|request| match request {
            RelayPeerRequest::DestroyExecutionLease { lease_id } => {
                RelayPeerResponse::ExecutionLeaseDestroyed {
                    lease_id: lease_id.clone(),
                }
            }
            other => panic!("expected lease cleanup, got {other:?}"),
        })
        .await;
    assert!(
        matches!(lease_request, RelayPeerRequest::DestroyExecutionLease { lease_id } if lease_id == "lease")
    );
    let connector = f
        .state
        .owned
        .slice_private_relay_connectors()
        .lock()
        .await
        .remove("private-slice")
        .unwrap();
    connector.task.join().unwrap();
}

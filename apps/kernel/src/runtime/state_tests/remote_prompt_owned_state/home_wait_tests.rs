//! Row 1758: a worker asks the home about a prompt typed in its provider's own terminal while it
//! reads that provider's output, on a runtime thread. The answer arrives over the same runtime,
//! so on a machine with two processors two such waits stopped every agent.
use super::*;
use crate::provider::{skill_delivery::TypedSkillLoad, RuntimeProviderRun};
#[allow(unused_imports)]
use crate::runtime::state::KernelRuntimeOwnedStateUpperTestExt as _;
use crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext;
use std::sync::atomic::{AtomicBool, Ordering};

/// Runs `ask` on the only runtime thread while the relay connection is busy. Only another task
/// of that runtime can free the connection.
fn leaves_the_runtime_thread_to_others(
    what: &str,
    ask: fn(
        &KernelRuntimeState,
        &RuntimeProviderRun,
        &RemoteWorkspaceLiveSyncContext,
    ) -> Result<(), DaemonError>,
) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
        .enable_all()
        .build()
        .unwrap();
    let worktree = crate::test_support::TestWorktree::new("home-wait");
    let (state, _, _, _, run) = runtime.block_on(super::tests::local_claude_fixture(&worktree));
    state
        .owned
        .skill_inventories
        .set_test_version(run.id(), "2.1.212");
    let context = RemoteWorkspaceLiveSyncContext {
        home_kernel_id: "home-kernel".into(),
        home_session_id: "home-session".into(),
        home_agent_id: "home-agent".into(),
        home_prompt_id: None,
        leased_agent_id: "leased-agent".into(),
        worker_kernel_id: "worker-kernel".into(),
        worker_machine_id: "worker-machine".into(),
        worker_provider_run_id: run.id().into(),
        worker_worktree_path: worktree.path().display().to_string(),
        worker_workspace_identity: crate::io::WorkspaceIdentity::local("home-wait"),
    };
    let connection = runtime.block_on(state.owned.relay_state().clone().write_owned());
    let freed = Arc::new(AtomicBool::new(false));
    let (asking, asked) = std::sync::mpsc::channel();
    let (answer, answered) = std::sync::mpsc::channel();
    let seen = freed.clone();
    runtime.spawn(async move {
        asking.send(()).unwrap();
        let result = ask(&state, &run, &context);
        // The test may have given up on this answer already.
        drop(answer.send((result, seen.load(Ordering::SeqCst))));
    });
    asked.recv().unwrap();
    runtime.spawn(async move {
        freed.store(true, Ordering::SeqCst);
        drop(connection);
    });
    let outcome = answered.recv_timeout(std::time::Duration::from_secs(20));
    runtime.shutdown_background();
    let Ok((result, waited)) = outcome else {
        panic!("{what} keeps the runtime thread its answer needs");
    };
    assert!(
        waited,
        "{what} never asked the home, so it proves nothing: {result:?}"
    );
    assert!(result.is_err(), "no home is connected in this test");
}

#[test]
fn preparing_a_typed_prompt_leaves_the_runtime_thread_to_others() {
    leaves_the_runtime_thread_to_others("preparing a typed prompt", |state, run, context| {
        let prompt = crate::session::PromptQueueItem::new(
            "typed-prompt",
            "typed-client",
            run.agent_instance_id().unwrap(),
            "say hello",
            crate::session::PromptStatus::Running,
        );
        state
            .owned
            .provider_store
            .prepare_typed_leased_skills(run, context, &prompt, "lease", None)
            .map(drop)
    });
}

#[test]
fn a_typed_skill_receipt_leaves_the_runtime_thread_to_others() {
    leaves_the_runtime_thread_to_others("a typed skill receipt", |state, run, context| {
        let load = TypedSkillLoad::Chariox {
            skill_id: "skill-review".into(),
            digest: "a".repeat(64),
            reason: crate::skill::v2::SkillLoadReason::Explicit,
        };
        state.owned.provider_store.acknowledge_typed_leased_skills(
            run.id(),
            context,
            "typed-prompt",
            &[load],
        )
    });
}

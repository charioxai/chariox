//! Workflow failure recording and mailbox routing policy.

use crate::app::DaemonApp;
use crate::session::{WorkflowFailureEvent, WorkflowFailurePolicy, WorkflowFailurePolicyMode};

use super::control_mailbox::write_workflow_control_mailbox_entry;

/// Row 921: what the provider run whose turn settles a node ran on, including
/// projected remote worker runs for leased agents.
pub(super) fn workflow_node_ran_on(
    app: &DaemonApp,
    provider_run_id: Option<&str>,
) -> Option<crate::session::WorkflowNodeRunProvider> {
    let run_id = provider_run_id?;
    let run = app
        .providers()
        .get_run(run_id)
        .ok()
        .or_else(|| app.provider_run_projection_store().get(run_id))?;
    Some((&run).into())
}

pub(super) fn provider_run_terminal_diagnostic(
    app: &DaemonApp,
    provider_run_id: &str,
) -> Option<String> {
    app.providers()
        .get_run(provider_run_id)
        .ok()
        .and_then(|run| run.terminal_diagnostic().map(str::to_string))
        .filter(|message| !message.trim().is_empty())
}

pub(super) fn record_and_route_workflow_failure(
    app: &mut DaemonApp,
    session_id: &str,
    workflow_run_id: &str,
    failure: &WorkflowFailureEvent,
) {
    let _ = app.sessions_mut().record_workflow_failure_event(
        session_id,
        workflow_run_id,
        failure.clone(),
    );
    let policy = workflow_failure_policy();
    if policy.mode() != WorkflowFailurePolicyMode::Notify {
        return;
    }
    route_workflow_failure_mailboxes(app, session_id, workflow_run_id, failure, &policy);
}

#[cfg(test)]
mod row_921_tests {
    use super::*;
    use crate::provider::{
        AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, RuntimeProviderRun,
    };

    #[test]
    fn row_921_workflow_node_ran_on_reads_projected_remote_worker_run() {
        let worktree = crate::test_support::TestWorktree::new("row-921-ran-on");
        let config = crate::config::DaemonConfig::for_tests()
            .with_session_history_root(worktree.path().join("history"));
        let app = DaemonApp::bootstrap(config).unwrap();
        let launch = LaunchProviderRequest::new(
            "session-r921",
            "codex",
            "codex",
            "acct-remote-1",
            "gpt-6-luna",
        )
        .with_agent_id("agent-remote-1");
        let run = RuntimeProviderRun::new(
            "remote-run-921",
            &launch,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "remote-worker".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: Some("remote://worker".into()),
            },
        );
        // Run lives ONLY in provider_run_projection (leased worker run), NOT local app.providers().
        app.provider_run_projection_store().update(run);
        let ran_on = workflow_node_ran_on(&app, Some("remote-run-921"))
            .expect("projected remote worker run must populate ran_on");
        assert_eq!(ran_on.provider, "codex");
        assert_eq!(ran_on.model, "gpt-6-luna");
        assert_eq!(ran_on.account_profile, "acct-remote-1");
        assert_eq!(ran_on.provider_run_id, "remote-run-921");
    }
}

fn workflow_failure_policy() -> WorkflowFailurePolicy {
    WorkflowFailurePolicy::default()
}

fn route_workflow_failure_mailboxes(
    app: &DaemonApp,
    session_id: &str,
    workflow_run_id: &str,
    failure: &WorkflowFailureEvent,
    policy: &WorkflowFailurePolicy,
) {
    let workflow_run = match app
        .sessions()
        .resolve_workflow_run_ref(session_id, workflow_run_id)
    {
        Ok(run) => run,
        Err(_) => return,
    };
    let workflow = match app
        .sessions()
        .resolve_workflow_ref(session_id, workflow_run.workflow_id())
    {
        Ok(workflow) => workflow,
        Err(_) => return,
    };
    let Some(source_node_run) = workflow_run
        .node_runs()
        .iter()
        .find(|node_run| node_run.id() == failure.source_node_run_id())
    else {
        return;
    };
    if policy.notify_source_node() {
        write_workflow_control_mailbox_entry(
            app,
            session_id,
            workflow_run_id,
            source_node_run.node_id(),
            failure,
        );
    }
    if !policy.notify_sink_nodes() {
        return;
    }
    for edge_id in failure.edge_ids() {
        let Some(edge) = workflow.edge(edge_id) else {
            continue;
        };
        write_workflow_control_mailbox_entry(
            app,
            session_id,
            workflow_run_id,
            edge.to_node_id(),
            failure,
        );
    }
}

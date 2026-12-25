use std::sync::Arc;
use std::time::Instant;

use tokio::sync::Mutex;

use crate::runtime::router::CommandRouter;
use crate::runtime::state::session::call_counts;
use crate::session::CreateSessionRequest;
use crate::{DaemonApp, DaemonConfig};

struct GrantHolders {
    runtime: crate::runtime::state::KernelRuntimeState,
    agents: Vec<crate::agent::AgentInstance>,
    session_ids: Vec<String>,
    root: std::path::PathBuf,
}

impl Drop for GrantHolders {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// `sessions` sessions, each with a running provider, `extra_agents` more agents
/// and its first agent holding the browser focus grant.
fn grant_holders(sessions: usize, extra_agents: usize) -> GrantHolders {
    let root = std::env::temp_dir().join(format!(
        "user-domain-grants-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    std::fs::create_dir_all(&root).expect("workspace");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap");
    let mut agents = Vec::new();
    let mut session_ids = Vec::new();
    for _ in 0..sessions {
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                root.to_string_lossy(),
                root.to_string_lossy(),
            ))
            .expect("session");
        app.launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider run");
        for _ in 0..extra_agents {
            crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(crate::agent::CreateAgentRequest::new(
                    session.id(),
                    "dev-stub",
                ))
                .expect("extra agent");
        }
        session_ids.push(session.id().to_string());
        agents.push(agent);
    }
    let runtime =
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 8).runtime_state();
    for agent in &agents {
        let owner = runtime.provider_account_authority_owner_user_id(agent.owner_user_id());
        runtime
            .owned
            .kernel_browser_host
            .admit(&owner, agent.id())
            .expect("presence");
    }
    assert_eq!(
        runtime.owned.kernel_browser_host.running_agents().len(),
        sessions
    );
    GrantHolders {
        runtime,
        agents,
        session_ids,
        root,
    }
}

fn count(counter: &'static std::thread::LocalKey<std::cell::Cell<usize>>) -> usize {
    counter.with(std::cell::Cell::get)
}

fn reset_counts() {
    call_counts::SNAPSHOT_BUILDS.with(|count| count.set(0));
    call_counts::RUNTIME_VIEW_PROJECTIONS.with(|count| count.set(0));
}

// Detecting a catalog change visits every running provider. With one
// focused agent per attached session, each visit must not reconcile every
// grant holder again: on a busy kernel that made an idle monitor spend one
// full session snapshot per (provider, holder) pair and saturate a core.
// Listing the catalogs of 24 providers while 24 agents hold grants must cost
// about the same as listing them with no holder.
#[tokio::test]
async fn catalog_signatures_do_not_reconcile_every_grant_holder_per_provider() {
    crate::test_support::isolated_env_test!();
    const SESSIONS: usize = 24;
    let holders = grant_holders(SESSIONS, 6);
    let runtime = &holders.runtime;
    let tokens = runtime.runtime_tool_catalog_auth_tokens();
    assert_eq!(tokens.len(), SESSIONS);

    let time_signatures = || {
        (0..3)
            .map(|_| {
                let started = Instant::now();
                for token in &tokens {
                    runtime.runtime_catalog_signature(token);
                }
                started.elapsed()
            })
            .min()
            .expect("timed signatures")
    };
    let with_holders = time_signatures();
    for agent in &holders.agents {
        runtime.owned.kernel_browser_host.revoke_agent(agent.id());
    }
    assert!(runtime
        .owned
        .kernel_browser_host
        .running_agents()
        .is_empty());
    let without_holders = time_signatures();

    assert!(
            with_holders < without_holders * 2,
            "signatures for {SESSIONS} providers took {with_holders:?} with {SESSIONS} grant holders and {without_holders:?} with none"
        );
}

// The pump reconciles every holder on each change wake. A holder only needs the
// session state the kernel already published, not a rebuilt and republished one.
#[tokio::test]
async fn grant_reconciliation_reads_published_sessions_without_rebuilding_them() {
    crate::test_support::isolated_env_test!();
    const SESSIONS: usize = 12;
    let holders = grant_holders(SESSIONS, 2);
    let runtime = &holders.runtime;
    for session_id in &holders.session_ids {
        runtime
            .owned
            .session_snapshot(session_id)
            .expect("publish session");
    }

    reset_counts();
    runtime.refresh_user_domain_grants();

    assert_eq!(
        count(&call_counts::SNAPSHOT_BUILDS),
        0,
        "reconciling {SESSIONS} holders rebuilt published sessions"
    );
    assert_eq!(
        runtime.owned.kernel_browser_host.running_agents().len(),
        SESSIONS
    );
}

// A holder whose session was never published is still reconciled from the
// stored session, and one whose session is gone loses its grant.
#[tokio::test]
async fn grant_reconciliation_revokes_holders_of_removed_sessions() {
    crate::test_support::isolated_env_test!();
    let holders = grant_holders(2, 0);
    let runtime = &holders.runtime;
    runtime.refresh_user_domain_grants();
    assert_eq!(runtime.owned.kernel_browser_host.running_agents().len(), 2);

    runtime
        .owned
        .session_projection
        .remove(&holders.session_ids[0]);
    runtime
        .owned
        .session_store
        .delete_session(&holders.session_ids[0])
        .expect("remove session");
    runtime.refresh_user_domain_grants();

    let remaining = runtime.owned.kernel_browser_host.running_agents();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].1, holders.agents[1].id());
}

// A snapshot is built from the stores and projected once; publishing it must
// not project it again.
#[tokio::test]
async fn session_snapshot_projects_the_runtime_view_once() {
    crate::test_support::isolated_env_test!();
    let holders = grant_holders(1, 4);
    let runtime = &holders.runtime;

    reset_counts();
    runtime
        .owned
        .session_snapshot(&holders.session_ids[0])
        .expect("snapshot");

    assert_eq!(count(&call_counts::SNAPSHOT_BUILDS), 1);
    assert_eq!(count(&call_counts::RUNTIME_VIEW_PROJECTIONS), 1);
}

use std::path::PathBuf;

use crate::error::DaemonError;
use crate::execution_lease::LeasedAgent;
use crate::transport::relay_peer::{RemoteGitObservation, RemoteGitTurnContext};

use super::RemoteLeaseRuntime;

impl<'a> RemoteLeaseRuntime<'a> {
    pub(super) fn observe_leased_git_before(
        &mut self,
        leased_agent: &LeasedAgent,
        provider_run_id: &str,
        git_context: RemoteGitTurnContext,
    ) {
        let Some(lease) = self
            .app
            .execution_leases
            .get(&leased_agent.lease_id)
            .cloned()
        else {
            return;
        };
        let Ok(provider_run) = self.app.providers.get_run(provider_run_id) else {
            return;
        };
        let worktree_path = provider_run.working_directory().cloned().or_else(|| {
            self.app
                .sessions
                .get_session(&leased_agent.backing_session_id)
                .ok()
                .map(|session| PathBuf::from(session.worktree_id()))
        });
        let Some(worktree_path) = worktree_path else {
            return;
        };
        let workspace_live_sync_tracked = git_context
            .workspace_live_sync_mode
            .is_some_and(|mode| mode == crate::config::WorkspaceLiveSyncMode::Tracked)
            || provider_run.tracks_workspace_live_sync();
        let context = crate::git_observer::GitTurnContext {
            session_id: git_context.home_session_id,
            agent_id: git_context.home_agent_id,
            provider: leased_agent.provider.clone(),
            model: leased_agent
                .model
                .clone()
                .unwrap_or_else(|| "default".to_string()),
            provider_run_id: provider_run_id.to_string(),
            provider_session_id: provider_run.provider_session_id().map(str::to_string),
            prompt_id: git_context.home_prompt_id,
            turn_id: git_context.home_turn_id,
            source_attachment_id: git_context.source_attachment_id,
            prompt_origin: git_context.prompt_origin,
            external_provider: git_context.external_provider,
            external_provider_session_id: git_context.external_provider_session_id,
            external_provider_turn_id: git_context.external_provider_turn_id,
            started_at_ms: None,
            worktree_path,
            workspace_live_sync_tracked,
            machine_id: Some(lease.machine_id),
            prompt_summary: git_context.prompt_summary,
        };
        if let Some(snapshot) = crate::git_observer::capture_turn_snapshot(context) {
            self.app.remote_git_turn_snapshots.insert(snapshot);
        }
    }

    /// Takes what is known from before the turn. Git itself runs in `LeasedGitAfter::observe`,
    /// without the app lock: it can hang for as long as the worktree's disk or monitor does.
    pub(crate) fn begin_leased_git_after(
        &mut self,
        leased_agent_id: &str,
        provider_run_id: &str,
    ) -> Result<Option<LeasedGitAfter>, DaemonError> {
        if !self.app.leased_agents.contains_key(leased_agent_id) {
            return Err(DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            });
        }
        let snapshots = self.app.remote_git_turn_snapshots.clone();
        Ok(snapshots
            .remove_for_provider_run(provider_run_id)
            .map(|before| LeasedGitAfter {
                candidates: snapshots.candidates_for(&before),
                ended: snapshots.turn_ended(&before),
                before,
                snapshots,
            }))
    }

    #[cfg(test)]
    fn observe_leased_git_after(
        &mut self,
        leased_agent_id: &str,
        provider_run_id: &str,
    ) -> Result<LeasedGitChanges, DaemonError> {
        Ok(self
            .begin_leased_git_after(leased_agent_id, provider_run_id)?
            .map(LeasedGitAfter::observe)
            .unwrap_or_default())
    }
}

pub(crate) type LeasedGitChanges = (
    Vec<RemoteGitObservation>,
    Option<crate::git_observer::WorkspaceLiveSyncChange>,
);

/// A leased turn whose changes are still to be looked up. A turn without a change goes back to the
/// snapshots under its own message. Without the app lock the next turn can start in the same
/// worktree meanwhile; its first picture is then where this turn ended.
pub(crate) struct LeasedGitAfter {
    before: crate::git_observer::GitTurnSnapshot,
    candidates: crate::git_observer::GitAttributionCandidates,
    ended: std::sync::Arc<crate::git_observer::EndedTurn>,
    snapshots: crate::git_observer::GitTurnSnapshotStore,
}

impl LeasedGitAfter {
    pub(crate) fn observe(self) -> LeasedGitChanges {
        let Self {
            before,
            candidates,
            ended,
            snapshots,
        } = self;
        let tracked = before.workspace_live_sync_tracked;
        let provider_run_id = before.provider_run_id.clone();
        let after_context = crate::git_observer::GitTurnContext {
            session_id: before.session_id.clone(),
            agent_id: before.agent_id.clone(),
            provider: before.provider.clone(),
            model: before.model.clone(),
            provider_run_id: before.provider_run_id.clone(),
            provider_session_id: before.provider_session_id.clone(),
            prompt_id: before.prompt_id.clone(),
            turn_id: before.turn_id.clone(),
            source_attachment_id: before.source_attachment_id.clone(),
            prompt_origin: before.prompt_origin,
            external_provider: before.external_provider.clone(),
            external_provider_session_id: before.external_provider_session_id.clone(),
            external_provider_turn_id: before.external_provider_turn_id.clone(),
            started_at_ms: before.started_at_ms,
            worktree_path: PathBuf::from(before.worktree_path.clone()),
            workspace_live_sync_tracked: before.workspace_live_sync_tracked,
            machine_id: before.machine_id.clone(),
            prompt_summary: before.prompt_summary.clone(),
        };
        let retry_delays_ms: &[u64] = if before.workspace_live_sync_tracked {
            &[50, 150, 300, 500]
        } else {
            &[]
        };
        let mut attempts = 0usize;
        let (after, tracked_change) = loop {
            let after = if ended.next_turn().is_none() {
                crate::git_observer::capture_turn_snapshot(after_context.clone())
            } else {
                None
            };
            let change = after.as_ref().filter(|_| tracked).and_then(|after| {
                crate::git_observer::tracked_workspace_live_sync_change_after_turn(&before, after)
            });
            // Asked last: with no next turn by now, everything above was read before one started.
            if let Some(next_turn) = ended.next_turn() {
                let change = tracked.then(|| {
                    crate::git_observer::tracked_workspace_live_sync_change_until_next_turn(
                        &before, next_turn,
                    )
                });
                break (next_turn.clone(), change.flatten());
            }
            let last = attempts >= retry_delays_ms.len();
            match after {
                Some(after) if last || !tracked || change.is_some() => break (after, change),
                None if last => {
                    if tracked {
                        snapshots.put_back(before);
                    }
                    return (Vec::new(), None);
                }
                _ => {}
            }
            std::thread::sleep(std::time::Duration::from_millis(retry_delays_ms[attempts]));
            attempts += 1;
        };
        if let Some(change) = tracked_change.as_ref() {
            crate::logging::info_with_fields(
                "daemon.workspace_live_sync",
                "recorded remote tracked workspace live sync turn change",
                serde_json::json!({
                    "provider_run_id": provider_run_id,
                    "changed_path_count": change.changed_paths.len(),
                    "retry_attempts": attempts,
                }),
            );
        } else if before.workspace_live_sync_tracked {
            crate::logging::info_with_fields(
                "daemon.workspace_live_sync",
                "remote tracked workspace live sync turn had no changed paths",
                serde_json::json!({
                    "provider_run_id": provider_run_id,
                    "retry_attempts": attempts,
                    "before_status_fingerprint": before.status_fingerprint.as_str(),
                    "after_status_fingerprint": after.status_fingerprint.as_str(),
                }),
            );
            if ended.next_turn().is_none() {
                snapshots.put_back(before);
            }
            return (Vec::new(), None);
        }
        (
            crate::git_observer::observations_after_turn(before, after, candidates),
            tracked_change,
        )
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    fn run_test_git(cwd: &std::path::Path, args: &[&str]) {
        let output = crate::process_spawn::command("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .expect("git should run");
        assert!(
            output.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn init_repo_with_file(root: &std::path::Path, path: &str, contents: &str) {
        std::fs::create_dir_all(root).expect("repo root should exist");
        run_test_git(root, &["init", "-b", "main"]);
        run_test_git(root, &["config", "user.email", "chariox@example.test"]);
        run_test_git(root, &["config", "user.name", "Chariox Test"]);
        let file = root.join(path);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).expect("parent dir should exist");
        }
        std::fs::write(&file, contents).expect("seed file should write");
        run_test_git(root, &["add", "."]);
        run_test_git(root, &["commit", "-m", "init"]);
    }

    #[test]
    fn tracked_leased_git_observation_keeps_snapshot_until_change_exists() {
        let root = std::env::temp_dir().join(format!(
            "chariox-remote-tracked-git-observation-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        init_repo_with_file(&root, "target-origin.txt", "target-origin-a\n");

        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app =
            crate::app::DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "home-session",
                "home-agent",
                false,
                "home-user",
            )
            .expect("execution lease should be created");
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("sonnet".to_string()),
                None,
                None,
                None,
                Some(crate::config::WorkspaceLiveSyncMode::Tracked),
                Some(root.display().to_string()),
                None,
            )
            .expect("leased agent should be created");
        let (provider_run_id, _) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased_agent.id, "edit the file", Vec::new())
            .expect("leased prompt should submit");
        let git_context = RemoteGitTurnContext {
            home_session_id: "home-session".to_string(),
            home_agent_id: "home-agent".to_string(),
            home_prompt_id: "home-prompt".to_string(),
            home_turn_id: "home-turn".to_string(),
            source_attachment_id: Some("home-attachment".to_string()),
            workspace_live_sync_mode: Some(crate::config::WorkspaceLiveSyncMode::Tracked),
            prompt_origin: Some(crate::session::PromptOrigin::External),
            external_provider: Some("codex".to_string()),
            external_provider_session_id: Some("codex-thread-1".to_string()),
            external_provider_turn_id: Some("codex-turn-1".to_string()),
            prompt_summary: "edit the file".to_string(),
        };
        RemoteLeaseRuntime::new(&mut app).observe_leased_git_before(
            &leased_agent,
            &provider_run_id,
            git_context,
        );
        let snapshot = app
            .remote_git_turn_snapshots
            .get_for_provider_run(&provider_run_id)
            .expect("remote git snapshot should be recorded");
        assert_eq!(
            snapshot.prompt_origin,
            Some(crate::session::PromptOrigin::External)
        );
        assert_eq!(snapshot.external_provider.as_deref(), Some("codex"));
        assert_eq!(
            snapshot.external_provider_session_id.as_deref(),
            Some("codex-thread-1")
        );
        assert_eq!(
            snapshot.external_provider_turn_id.as_deref(),
            Some("codex-turn-1")
        );

        let (_observations, no_change) = RemoteLeaseRuntime::new(&mut app)
            .observe_leased_git_after(&leased_agent.id, &provider_run_id)
            .expect("no-op observation should succeed");
        assert!(
            no_change.is_none(),
            "first observation should not invent a tracked change"
        );

        std::fs::write(
            root.join("target-origin.txt"),
            "target-origin-a\nagent change\n",
        )
        .expect("agent edit should write");
        let (_observations, tracked_change) = RemoteLeaseRuntime::new(&mut app)
            .observe_leased_git_after(&leased_agent.id, &provider_run_id)
            .expect("second observation should still have baseline");
        let tracked_change = tracked_change.expect("tracked change should be detected");
        assert_eq!(tracked_change.changed_paths, vec!["target-origin.txt"]);

        let _ = std::fs::remove_dir_all(root);
    }

    // Row 1878: the next message for this agent, and every other agent on this machine, needs the
    // app lock while git still looks for the turn's changes.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_git_that_hangs_after_a_leased_turn_does_not_hold_the_app_lock() {
        use std::os::unix::fs::PermissionsExt;

        let folder = crate::test_support::TestWorktree::new("leased-git-hangs");
        let root = folder.path().join("repo");
        init_repo_with_file(&root, "answer.txt", "before\n");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease("home-kernel", "home-session", "home-agent", false, "owner")
            .unwrap();
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                None,
                None,
                None,
                None,
                Some(crate::config::WorkspaceLiveSyncMode::Tracked),
                Some(root.display().to_string()),
                None,
            )
            .unwrap();
        let (run, _) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased_agent.id, "edit the file", Vec::new())
            .unwrap();
        RemoteLeaseRuntime::new(&mut app).observe_leased_git_before(
            &leased_agent,
            &run,
            RemoteGitTurnContext {
                home_session_id: "home-session".to_string(),
                home_agent_id: "home-agent".to_string(),
                home_prompt_id: "home-prompt".to_string(),
                home_turn_id: "home-turn".to_string(),
                source_attachment_id: None,
                workspace_live_sync_mode: Some(crate::config::WorkspaceLiveSyncMode::Tracked),
                prompt_origin: None,
                external_provider: None,
                external_provider_session_id: None,
                external_provider_turn_id: None,
                prompt_summary: "edit the file".to_string(),
            },
        );
        std::fs::write(root.join("answer.txt"), "before\nafter\n").unwrap();

        // Git asks a file monitor that answers only once the test allows it, or after 30 s.
        let (asked, go) = (folder.path().join("asked"), folder.path().join("go"));
        let monitor = folder.path().join("monitor.sh");
        std::fs::write(
            &monitor,
            format!(
                "#!/bin/sh\n: > '{}'\nn=0\nwhile [ ! -e '{}' ] && [ $n -lt 600 ]; do sleep 0.05; n=$((n+1)); done\nprintf 'x\\0/\\0'\n",
                asked.display(),
                go.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&monitor, std::fs::Permissions::from_mode(0o755)).unwrap();
        run_test_git(
            &root,
            &["config", "core.fsmonitor", &monitor.display().to_string()],
        );

        let app = std::sync::Arc::new(tokio::sync::Mutex::new(app));
        let state = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            app.clone(),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        )
        .runtime_state();
        let id = leased_agent.id.clone();
        let observing =
            tokio::spawn(
                async move { state.observe_relay_leased_git_after(&id, &run, false).await },
            );
        let wait = std::time::Duration::from_secs(20);
        tokio::time::timeout(wait, async {
            while !asked.exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("git asks the file monitor");
        let lock = tokio::time::timeout(std::time::Duration::from_secs(3), app.lock()).await;
        let free = lock.is_ok();
        drop(lock);
        let still_waiting = !observing.is_finished();
        std::fs::write(&go, "").unwrap();
        assert!(free, "a hanging git keeps the app lock");
        assert!(still_waiting, "git did not hang, so this proves nothing");
        let (_, change) = tokio::time::timeout(wait, observing)
            .await
            .expect("the observation ends once git answers")
            .unwrap()
            .unwrap();
        assert_eq!(
            change.expect("the late list is still made").changed_paths,
            ["answer.txt"]
        );
    }

    /// A worker with a leased agent in its own repository, one tracked turn running, and the
    /// context of the turn after it.
    fn worker_with_a_tracked_turn(
        root: &std::path::Path,
    ) -> (crate::app::DaemonApp, LeasedAgent, String) {
        init_repo_with_file(root, "answer.txt", "before\n");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let mut runtime = RemoteLeaseRuntime::new(&mut app);
        let lease = runtime
            .create_execution_lease("home-kernel", "home-session", "home-agent", false, "owner")
            .unwrap();
        let agent = runtime
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                None,
                None,
                None,
                None,
                Some(crate::config::WorkspaceLiveSyncMode::Tracked),
                Some(root.display().to_string()),
                None,
            )
            .unwrap();
        let (run, _) = runtime
            .submit_leased_prompt(&agent.id, "the first turn", Vec::new())
            .unwrap();
        runtime.observe_leased_git_before(&agent, &run, turn_context("prompt-1"));
        (app, agent, run)
    }

    fn turn_context(prompt: &str) -> RemoteGitTurnContext {
        RemoteGitTurnContext {
            home_session_id: "home-session".to_string(),
            home_agent_id: "home-agent".to_string(),
            home_prompt_id: prompt.to_string(),
            home_turn_id: prompt.to_string(),
            source_attachment_id: None,
            workspace_live_sync_mode: Some(crate::config::WorkspaceLiveSyncMode::Tracked),
            prompt_origin: None,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            prompt_summary: prompt.to_string(),
        }
    }

    fn after_text(change: &crate::git_observer::WorkspaceLiveSyncChange, path: &str) -> String {
        use base64::Engine as _;
        let file = change.file_changes.iter().find(|file| file.path == path);
        let content = file.and_then(|file| file.after_content_base64.as_deref());
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(content.expect("the file has its content"))
            .unwrap();
        String::from_utf8(bytes).unwrap()
    }

    // Row 1878: the next turn starts while the worker still looks for the files of the last one.
    // Its first picture is where the last turn ended; nothing newer belongs to that turn.
    #[test]
    fn a_turn_that_changed_nothing_does_not_take_the_next_turns_files() {
        let folder = crate::test_support::TestWorktree::new("leased-git-next-turn");
        let root = folder.path().join("repo");
        let (mut app, agent, run) = worker_with_a_tracked_turn(&root);
        let mut runtime = RemoteLeaseRuntime::new(&mut app);
        let looking = runtime
            .begin_leased_git_after(&agent.id, &run)
            .unwrap()
            .expect("the first turn has its picture");
        runtime.observe_leased_git_before(&agent, &run, turn_context("prompt-2"));
        std::fs::write(root.join("a.txt"), "half").unwrap();
        let (observations, change) = looking.observe();
        assert!(change.is_none(), "took the next turn's file: {change:?}");
        assert!(observations.is_empty(), "{observations:?}");

        std::fs::write(root.join("a.txt"), "whole\n").unwrap();
        let (_, change) = runtime.observe_leased_git_after(&agent.id, &run).unwrap();
        let change = change.expect("the next turn has its own list");
        assert_eq!(change.prompt_id, "prompt-2");
        assert_eq!(change.changed_paths, ["a.txt"]);
        assert_eq!(after_text(&change, "a.txt"), "whole\n");
    }

    #[test]
    fn a_late_list_calls_a_file_deleted_only_when_it_is_gone() {
        let folder = crate::test_support::TestWorktree::new("leased-git-ignored");
        let root = folder.path().join("repo");
        let (mut app, agent, run) = worker_with_a_tracked_turn(&root);
        let mut runtime = RemoteLeaseRuntime::new(&mut app);
        for path in ["old", "sub"] {
            std::fs::create_dir(root.join(path)).unwrap();
            std::fs::write(root.join(path).join("kept.txt"), "kept\n").unwrap();
        }
        run_test_git(&root, &["add", "."]);
        run_test_git(&root, &["commit", "-m", "by the first turn"]);
        std::fs::write(root.join("old/out.log"), "log\n").unwrap();
        std::fs::write(root.join("sub/out.log"), "log\n").unwrap();
        std::fs::write(root.join("sub/gone.txt"), "gone\n").unwrap();
        runtime
            .observe_leased_git_after(&agent.id, &run)
            .unwrap()
            .1
            .expect("the first turn changed files");

        // The second turn hides one of the two files in `sub` from git and removes the other. In
        // `old` it removes the only tracked file: git then names the folder, not the file in it.
        runtime.observe_leased_git_before(&agent, &run, turn_context("prompt-2"));
        std::fs::write(root.join("sub/.gitignore"), "out.log\n").unwrap();
        std::fs::remove_file(root.join("sub/gone.txt")).unwrap();
        run_test_git(&root, &["rm", "--quiet", "old/kept.txt"]);
        let looking = runtime
            .begin_leased_git_after(&agent.id, &run)
            .unwrap()
            .expect("the second turn has its picture");
        runtime.observe_leased_git_before(&agent, &run, turn_context("prompt-3"));
        let change = looking.observe().1.expect("the second turn changed files");
        assert_eq!(change.prompt_id, "prompt-2");
        assert_eq!(
            change.changed_paths,
            ["old/kept.txt", "sub/.gitignore", "sub/gone.txt"]
        );
    }

    #[test]
    fn a_late_list_calls_a_file_deleted_that_became_a_folder() {
        use crate::git_observer::WorkspaceLiveSyncFileChangeKind;

        let folder = crate::test_support::TestWorktree::new("leased-git-file-to-folder");
        let root = folder.path().join("repo");
        let (mut app, agent, run) = worker_with_a_tracked_turn(&root);
        let mut runtime = RemoteLeaseRuntime::new(&mut app);
        std::fs::write(root.join("notes"), "one file\n").unwrap();
        runtime
            .observe_leased_git_after(&agent.id, &run)
            .unwrap()
            .1
            .expect("the first turn changed files");

        runtime.observe_leased_git_before(&agent, &run, turn_context("prompt-2"));
        std::fs::remove_file(root.join("notes")).unwrap();
        std::fs::create_dir(root.join("notes")).unwrap();
        std::fs::write(root.join("notes/first.txt"), "first\n").unwrap();
        run_test_git(&root, &["add", "notes"]);
        run_test_git(&root, &["commit", "-m", "by the second turn"]);
        let looking = runtime
            .begin_leased_git_after(&agent.id, &run)
            .unwrap()
            .expect("the second turn has its picture");
        runtime.observe_leased_git_before(&agent, &run, turn_context("prompt-3"));
        let change = looking.observe().1.expect("the second turn changed files");
        let files = change
            .file_changes
            .iter()
            .map(|file| (file.path.as_str(), file.kind))
            .collect::<Vec<_>>();
        assert_eq!(
            files,
            [
                ("notes", WorkspaceLiveSyncFileChangeKind::Deleted),
                ("notes/first.txt", WorkspaceLiveSyncFileChangeKind::Added)
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_late_list_has_the_files_as_the_ended_turn_left_them() {
        use std::os::unix::fs::PermissionsExt;

        let folder = crate::test_support::TestWorktree::new("leased-git-late-list");
        let root = folder.path().join("repo");
        let (mut app, agent, run) = worker_with_a_tracked_turn(&root);
        std::fs::write(root.join("committed.txt"), "first turn\n").unwrap();
        run_test_git(&root, &["add", "."]);
        run_test_git(&root, &["commit", "-m", "by the first turn"]);
        std::fs::write(root.join("answer.txt"), "first turn\n").unwrap();

        // Only the first question to the file monitor hangs, until the test allows it or 30 s.
        let (asked, go) = (folder.path().join("asked"), folder.path().join("go"));
        let monitor = folder.path().join("monitor.sh");
        std::fs::write(
            &monitor,
            format!(
                "#!/bin/sh\nif [ ! -e '{0}' ]; then : > '{0}'; n=0; while [ ! -e '{1}' ] && [ $n -lt 600 ]; do sleep 0.05; n=$((n+1)); done; fi\nprintf 'x\\0/\\0'\n",
                asked.display(),
                go.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&monitor, std::fs::Permissions::from_mode(0o755)).unwrap();
        run_test_git(
            &root,
            &["config", "core.fsmonitor", &monitor.display().to_string()],
        );
        let mut runtime = RemoteLeaseRuntime::new(&mut app);
        let looking = runtime
            .begin_leased_git_after(&agent.id, &run)
            .unwrap()
            .expect("the first turn has its picture");
        let looking = std::thread::spawn(move || looking.observe());
        let since = std::time::Instant::now();
        while !asked.exists() {
            assert!(since.elapsed().as_secs() < 20, "git asks the file monitor");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        runtime.observe_leased_git_before(&agent, &run, turn_context("prompt-2"));
        for path in ["answer.txt", "committed.txt", "a.txt"] {
            std::fs::write(root.join(path), "half").unwrap();
        }
        assert!(!looking.is_finished(), "git did not hang");
        std::fs::write(&go, "").unwrap();
        let (_, change) = looking.join().unwrap();
        let change = change.expect("the first turn changed two files");
        assert_eq!(change.prompt_id, "prompt-1");
        assert_eq!(change.changed_paths, ["answer.txt", "committed.txt"]);
        assert_eq!(after_text(&change, "answer.txt"), "first turn\n");
        assert_eq!(after_text(&change, "committed.txt"), "first turn\n");
    }
}

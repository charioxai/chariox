use super::*;
use std::path::Path;
use crate::runtime::kernel_access::process::ProcessIdentity;
use crate::runtime::state::access_popup_copy_for_tests as access_popup_copy;

#[test]
fn requester_path_cannot_claim_a_harness_or_reach_the_popup_copy() {
    let path = "/tmp/\" (pid 999)\nRequester: Claude\u{1b}[31m\u{202e}\u{85}";
    assert_eq!(provider_harness("/crafted/path/codex"), None);
    let copy = |harness, grant| access_popup_copy(harness, 42, None, None, grant, false, 5).1;
    assert_eq!(
        copy(None, true),
        "External process (PID 42) wants access to all your machines. Allow?"
    );
    assert_eq!(
        copy(Some("claude"), true),
        "Claude Code (PID 42) wants access to all your machines. Allow?"
    );
    assert_eq!(
        copy(Some("antigravity"), true),
        "Antigravity (PID 42) wants access to all your machines. Allow?"
    );
    assert_eq!(
        copy(Some("claude"), false),
        "Claude Code (PID 42): access to all your machines ends in 5 minutes. Extend?"
    );
    for descriptor in &crate::provider::PROVIDERS {
        let expected = if descriptor.id == "claude" {
            "Claude Code"
        } else {
            descriptor.display_name
        };
        assert_eq!(harness_name(Some(descriptor.id)), Some(expected));
        assert!(
            !copy(Some(descriptor.id), true)
                .to_ascii_lowercase()
                .contains("kernel"),
            "access grant copy for {} must not say kernel",
            descriptor.id
        );
    }
    assert_eq!(harness_name(Some("vim")), None);
    assert_eq!(
        access_popup_copy(None, 42, None, None, false, false, 0).1,
        "External process (PID 42): access to all your machines ends in 1 minute. Extend?"
    );
    let holder = ProcessIdentity {
        pid: 42,
        uid: 0,
        start: u64::MAX,
        version: 7,
        executable: path.into(),
    };
    let projected = project(&holder);
    assert_eq!(projected.process_start_id, "18446744073709551615");
    assert_eq!(projected.executable, path);
    assert_eq!(projected.provider_harness, None);
    let durable_unknown = access_popup_copy(None, 42, None, None, true, true, 0).1;
    assert!(
        durable_unknown.contains("durable access to this machine and your other machines")
            && durable_unknown.contains("re-attach after restarts and reboots")
            && !durable_unknown.to_ascii_lowercase().contains("kernel"),
        "{durable_unknown}"
    );
    let durable_claude = access_popup_copy(Some("claude"), 42, None, None, true, true, 0).1;
    assert!(
        durable_claude.starts_with("Claude Code (PID 42) wants durable access to this machine")
            && durable_claude.contains("re-attach after restarts and reboots")
            && !durable_claude.to_ascii_lowercase().contains("kernel"),
        "{durable_claude}"
    );
    // Machine- and origin-qualified copy still never admits executable text or bidi/control chars.
    let (title, msg) = access_popup_copy(
        projected.provider_harness.as_deref(),
        projected.pid,
        Some("phone\u{202e}\n"),
        Some("deploy hotfix"),
        true,
        false,
        30,
    );
    assert_eq!(title, "Access to phone");
    assert_eq!(
        msg,
        "External process (PID 42) on phone wants access to all your machines. Reason: “deploy hotfix”. Allow?"
    );
    assert!(!msg.contains("Claude"));
    assert!(!msg.contains("/tmp/"));
    assert!(!msg.contains('\u{202e}'));
}
/// Row 1048 (o#2107 follow-up): a systemd --user unit runs a service or script directly
/// below the user's non-dumpable manager, and that process spawns `chariox`. Without
/// `--holder-pid`, the running unit process (`chain[1]`) holds the grant, while a process
/// directly below the hidden manager (`chain.len() == 1`) still has no parent to hold it.
#[cfg(target_os = "linux")]
#[test]
fn default_holder_picks_running_parent_below_a_non_dumpable_user_manager() {
    use super::super::process;
    let tree = process::NonDumpableTree::start("access-default-parent");
    let _hidden = tree.ensure_unreadable_exe();
    let _root = process::fault::inject(tree.priv_parent, libc::EPERM);
    assert!(process::inspect(tree.session).is_err());
    let unit = process::inspect(tree.shell).unwrap().0;
    let peer = process::inspect(tree.child).unwrap().0;
    assert_eq!(
        super::super::process::ancestry(&peer).unwrap(),
        [peer.clone(), unit.clone()]
    );
    assert_eq!(default_holder(&peer).unwrap(), unit);
    // A process directly under the hidden manager has no running parent to hold access.
    assert_eq!(
        super::super::process::ancestry(&unit).unwrap(),
        std::slice::from_ref(&unit)
    );
    assert!(default_holder(&unit).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn default_holder_keeps_grandparent_when_subshell_sits_below_a_hidden_manager() {
    use std::time::{Duration, Instant};

    // A separate privilege boundary above the user manager keeps the test
    // process itself readable to other tests running at the same time.
    let mut parent = crate::process_spawn::command("sh")
        .args([
            "-c",
            r#"sh -c 'sh -c "sh -c \"sleep 30 & wait\" & wait" & wait' & wait"#,
        ])
        .spawn()
        .unwrap();
    let parent_id = super::super::process::inspect(parent.id()).unwrap().0;
    let started = Instant::now();
    let (peer, subshell, unit_main, manager_id) = loop {
        let below = super::super::process::descendants(&parent_id);
        if let Some(peer) = below.iter().find(|p| p.executable.ends_with("sleep")) {
            let chain = super::super::process::ancestry(peer).unwrap();
            if chain.len() >= 5 && chain[4] == parent_id {
                break (
                    chain[0].clone(),
                    chain[1].clone(),
                    chain[2].clone(),
                    chain[3].clone(),
                );
            }
        }
        assert!(started.elapsed() < Duration::from_secs(5), "no unit tree");
        std::thread::sleep(Duration::from_millis(10));
    };
    {
        let _root = super::super::process::fault::inject(parent_id.pid, libc::EPERM);
        let _hidden = super::super::process::fault::inject_exe(manager_id.pid, libc::EACCES);
        assert_eq!(
            super::super::process::ancestry(&peer).unwrap(),
            [peer.clone(), subshell.clone(), unit_main.clone()]
        );
        // Depth 3 keeps grandparent `unit_main` rather than the transient `subshell`.
        assert_eq!(default_holder(&peer).unwrap(), unit_main);
        // Depth 2 falls back to running parent `unit_main`.
        assert_eq!(default_holder(&subshell).unwrap(), unit_main);
        // Depth 1 has no running parent to hold access.
        assert!(default_holder(&unit_main).is_err());
    }
    // SAFETY: pids are descendants of this test's `parent`, confirmed by ancestry above.
    for pid in [peer.pid, subshell.pid, unit_main.pid, manager_id.pid] {
        let _ = unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    }
    let _ = parent.kill();
    let _ = parent.wait();
}

/// Row 1352: transient single-command wrappers (such as `timeout`) exit immediately after
/// `chariox access request --no-wait` returns `pending`, cancelling the approval card within
/// 100 ms. `default_holder` must skip them to a long-lived ancestor when one exists, and
/// refuse (`Err`) when no non-wrapper ancestor exists above the wrapper.
#[cfg(target_os = "linux")]
#[test]
fn default_holder_skips_and_refuses_transient_timeout_wrapper() {
    use std::time::{Duration, Instant};

    struct TreeCleanup {
        guard: std::process::Child,
        pids: Vec<u32>,
    }
    impl Drop for TreeCleanup {
        fn drop(&mut self) {
            for &pid in &self.pids {
                let _ = unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            }
            let _ = self.guard.kill();
            let _ = self.guard.wait();
        }
    }

    let guard = crate::process_spawn::command("sh")
        .args([
            "-c",
            r#"sh -c 'timeout 60 sh -c "sleep 60 & wait"; sleep 60' & wait"#,
        ])
        .spawn()
        .unwrap();
    let guard_id = super::super::process::inspect(guard.id()).unwrap().0;
    let mut cleanup = TreeCleanup {
        guard,
        pids: Vec::new(),
    };
    let started = Instant::now();
    let (peer, subshell, wrapper, long_lived) = loop {
        let below = super::super::process::descendants(&guard_id);
        if let Some(peer) = below.iter().find(|p| p.executable.ends_with("/sleep")) {
            if let Ok(chain) = super::super::process::ancestry(peer) {
                if chain.len() >= 5 && chain[4] == guard_id {
                    break (
                        chain[0].clone(),
                        chain[1].clone(),
                        chain[2].clone(),
                        chain[3].clone(),
                    );
                }
            }
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "timeout wrapper process tree did not settle"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    cleanup.pids = vec![peer.pid, subshell.pid, wrapper.pid, long_lived.pid];
    assert_eq!(
        Path::new(&wrapper.executable)
            .file_name()
            .and_then(|s| s.to_str()),
        Some("timeout"),
        "expected timeout wrapper in ancestry, got {}",
        wrapper.executable
    );
    {
        // With a long-lived ancestor above `timeout`, skip `timeout` to `long_lived`.
        let _above = super::super::process::fault::inject(guard_id.pid, libc::EPERM);
        assert_eq!(
            super::super::process::ancestry(&peer).unwrap(),
            [
                peer.clone(),
                subshell.clone(),
                wrapper.clone(),
                long_lived.clone()
            ]
        );
        assert_eq!(
            default_holder(&peer).unwrap(),
            long_lived,
            "default_holder must skip transient timeout wrapper to long_lived ancestor"
        );
    }
    {
        // With a privilege boundary directly above `timeout` (e.g. `runuser -> timeout -> chariox`),
        // neither `timeout` nor a subshell beneath it may become the holder.
        let _above = super::super::process::fault::inject(long_lived.pid, libc::EPERM);
        assert_eq!(
            super::super::process::ancestry(&subshell).unwrap(),
            [subshell.clone(), wrapper.clone()]
        );
        assert!(
            default_holder(&subshell).is_err(),
            "default_holder must refuse transient timeout wrapper as direct parent"
        );
        assert_eq!(
            super::super::process::ancestry(&peer).unwrap(),
            [peer.clone(), subshell.clone(), wrapper.clone()]
        );
        assert!(
            default_holder(&peer).is_err(),
            "default_holder must not fall back to subshell beneath transient timeout wrapper"
        );
    }
    drop(cleanup);
}

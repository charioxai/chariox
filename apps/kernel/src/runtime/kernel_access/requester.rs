//! MP-08 / MP-10 / MP-11: requester projection belongs to the kernel, below clients.
use super::process::ProcessIdentity;
use crate::local::KernelAccessRequester;
use std::path::{Path, PathBuf};

pub(crate) fn project(holder: &ProcessIdentity) -> KernelAccessRequester {
    KernelAccessRequester {
        executable: holder.executable.clone(),
        pid: holder.pid,
        process_start_id: holder.start.to_string(),
        process_exec_version: holder.version,
        provider_harness: provider_harness(&holder.executable),
    }
}

pub(crate) fn default_holder(peer: &ProcessIdentity) -> std::io::Result<ProcessIdentity> {
    let chain = super::process::ancestry(peer)?;
    let nested = |process: &ProcessIdentity| {
        super::process::in_nested_pid_namespace(process.pid).unwrap_or(true)
    };
    // MP-08 / MP-10 / MP-11: npm launchers and shell exec optimizations change
    // depth. Select only an installed harness in this exact OS-verified chain,
    // never a sibling, descendant, or a process found by its basename. A provider
    // sandbox runs each tool command in its own PID namespace, whose processes end
    // with that command, so only processes in the kernel's namespace can hold.
    if let Some(mut at) = chain.iter().enumerate().skip(1).find_map(|(at, ancestor)| {
        (ancestor.uid == peer.uid
            && provider_harness(&ancestor.executable).is_some()
            && !nested(ancestor))
        .then_some(at)
    }) {
        // A harness that starts itself again for one command (Codex's sandbox helper)
        // is still that harness: the holder is the outermost of the run.
        while chain.get(at + 1).is_some_and(|parent| {
            parent.uid == peer.uid && parent.executable == chain[at].executable
        }) {
            at += 1;
        }
        return Ok(chain[at].clone());
    }
    if nested(peer) {
        return Err(std::io::Error::other(
            "no installed provider harness runs this sandbox; \
             pass --holder-pid with the host pid of the program that holds the grant",
        ));
    }
    // Prefer the grandparent or the first non-wrapper ancestor above it (skipping
    // a per-command subshell and transient command wrappers like `timeout`). Only
    // fall back to the direct parent when no same-UID non-nested ancestor sits above
    // it (for example a `systemd --user` unit's main process whose user manager is
    // non-dumpable) — never pick a transient wrapper or a subshell beneath one.
    let mut saw_same_uid_above_parent = false;
    for ancestor in chain
        .get(2..)
        .unwrap_or_default()
        .iter()
        .take_while(|ancestor| ancestor.uid == peer.uid && !nested(ancestor))
    {
        saw_same_uid_above_parent = true;
        if !is_transient_wrapper(&ancestor.executable) {
            return Ok(ancestor.clone());
        }
    }
    if !saw_same_uid_above_parent {
        if let Some(parent) = chain.get(1).filter(|ancestor| {
            ancestor.uid == peer.uid
                && !nested(ancestor)
                && !is_transient_wrapper(&ancestor.executable)
        }) {
            return Ok(parent.clone());
        }
    }
    Err(std::io::Error::other("holder ancestor unavailable"))
}

/// Single-command execution wrappers that exit as soon as their child exits and
/// therefore cannot hold a kernel access grant across a `--no-wait` call.
pub(crate) fn is_transient_wrapper(executable: &str) -> bool {
    let Some(name) = Path::new(executable).file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let name = name.strip_suffix(" (deleted)").unwrap_or(name);
    matches!(
        name,
        "timeout"
            | "gtimeout"
            | "time"
            | "env"
            | "nice"
            | "ionice"
            | "nohup"
            | "stdbuf"
            | "setsid"
            | "chrt"
            | "taskset"
            | "flock"
            | "caffeinate"
            | "watch"
            | "xargs"
            | "systemd-run"
            | "runuser"
            | "sudo"
            | "su"
            | "doas"
    )
}

fn same_executable(executable: &str, candidate: &Path) -> bool {
    std::fs::canonicalize(candidate).is_ok_and(|path| path == Path::new(executable))
}

fn provider_harness(executable: &str) -> Option<String> {
    // Only exact configured executable paths qualify. A crafted basename or
    // human-readable message cannot claim a harness. This is attribution only.
    if let Ok(path) = crate::provider::resolve_codex_executable() {
        if same_executable(executable, &path)
            || codex_native_candidates(&path)
                .iter()
                .any(|path| same_executable(executable, path))
        {
            return Some(crate::provider::CODEX.id.into());
        }
    }
    if crate::provider::resolve_claude_executable().is_ok_and(|path| {
        same_executable(executable, &path) || same_claude_installation(executable, &path)
    }) {
        return Some(crate::provider::CLAUDE.id.into());
    }
    if crate::provider::resolve_opencode_executable()
        .is_ok_and(|path| same_executable(executable, &path))
    {
        return Some(crate::provider::OPENCODE.id.into());
    }
    if crate::provider::resolve_antigravity_executable()
        .is_ok_and(|path| same_executable(executable, &path))
    {
        return Some(crate::provider::ANTIGRAVITY.id.into());
    }
    None
}

// MP-08 / MP-10 / MP-11: a native updater can move the configured symlink
// while an older official process is still running. Attribute only existing
// version files in that same configured installation, never arbitrary paths
// with a Claude-looking basename. OS ancestry and human approval still admit
// the holder; attribution does not confer authority.
fn same_claude_installation(executable: &str, configured: &Path) -> bool {
    let Ok(configured) = std::fs::canonicalize(configured) else {
        return false;
    };
    let Some(versions) = configured.parent() else {
        return false;
    };
    let candidate = Path::new(executable);
    versions.file_name().and_then(|s| s.to_str()) == Some("versions")
        && versions
            .parent()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
            == Some("claude")
        && native_claude_version(&configured)
        && native_claude_version(candidate)
        && candidate.parent() == Some(versions)
        && std::fs::canonicalize(candidate).is_ok_and(|path| path == candidate)
}

fn native_claude_version(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| {
            let parts: Vec<_> = name.split('.').collect();
            parts.len() == 3
                && parts
                    .iter()
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        })
}

fn codex_native_candidates(launcher: &Path) -> Vec<PathBuf> {
    // The official npm launcher executes its platform package (or legacy vendor
    // layout). Resolve only paths anchored in that configured installation.
    let Ok(launcher) = std::fs::canonicalize(launcher) else {
        return vec![];
    };
    if launcher.file_name().and_then(|s| s.to_str()) != Some("codex.js") {
        return vec![];
    }
    let Some(root) = launcher.parent().and_then(Path::parent) else {
        return vec![];
    };
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => ("linux-x64", "x86_64-unknown-linux-musl"),
        ("linux", "aarch64") => ("linux-arm64", "aarch64-unknown-linux-musl"),
        ("macos", "x86_64") => ("darwin-x64", "x86_64-apple-darwin"),
        ("macos", "aarch64") => ("darwin-arm64", "aarch64-apple-darwin"),
        _ => return vec![],
    };
    let native = Path::new("vendor").join(platform.1).join("bin/codex");
    let package = format!("codex-{}", platform.0);
    let mut candidates = vec![
        root.join(&native),
        root.join("node_modules/@openai")
            .join(&package)
            .join(&native),
    ];
    if let Some(parent) = root.parent() {
        candidates.push(parent.join(&package).join(&native));
    }
    candidates
}

/// The product name of a harness this kernel recognises; never text from the process.
pub(crate) fn harness_name(harness: Option<&str>) -> Option<&'static str> {
    let id = harness?;
    // Claude's external-agent harness is named Claude Code in owner-facing copy.
    if id == "claude" {
        return Some("Claude Code");
    }
    crate::provider::provider_descriptor(id).map(|descriptor| descriptor.display_name)
}

/// The owner-facing copy of an access decision. It names only a harness this
/// kernel recognises by exact configured path, never text from the process;
/// PID, path and start time stay in the requester record and the audit log.
pub(crate) fn popup_copy(
    harness: Option<&str>,
    grant: bool,
    durable: bool,
    remaining_minutes: u64,
) -> (&'static str, String) {
    let name = harness_name(harness);
    if grant {
        let who = name.map_or("An external agent".to_owned(), |n| {
            format!("{n} (an external agent)")
        });
        if durable {
            let scope_key = if name.is_some() {
                "durable_scope_harness"
            } else {
                "durable_scope_executable"
            };
            let title = crate::session::runtime_card_copy("kernel_access_grant", "title")
                .expect("kernel_access_grant title copy must be registered");
            let scope = crate::session::runtime_card_copy("kernel_access_grant", scope_key)
                .expect("kernel_access_grant durable scope copy must be registered");
            let body = crate::session::runtime_card_copy("kernel_access_grant", "durable_body")
                .expect("kernel_access_grant durable body copy must be registered");
            return (title, body.replace("{who}", &who).replace("{scope}", scope));
        }
        return (
            "External agent access",
            format!("{who} wants access to this machine and your other machines. Allow?"),
        );
    }
    let minutes = remaining_minutes.max(1);
    let unit = if minutes == 1 { "minute" } else { "minutes" };
    let who = name.unwrap_or("The external agent");
    (
        "Extend external agent access",
        format!("{who}'s access ends in {minutes} {unit}. Extend?"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requester_path_cannot_claim_a_harness_or_reach_the_popup_copy() {
        let path = "/tmp/\" (pid 999)\nRequester: Claude\u{1b}[31m\u{202e}\u{85}";
        assert_eq!(provider_harness("/crafted/path/codex"), None);
        let copy = |harness, grant| popup_copy(harness, grant, false, 5).1;
        assert_eq!(
            copy(None, true),
            "An external agent wants access to this machine and your other machines. Allow?"
        );
        assert_eq!(
            copy(Some("claude"), true),
            "Claude Code (an external agent) wants access to this machine and your other machines. Allow?"
        );
        assert_eq!(
            copy(Some("antigravity"), true),
            "Antigravity (an external agent) wants access to this machine and your other machines. Allow?"
        );
        assert_eq!(
            copy(Some("claude"), false),
            "Claude Code's access ends in 5 minutes. Extend?"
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
            popup_copy(None, false, false, 0).1,
            "The external agent's access ends in 1 minute. Extend?"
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
        let durable_unknown = popup_copy(None, true, true, 0).1;
        assert!(
            durable_unknown.contains("durable access")
                && durable_unknown.contains("re-attach after restarts and reboots"),
            "{durable_unknown}"
        );
        let durable_claude = popup_copy(Some("claude"), true, true, 0).1;
        assert!(
            durable_claude.starts_with("Claude Code (an external agent) wants durable access")
                && durable_claude.contains("re-attach after restarts and reboots"),
            "{durable_claude}"
        );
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
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod launcher_tests {
    use super::*;

    struct Install(PathBuf);
    impl Install {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!(
                "ka-launcher-{}-{:x}",
                std::process::id(),
                rand::random::<u64>()
            )))
        }
        fn file(&self, relative: &str) -> PathBuf {
            let path = self.0.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "fixture").unwrap();
            path
        }
        fn native(&self, relative: &str) -> PathBuf {
            let path = self.file(relative);
            std::fs::copy("/bin/bash", &path).unwrap();
            path
        }
    }
    impl Drop for Install {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    const PROBE: &str = "runtime::kernel_access::requester::launcher_tests::launcher_probe";
    const SPAWN: &str = "const r=require('child_process').spawnSync(process.argv[1],process.argv.slice(2),{stdio:'inherit'});process.exitCode=r.status??1;";

    #[test]
    fn codex_nested_platform_install_is_recognized() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let install = Install::new();
        let launcher = install.file("lib/node_modules/@openai/codex/bin/codex.js");
        let native = install.native("lib/node_modules/@openai/codex/node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex");
        std::env::set_var("CHARIOX_CODEX_BIN", &launcher);
        assert_eq!(
            provider_harness(native.to_str().unwrap()),
            Some("codex".into())
        );
        assert_eq!(provider_harness("/usr/bin/node"), None);
        assert_eq!(
            provider_harness(install.file("unrelated/codex").to_str().unwrap()),
            None
        );
    }

    #[test]
    fn default_holder_follows_npm_native_and_tool_helpers() {
        crate::test_support::isolated_env_test!();
        let install = Install::new();
        let launcher = install.file("lib/node_modules/@openai/codex/bin/codex.js");
        let native = install.native("lib/node_modules/@openai/codex/node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex");
        for shell in ["\"$@\"; exit $?", "node -e 'const r=require(\"child_process\").spawnSync(process.argv[1],process.argv.slice(2),{stdio:\"inherit\"});process.exitCode=r.status??1' /bin/sh -c '\"$@\"; exit $?' tool \"$@\"; exit $?"] {
            let status = crate::process_spawn::command("node").args(["-e", SPAWN]).arg(&native)
                .args(["-c", shell, "provider"]).arg(std::env::current_exe().unwrap())
                .args(["--exact", PROBE, "--ignored", "--nocapture"])
                .env("CHARIOX_CODEX_BIN", &launcher).env("KA_EXPECT_EXECUTABLE", &native)
                .env("KA_EXPECT_HARNESS", "codex").status().unwrap();
            assert!(status.success(), "npm wrapper and native identity must remain distinct");
        }
    }

    #[test]
    fn default_holder_recognizes_native_claude_and_opencode() {
        crate::test_support::isolated_env_test!();
        let install = Install::new();
        for (provider, variable) in [
            ("claude", "CHARIOX_CLAUDE_BIN"),
            ("opencode", "CHARIOX_OPENCODE_BIN"),
        ] {
            let native = install.native(&format!("bin/{provider}"));
            let status = crate::process_spawn::command("node")
                .args(["-e", SPAWN])
                .arg(&native)
                .args(["-c", "\"$@\"; exit $?", "provider"])
                .arg(std::env::current_exe().unwrap())
                .args(["--exact", PROBE, "--ignored", "--nocapture"])
                .env(variable, &native)
                .env("KA_EXPECT_EXECUTABLE", &native)
                .env("KA_EXPECT_HARNESS", provider)
                .status()
                .unwrap();
            assert!(
                status.success(),
                "direct native harness identity must be selected"
            );
        }
    }

    #[test]
    fn default_holder_keeps_running_claude_after_native_update() {
        crate::test_support::isolated_env_test!();
        let install = Install::new();
        let previous = install.native("share/claude/versions/2.1.292");
        let current = install.native("share/claude/versions/2.1.296");
        let launcher = install.0.join("bin/claude");
        std::fs::create_dir_all(launcher.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&current, &launcher).unwrap();
        let status = crate::process_spawn::command("node")
            .args(["-e", SPAWN])
            .arg(&previous)
            .args(["-c", "\"$@\"; exit $?", "provider"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", PROBE, "--ignored", "--nocapture"])
            .env("CHARIOX_CLAUDE_BIN", &launcher)
            .env("KA_EXPECT_EXECUTABLE", &previous)
            .env("KA_EXPECT_HARNESS", "claude")
            .status()
            .unwrap();
        assert!(
            status.success(),
            "a native update must keep the running provider as holder"
        );
    }

    #[test]
    fn claude_version_attribution_stays_inside_configured_installation() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let install = Install::new();
        let current = install.native("share/claude/versions/2.1.296");
        let previous = install.native("share/claude/versions/2.1.292");
        std::env::set_var("CHARIOX_CLAUDE_BIN", &current);
        assert_eq!(
            provider_harness(previous.to_str().unwrap()),
            Some("claude".into())
        );
        for relative in [
            "other/claude/versions/2.1.292",
            "share/claude/versions/bash",
            "share/claude/versions/2.1.292.extra",
        ] {
            let unrelated = install.native(relative);
            assert_eq!(provider_harness(unrelated.to_str().unwrap()), None);
        }
        let outside = install.native("other/2.1.290");
        std::os::unix::fs::symlink(&outside, install.0.join("share/claude/versions/2.1.290"))
            .unwrap();
        assert_eq!(provider_harness(outside.to_str().unwrap()), None);
    }

    #[test]
    fn unknown_requester_does_not_select_a_provider_sibling() {
        crate::test_support::isolated_env_test!();
        let install = Install::new();
        let native = install.native("bin/codex");
        // Name every harness by a fixture, so a real Codex, Claude Code or OpenCode
        // above this test process in the OS ancestry is not an installed harness.
        let claude = install.native("bin/claude");
        let opencode = install.native("bin/opencode");
        let mut sibling = crate::process_spawn::command(&native)
            .args(["-c", "sleep 2; exit 0"])
            .spawn()
            .unwrap();
        let status = crate::process_spawn::command("/bin/bash")
            .args(["-c", "\"$@\"; exit $?", "unknown"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", PROBE, "--ignored", "--nocapture"])
            .env("CHARIOX_CODEX_BIN", &native)
            .env("CHARIOX_CLAUDE_BIN", &claude)
            .env("CHARIOX_OPENCODE_BIN", &opencode)
            .env("KA_EXPECT_UNKNOWN", "1")
            .env("KA_SIBLING_PID", sibling.id().to_string())
            .status()
            .unwrap();
        sibling.wait().unwrap();
        assert!(
            status.success(),
            "known provider outside ancestry cannot become the holder"
        );
    }

    // EXT-21: Codex runs each sandboxed tool command under a helper that is the Codex
    // executable again; the helper ends with the command, the session holds the grant.
    #[test]
    fn default_holder_is_the_outermost_run_of_one_harness() {
        crate::test_support::isolated_env_test!();
        let install = Install::new();
        let native = install.native("bin/codex");
        let shell = "\"$@\"; exit $?";
        let status = crate::process_spawn::command(&native)
            .args(["-c", shell, "session"])
            .arg(&native)
            .args(["-c", shell, "helper", "/bin/bash", "-c", shell, "tool"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", PROBE, "--ignored", "--nocapture"])
            .env("CHARIOX_CODEX_BIN", &native)
            .env("KA_EXPECT_EXECUTABLE", &native)
            .env("KA_EXPECT_HARNESS", "codex")
            .env("KA_EXPECT_OUTERMOST", "1")
            .status()
            .unwrap();
        assert!(
            status.success(),
            "a per-command helper of the harness must not hold the grant"
        );
    }

    #[test]
    fn this_process_is_in_the_kernels_pid_namespace() {
        assert!(!super::super::process::in_nested_pid_namespace(std::process::id()).unwrap());
    }

    fn default_holder_pid() -> u32 {
        let peer = super::super::process::inspect(std::process::id())
            .unwrap()
            .0;
        default_holder(&peer).unwrap().pid
    }

    #[test]
    #[ignore = "subprocess entry point exercised by launcher parent regressions"]
    fn launcher_probe() {
        if std::env::var_os("KA_EXPECT_UNKNOWN").is_some() {
            let peer = super::super::process::inspect(std::process::id())
                .unwrap()
                .0;
            let (_, parent) = super::super::process::inspect(peer.pid).unwrap();
            let (_, grandparent) = super::super::process::inspect(parent).unwrap();
            let selected = default_holder_pid();
            assert_eq!(selected, grandparent);
            assert_eq!(
                project(&super::super::process::inspect(selected).unwrap().0).provider_harness,
                None
            );
            let sibling = std::env::var("KA_SIBLING_PID").unwrap().parse().unwrap();
            assert!(super::super::process::holder(&peer, sibling).is_err());
            return;
        }
        let expected = std::env::var("KA_EXPECT_EXECUTABLE").unwrap();
        let pid = default_holder_pid();
        let peer = super::super::process::inspect(std::process::id())
            .unwrap()
            .0;
        let selected = super::super::process::holder(&peer, pid).unwrap();
        assert_eq!(
            selected.executable, expected,
            "holder is the native process, not its launcher or tool helper"
        );
        let harness = std::env::var("KA_EXPECT_HARNESS").unwrap();
        assert!(
            crate::provider::provider_descriptor(&harness).is_some(),
            "invalid fixture provider: {harness}"
        );
        assert_eq!(project(&selected).provider_harness, Some(harness));
        if std::env::var_os("KA_EXPECT_OUTERMOST").is_some() {
            let (_, parent) = super::super::process::inspect(selected.pid).unwrap();
            let parent = super::super::process::inspect(parent).unwrap().0;
            assert_ne!(parent.executable, selected.executable);
            let chain = super::super::process::ancestry(&peer).unwrap();
            assert!(
                chain
                    .iter()
                    .any(|p| p.executable == selected.executable && p.pid != selected.pid),
                "the fixture runs the harness twice"
            );
        }
        let mut reused = selected.clone();
        reused.start += 1;
        assert!(!reused.alive());
        assert!(!reused.contains(&peer));
    }
}

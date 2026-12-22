use std::fs::File;
use std::process::{Command, Stdio};
use std::time::Duration;
use wait_timeout::ChildExt;

const CHILD_TEST: &str = "CHARIOX_ISOLATED_ENV_TEST";

pub(crate) fn environment_test_isolated() -> bool {
    std::env::var_os(CHILD_TEST).is_some()
}

/// For the one test that proves tests wait for `env_lock`, which an isolated child skips.
pub(crate) fn leave_environment_isolation() {
    std::env::remove_var(CHILD_TEST);
}

pub(crate) fn isolate_environment_test(timeout: Duration) -> bool {
    let thread = std::thread::current();
    let name = thread
        .name()
        .expect("environment fixture needs a test name");
    if std::env::var(CHILD_TEST).as_deref() == Ok(name) {
        return false;
    }
    let root = super::TestWorktree::new("environment");
    let mut command = Command::new(std::env::current_exe().expect("test binary should resolve"));
    // The parent already selected this test, including an explicitly requested ignored proof.
    command.args([
        name,
        "--exact",
        "--include-ignored",
        "--nocapture",
        "--test-threads=1",
    ]);
    command.env_clear();
    // Preserve tool locations, never the kernel's bootstrap/provider state.
    for (key, value) in std::env::vars_os() {
        let key_name = key.to_string_lossy();
        if key_name.starts_with("CARGO_")
            || key_name.starts_with("RUSTUP_")
            || matches!(
                key_name.as_ref(),
                "PATH"
                    | "RUST_MIN_STACK"
                    | "LD_LIBRARY_PATH"
                    | "DYLD_LIBRARY_PATH"
                    | "SYSTEMROOT"
                    | "COMSPEC"
                    | "PATHEXT"
                    | "PYTHON"
                    | "NODE"
                    | crate::test_temp_dir::KEEP_VARIABLE
            )
        {
            command.env(key, value);
        }
    }
    for (key, relative) in [
        ("HOME", "home"),
        ("CHARIOX_HOME", "home/.chariox"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_STATE_HOME", "state"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_RUNTIME_DIR", "runtime"),
        ("TMPDIR", "tmp"),
    ] {
        let path = root.path().join(relative);
        std::fs::create_dir_all(&path).expect("isolated environment directory should exist");
        command.env(key, path);
    }
    let stdout = root.path().join("stdout");
    let stderr = root.path().join("stderr");
    command
        .env(CHILD_TEST, name)
        .stdin(Stdio::null())
        .stdout(Stdio::from(File::create(&stdout).unwrap()))
        .stderr(Stdio::from(File::create(&stderr).unwrap()));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // MP-11: retain an exclusive-session launch witness for safe timeout cleanup.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
    }
    // The isolated test is a kernel of its own: its run is its cgroup, and
    // whatever it starts, in any session, ends with it.
    let run = crate::runtime::process_resources::Run::new("isolated-test")
        .expect("an isolated test needs the kernel's cgroup");
    #[cfg(unix)]
    run.join(&mut command);
    let mut child = command
        .spawn()
        .expect("isolated environment test should start");
    run.started(child.id());
    let status = child.wait_timeout(timeout).unwrap();
    run.end();
    if status.is_none() {
        // The std Child handle still owns this unreaped child.
        let _ = child.kill();
        let _ = child.wait();
    }
    let stdout = std::fs::read_to_string(stdout).unwrap();
    let stderr = std::fs::read_to_string(stderr).unwrap();
    assert!(
        status.is_some_and(|status| status.success()) && stdout.contains("running 1 test"),
        "isolated environment test {name} failed ({status:?}):\n{stdout}\n{stderr}"
    );
    for line in child_skip_lines(name, stdout.lines().chain(stderr.lines())) {
        eprintln!("{line}");
    }
    true
}

/// A child that skips still exits as `1 passed`; its parent repeats the skip under the test's name.
pub(crate) fn child_skip_lines<'a>(
    name: &'a str,
    child_lines: impl Iterator<Item = &'a str> + 'a,
) -> impl Iterator<Item = String> + 'a {
    child_lines
        .filter(|line| line.starts_with("SKIP ") || line.starts_with("skipping "))
        .map(move |line| format!("{name}: {line}"))
}

#[cfg(all(test, unix))]
mod tests {
    use std::process::Command;
    use std::time::{Duration, Instant};

    use super::super::{
        detached_job, detached_sleeper_running, environment_test_isolated, TestTempDir,
    };
    use super::child_skip_lines;

    /// Marks the middle process of `an_isolated_test_keeps_its_directory_when_asked`.
    const KEEP_PROBE: &str = "CHARIOX_KEEP_PROBE";

    /// The job sleeps this many seconds, so the owner finds it by its arguments.
    fn sleep_seconds(owner: u32) -> u32 {
        200_000 + owner % 100_000
    }

    #[test]
    fn an_isolated_test_leaves_no_detached_session_running() {
        let isolated = environment_test_isolated();
        let owner = if isolated {
            std::os::unix::process::parent_id()
        } else {
            std::process::id()
        };
        let seconds = sleep_seconds(owner);
        if super::isolate_environment_test(Duration::from_secs(180)) {
            assert!(
                !detached_sleeper_running(seconds),
                "the isolated test left `sleep {seconds}` running in a session of its own"
            );
            return;
        }
        let started = Command::new("sh")
            .arg("-c")
            .arg(detached_job("/dev/null", seconds))
            .status()
            .expect("detached job should start");
        assert!(started.success());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !detached_sleeper_running(seconds) {
            assert!(Instant::now() < deadline, "the detached job should start");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Three processes: this test; a copy asked to keep test directories, which runs the
    /// isolated fixture; and the isolated child that creates a test directory.
    #[test]
    fn an_isolated_test_keeps_its_directory_when_asked() {
        if environment_test_isolated() {
            drop(TestTempDir::new("kept-by-isolated-child"));
            return;
        }
        let name = std::thread::current().name().unwrap().to_string();
        if std::env::var_os(KEEP_PROBE).is_some() {
            assert!(super::isolate_environment_test(Duration::from_secs(180)));
            return;
        }
        let scratch = TestTempDir::new("keep-probe");
        let output = Command::new(std::env::current_exe().unwrap())
            .args([name.as_str(), "--exact", "--nocapture", "--test-threads=1"])
            .env(KEEP_PROBE, "1")
            .env(crate::test_temp_dir::KEEP_VARIABLE, "1")
            .env("TMPDIR", scratch.path())
            .env("CHARIOX_TEST_WORKTREE_ROOT", scratch.path())
            .output()
            .expect("the keeping copy should start");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        let fixture = std::fs::read_dir(scratch.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("chariox-test-worktree-environment-")
            })
            .expect("the isolated fixture's directory should be kept");
        let kept = std::fs::read_dir(fixture.join("tmp/chariox-tests"))
            .expect("the isolated child's test directory should be kept")
            .count();
        assert_eq!(kept, 1);
        assert!(
            stderr.contains(&fixture.display().to_string()),
            "stderr should name {}: {stderr}",
            fixture.display()
        );
    }

    #[test]
    fn an_isolated_test_does_not_inherit_open_parent_stdin() {
        const STDIN_PROBE: &str = "CHARIOX_ISOLATED_STDIN_PROBE";
        if environment_test_isolated() {
            use std::io::Read;
            let mut bytes = Vec::new();
            std::io::stdin()
                .read_to_end(&mut bytes)
                .expect("isolated child stdin should reach immediate EOF");
            assert!(bytes.is_empty(), "isolated child stdin should be /dev/null");
            return;
        }
        let name = std::thread::current().name().unwrap().to_string();
        if std::env::var_os(STDIN_PROBE).is_some() {
            assert!(super::isolate_environment_test(Duration::from_secs(5)));
            return;
        }
        let scratch = TestTempDir::new("isolated-stdin-probe");
        let stdout_path = scratch.path().join("stdout");
        let stderr_path = scratch.path().join("stderr");
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([name.as_str(), "--exact", "--nocapture", "--test-threads=1"])
            .env(STDIN_PROBE, "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::from(
                std::fs::File::create(&stdout_path).unwrap(),
            ))
            .stderr(std::process::Stdio::from(
                std::fs::File::create(&stderr_path).unwrap(),
            ))
            .spawn()
            .expect("stdin probe parent should spawn");
        let _open_stdin = child.stdin.take().expect("piped stdin should exist");
        let status = wait_timeout::ChildExt::wait_timeout(&mut child, Duration::from_secs(15))
            .expect("wait_timeout should succeed");
        if status.is_none() {
            // The std Child handle still owns this unreaped child.
            let _ = child.kill();
            let _ = child.wait();
        }
        let stdout = std::fs::read_to_string(&stdout_path).unwrap_or_default();
        let stderr = std::fs::read_to_string(&stderr_path).unwrap_or_default();
        assert!(
            status.is_some_and(|s| s.success()),
            "isolated environment test inherited open parent stdin ({status:?}):\n{stdout}\n{stderr}"
        );
    }

    #[test]
    fn a_child_skip_is_repeated_under_the_parents_test_name() {
        let child = "running 1 test\nSKIP needs user namespaces; run in a systemd unit\ntest t ... ok\nskipping nothing here";
        assert_eq!(
            child_skip_lines("route3", child.lines()).collect::<Vec<_>>(),
            [
                "route3: SKIP needs user namespaces; run in a systemd unit",
                "route3: skipping nothing here"
            ]
        );
        assert_eq!(child_skip_lines("route3", "1 passed".lines()).count(), 0);
    }
}

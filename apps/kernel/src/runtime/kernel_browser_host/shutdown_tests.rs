//! Row 1392: browser host shutdown during kernel restart / hot reload must be strictly bounded:
//! time out, force-kill the browser host and its owned descendants, and let the restart continue.
#![cfg(unix)]

use super::*;
use crate::runtime::state::DaemonAppStateExt as _;
use crate::test_temp_dir::TestTempDir;
use serde_json::json;
use std::time::{Duration, Instant};

/// Controller that handles health/protect/browser start, spawns a background descendant in its
/// process group, records both PIDs, and then hangs on `"shutdown"` without replying or exiting.
const HUNG_SHUTDOWN_CONTROLLER: &str = r#"set -eu
root=$1
printf '%s\n' "$$" > "$root/controller.pid"
sleep 60 </dev/null >/dev/null 2>&1 &
printf '%s\n' "$!" > "$root/descendant.pid"
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 case "$request" in
 *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
 *'"method":"host.protect"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
 *'"method":"host.browser"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":[]}}\n' "$id" ;;
 *'"method":"shutdown"'*) sleep 60 ;;
 esac
done
"#;

/// Controller that rejects `"shutdown"` with `controller_busy` (saturated queue) and stays alive.
const BUSY_SHUTDOWN_CONTROLLER: &str = r#"set -eu
root=$1
printf '%s\n' "$$" > "$root/controller.pid"
sleep 60 </dev/null >/dev/null 2>&1 &
printf '%s\n' "$!" > "$root/descendant.pid"
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 case "$request" in
 *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
 *'"method":"host.protect"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
 *'"method":"host.browser"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":[]}}\n' "$id" ;;
 *'"method":"shutdown"'*) printf '{"id":%s,"ok":false,"error":{"code":"controller_busy","message":"controller queue is full"}}\n' "$id"; sleep 60 ;;
 esac
done
"#;

/// Controller that replies `ok: true` to `"shutdown"` and then hangs without exiting,
/// exercising the `terminate_child` `wait_timeout` path holding `child.lock()`.
const OK_REPLY_THEN_HANG_CONTROLLER: &str = r#"set -eu
root=$1
printf '%s\n' "$$" > "$root/controller.pid"
sleep 60 </dev/null >/dev/null 2>&1 &
printf '%s\n' "$!" > "$root/descendant.pid"
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 case "$request" in
 *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
 *'"method":"host.protect"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
 *'"method":"host.browser"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":[]}}\n' "$id" ;;
 *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; sleep 60 ;;
 esac
done
"#;

/// Controller that hangs on `op: "snapshot"` while an in-flight locked RPC holds `browser.lock()`.
const WEDGED_INFLIGHT_CONTROLLER: &str = r#"set -eu
root=$1
printf '%s\n' "$$" > "$root/controller.pid"
sleep 60 </dev/null >/dev/null 2>&1 &
printf '%s\n' "$!" > "$root/descendant.pid"
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 case "$request" in
 *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
 *'"method":"host.protect"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
 *'"op":"start"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":[]}}\n' "$id" ;;
 *'"op":"snapshot"'*) printf 'wedged\n' > "$root/wedged"; sleep 60 ;;
 *'"method":"shutdown"'*) sleep 60 ;;
 esac
done
"#;

struct CleanupPids(Vec<i32>);

impl Drop for CleanupPids {
    fn drop(&mut self) {
        for &pid in &self.0 {
            if pid > 1 {
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
    }
}

fn read_pid(path: &std::path::Path) -> i32 {
    for _ in 0..100 {
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Ok(pid) = text.trim().parse::<i32>() {
                if pid > 1 {
                    return pid;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out reading PID from {}", path.display());
}

fn process_alive(pid: i32) -> bool {
    if pid <= 1 {
        return false;
    }
    let rc = unsafe { libc::kill(pid, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn wait_until_dead(pid: i32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !process_alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    !process_alive(pid)
}

fn start_fixture_host(
    label: &str,
    script_body: &str,
    backend_timeout: Duration,
) -> (TestTempDir, KernelBrowserHost, CleanupPids, i32, i32) {
    let dir = TestTempDir::new(label);
    let script = dir.path().join("controller.sh");
    std::fs::write(&script, script_body).unwrap();
    let host = KernelBrowserHost::new(dir.path().to_path_buf());
    host.install_fixture_backend_with_timeout("alice", &script, dir.path(), backend_timeout);
    host.protected_request(
        "alice",
        None,
        "host.browser",
        json!({"op": "start"}),
        json!({"values": [], "targets": [], "unknown": false}),
    )
    .unwrap();
    let controller_pid = read_pid(&dir.path().join("controller.pid"));
    let descendant_pid = read_pid(&dir.path().join("descendant.pid"));
    let cleanup = CleanupPids(vec![descendant_pid, controller_pid]);
    assert!(process_alive(controller_pid));
    assert!(process_alive(descendant_pid));
    (dir, host, cleanup, controller_pid, descendant_pid)
}

#[test]
fn row1392_hung_shutdown_rpc_is_bounded_and_kills_controller_and_descendant() {
    let (_dir, host, _cleanup, controller_pid, descendant_pid) = start_fixture_host(
        "r1392-hung-shutdown",
        HUNG_SHUTDOWN_CONTROLLER,
        Duration::from_secs(20),
    );

    let started = Instant::now();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let host_for_shutdown = host.clone();
    std::thread::spawn(move || {
        let _ = tx.send(host_for_shutdown.shutdown());
    });
    let result = rx
        .recv_timeout(Duration::from_secs(6))
        .expect("host.shutdown() must not hang when browser controller ignores shutdown");
    assert!(
        result.is_ok(),
        "bounded shutdown should allow restart to continue: {result:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "shutdown took {:?}, expected bounded < 6s",
        started.elapsed()
    );
    assert!(
        wait_until_dead(controller_pid, Duration::from_secs(2)),
        "hung controller PID {controller_pid} must be killed"
    );
    assert!(
        wait_until_dead(descendant_pid, Duration::from_secs(2)),
        "owned browser descendant PID {descendant_pid} must be killed"
    );
}

#[test]
fn row1392_controller_busy_on_shutdown_force_kills_promptly() {
    let (_dir, host, _cleanup, controller_pid, descendant_pid) = start_fixture_host(
        "r1392-busy-shutdown",
        BUSY_SHUTDOWN_CONTROLLER,
        Duration::from_secs(20),
    );

    let started = Instant::now();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let host_for_shutdown = host.clone();
    std::thread::spawn(move || {
        let _ = tx.send(host_for_shutdown.shutdown());
    });
    let result = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("host.shutdown() must not wait full timeout after controller_busy");
    assert!(
        result.is_ok(),
        "shutdown should succeed after force-kill: {result:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "controller_busy rejection should force-kill immediately without waiting for exit timeout; took {:?}",
        started.elapsed()
    );
    assert!(
        wait_until_dead(controller_pid, Duration::from_secs(2)),
        "busy controller PID {controller_pid} must be killed"
    );
    assert!(
        wait_until_dead(descendant_pid, Duration::from_secs(2)),
        "owned browser descendant PID {descendant_pid} must be killed"
    );
}

#[test]
fn row1392_wedged_inflight_rpc_holding_backend_lock_does_not_deadlock_shutdown() {
    let (dir, host, _cleanup, controller_pid, descendant_pid) = start_fixture_host(
        "r1392-wedged-lock",
        WEDGED_INFLIGHT_CONTROLLER,
        Duration::from_secs(20),
    );

    let inflight_host = host.clone();
    let inflight = std::thread::spawn(move || {
        inflight_host.protected_request(
            "alice",
            None,
            "host.browser",
            json!({"op": "snapshot"}),
            json!({"values": [], "targets": [], "unknown": false}),
        )
    });
    let wedged_marker = dir.path().join("wedged");
    for _ in 0..100 {
        if wedged_marker.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        wedged_marker.exists(),
        "in-flight snapshot RPC should have entered the wedged controller"
    );
    let browser_lock = host
        .inner
        .lock()
        .unwrap()
        .browsers
        .get("alice")
        .unwrap()
        .clone();
    assert!(
        browser_lock.try_lock().is_err(),
        "in-flight snapshot RPC must genuinely hold browser.lock() so shutdown exercises ShutdownHandle::force_kill()"
    );
    drop(browser_lock);

    let started = Instant::now();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let host_for_shutdown = host.clone();
    std::thread::spawn(move || {
        let _ = tx.send(host_for_shutdown.shutdown());
    });
    let result = rx
        .recv_timeout(Duration::from_secs(6))
        .expect("host.shutdown() must not deadlock behind a wedged in-flight browser RPC");
    assert!(result.is_ok(), "bounded shutdown must succeed: {result:?}");
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "shutdown took {:?}, expected bounded < 6s",
        started.elapsed()
    );
    assert!(
        wait_until_dead(controller_pid, Duration::from_secs(2)),
        "wedged controller PID {controller_pid} must be killed"
    );
    assert!(
        wait_until_dead(descendant_pid, Duration::from_secs(2)),
        "owned browser descendant PID {descendant_pid} must be killed"
    );
    assert!(
        inflight.join().unwrap().is_err(),
        "in-flight RPC must fail promptly once shutdown kills the wedged controller"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row1392_runtime_shutdown_cleanup_completes_when_browser_host_is_wedged() {
    let dir = TestTempDir::new("r1392-runtime-shutdown");
    let script = dir.path().join("controller.sh");
    std::fs::write(&script, WEDGED_INFLIGHT_CONTROLLER).unwrap();

    use crate::app::DaemonAppUpperExt as _;
    let app = crate::DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).unwrap();
    let browser_host = app.kernel_browser_host();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        4,
    );
    let runtime = router.runtime_state();
    browser_host.install_fixture_backend_with_timeout(
        "alice",
        &script,
        dir.path(),
        Duration::from_secs(20),
    );
    browser_host
        .protected_request(
            "alice",
            None,
            "host.browser",
            json!({"op": "start"}),
            json!({"values": [], "targets": [], "unknown": false}),
        )
        .unwrap();
    let controller_pid = read_pid(&dir.path().join("controller.pid"));
    let descendant_pid = read_pid(&dir.path().join("descendant.pid"));
    let _cleanup = CleanupPids(vec![descendant_pid, controller_pid]);

    let inflight_host = browser_host.clone();
    let inflight = std::thread::spawn(move || {
        inflight_host.protected_request(
            "alice",
            None,
            "host.browser",
            json!({"op": "snapshot"}),
            json!({"values": [], "targets": [], "unknown": false}),
        )
    });
    let wedged_marker = dir.path().join("wedged");
    for _ in 0..100 {
        if wedged_marker.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(wedged_marker.exists());
    let browser_lock = browser_host
        .inner
        .lock()
        .unwrap()
        .browsers
        .get("alice")
        .unwrap()
        .clone();
    assert!(
        browser_lock.try_lock().is_err(),
        "in-flight snapshot RPC must genuinely hold browser.lock() during runtime.shutdown_cleanup()"
    );
    drop(browser_lock);

    let outcome = tokio::time::timeout(Duration::from_secs(7), runtime.shutdown_cleanup())
        .await
        .expect("KernelRuntimeState::shutdown_cleanup() must not hang at kernel browser stage");
    assert!(
        outcome.is_ok(),
        "shutdown_cleanup() must complete cleanly so hot reload / restart continues: {outcome:?}"
    );
    assert!(wait_until_dead(controller_pid, Duration::from_secs(2)));
    assert!(wait_until_dead(descendant_pid, Duration::from_secs(2)));
    assert!(inflight.join().unwrap().is_err());
}

#[test]
fn row1392_browser_controller_store_shutdown_is_bounded_and_kills_hung_controller() {
    use crate::runtime::browser_controller_process::{
        BrowserControllerProcessState, BrowserControllerProcessStore,
    };

    let dir = TestTempDir::new("r1392-store-shutdown");
    let script = dir.path().join("controller.sh");
    std::fs::write(&script, HUNG_SHUTDOWN_CONTROLLER).unwrap();
    let store = BrowserControllerProcessStore::new(
        "/bin/sh",
        vec![
            script.display().to_string(),
            dir.path().display().to_string(),
        ],
        Duration::from_secs(20),
    );
    store.acquire("room-r1392").unwrap();
    let controller_pid = read_pid(&dir.path().join("controller.pid"));
    let descendant_pid = read_pid(&dir.path().join("descendant.pid"));
    let _cleanup = CleanupPids(vec![descendant_pid, controller_pid]);

    let started = Instant::now();
    let snapshot = store
        .shutdown_with_budget(Duration::from_millis(500))
        .expect("bounded store shutdown should succeed")
        .expect("store should return stopped snapshot");
    assert_eq!(snapshot.state, BrowserControllerProcessState::Stopped);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "store shutdown took {:?}, expected bounded < 3s",
        started.elapsed()
    );
    assert!(wait_until_dead(controller_pid, Duration::from_secs(2)));
    assert!(wait_until_dead(descendant_pid, Duration::from_secs(2)));
}

#[test]
fn row1392_ok_shutdown_reply_that_hangs_before_exit_is_force_killed_within_budget() {
    let (_dir, host, _cleanup, controller_pid, descendant_pid) = start_fixture_host(
        "r1392-ok-reply-hang",
        OK_REPLY_THEN_HANG_CONTROLLER,
        Duration::from_secs(20),
    );

    let started = Instant::now();
    let result = host.shutdown_with_budget(Duration::from_millis(400));
    assert!(result.is_ok(), "bounded shutdown must succeed: {result:?}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "shutdown after ok reply + exit hang took {:?}, expected bounded < 2s",
        started.elapsed()
    );
    assert!(wait_until_dead(controller_pid, Duration::from_secs(2)));
    assert!(wait_until_dead(descendant_pid, Duration::from_secs(2)));
}

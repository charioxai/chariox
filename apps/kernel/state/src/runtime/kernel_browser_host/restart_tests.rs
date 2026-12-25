//! Row 548: restart the user's browser. The controller process ends and a fresh one starts; nothing keeps the browser down.
use super::*;
use serde_json::json;

const CONTROLLER: &str = r#"set -eu
root=$1
printf 'boot\n' >> "$root/boots"
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 case "$request" in
 *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
 *'"method":"host.protect"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
 *'"op":"stop"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","tabs":[]}}\n' "$id" ;;
 *'"method":"host.browser"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":[{"tab_id":"host-tab-a","document_id":"d"},{"tab_id":"host-tab-b","document_id":"e","opener_tab_id":"host-tab-a"}]}}\n' "$id" ;;
 *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
 esac
done
"#;

fn host() -> (KernelBrowserHost, std::path::PathBuf) {
    let root =
        std::env::temp_dir().join(format!("chariox-restart-{:032x}", rand::random::<u128>()));
    std::fs::create_dir(&root).unwrap();
    let script = root.join("controller.sh");
    std::fs::write(&script, CONTROLLER).unwrap();
    let host = KernelBrowserHost::new(root.clone());
    host.install_fixture_backend("alice", &script, &root);
    (host, root)
}

fn request(host: &KernelBrowserHost, op: &str) -> Result<Value, String> {
    host.protected_request(
        "alice",
        None,
        "host.browser",
        json!({"op": op}),
        json!({"values":[],"targets":[],"unknown":false}),
    )
}

fn boots(root: &std::path::Path) -> usize {
    std::fs::read_to_string(root.join("boots")).map_or(0, |text| text.lines().count())
}

#[test]
fn restart_starts_a_fresh_controller_and_answers_with_the_restored_tabs() {
    let (host, root) = host();
    request(&host, "start").unwrap();
    assert_eq!(boots(&root), 1);
    let restarted = request(&host, "restart").unwrap();
    assert_eq!(boots(&root), 2, "the controller process was replaced");
    assert_eq!(restarted["tabs"][1]["opener_tab_id"], "host-tab-a");
    // Nothing keeps the browser down: an observation after a restart is served, as it is not after a stop.
    request(&host, "state").unwrap();
    assert_eq!(boots(&root), 2);
    host.shutdown().ok();
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn restart_after_a_stop_brings_the_browser_back_where_state_alone_cannot() {
    let (host, root) = host();
    request(&host, "start").unwrap();
    request(&host, "stop").unwrap();
    let refused = request(&host, "state").unwrap_err();
    assert!(refused.contains("browser_unavailable"), "{refused}");
    request(&host, "restart").unwrap();
    request(&host, "state").unwrap();
    host.shutdown().ok();
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn restart_of_a_browser_that_never_started_just_starts_it() {
    let (host, root) = host();
    let started = request(&host, "restart").unwrap();
    assert_eq!(boots(&root), 1);
    assert_eq!(started["tabs"][0]["tab_id"], "host-tab-a");
    host.shutdown().ok();
    std::fs::remove_dir_all(root).ok();
}

const IDLE_REAP_CONTROLLER: &str = r#"set -eu
root=$1
printf 'boot\n' >> "$root/boots"
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 case "$request" in
 *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
 *'"method":"host.protect"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
 *'"op":"stop"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","tabs":[]}}\n' "$id" ;;
 *'"op":"display_subscribe"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"subscription_id":"sub-1"}}\n' "$id" ;;
 *'"op":"display_park"'*) printf '{"id":%s,"ok":true,"result":{"ok":true}}\n' "$id" ;;
 *'"op":"display_resume"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"subscription_id":"sub-2","source":{"kind":"browser_window"}}}\n' "$id" ;;
 *'"op":"unsubscribe"'*) printf '{"id":%s,"ok":true,"result":{"ok":true}}\n' "$id" ;;
 *'"method":"host.browser"'*)
   if [ -f "$root/empty" ]; then
     printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":[]}}\n' "$id"
   else
     printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":[{"tab_id":"host-tab-a","document_id":"d"}]}}\n' "$id"
   fi ;;
 *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
 esac
done
"#;

#[test]
fn row_1362_idle_empty_browser_is_reaped_and_restarts_on_demand_while_active_stays_alive() {
    let temp = crate::test_support::TestTempDir::new("row-1362-browser-idle-reap");
    let root = temp.path().to_path_buf();
    let script = root.join("controller.sh");
    std::fs::write(&script, IDLE_REAP_CONTROLLER).unwrap();
    let empty_flag = root.join("empty");
    std::fs::write(&empty_flag, b"1").unwrap();

    let host = KernelBrowserHost::new(root.clone());
    host.install_fixture_backend("alice", &script, &root);
    let timeout = Duration::from_secs(20);

    // 1. Start with 0 open tabs and no display viewer.
    request(&host, "start").unwrap();
    assert_eq!(boots(&root), 1);
    assert_eq!(
        host.reap_idle_browsers_at(std::time::Instant::now() + Duration::from_secs(10), timeout),
        0,
        "browser must not be reaped before the idle timeout elapses"
    );
    assert_eq!(
        host.reap_idle_browsers_at(std::time::Instant::now() + Duration::from_secs(25), timeout),
        1,
        "idle browser with 0 tabs and no viewer must be reaped after timeout"
    );
    let err = request(&host, "state").unwrap_err();
    assert!(err.contains("browser_unavailable"), "{err}");

    // Idle reap does not mark stopped_by_request: unless_stopped start brings it back cleanly.
    host.protected_request(
        "alice",
        None,
        "host.browser",
        json!({"op": "start", "unless_stopped": true}),
        json!({"values":[],"targets":[],"unknown":false}),
    )
    .unwrap();
    assert_eq!(boots(&root), 2);

    // 2. While a display viewer is subscribed, parked, or resumed (even with 0 tabs and past
    // idle_timeout), keep the browser alive; once unsubscribed on the resumed ID and idle, reap it.
    host.protected_request(
        "alice",
        None,
        "host.browser",
        json!({"op": "display_subscribe", "observed_by": "human-1", "target": {"kind": "browser_window"}}),
        json!({"values":[],"targets":[],"unknown":false}),
    )
    .unwrap();
    assert_eq!(
        host.reap_idle_browsers_at(std::time::Instant::now() + Duration::from_secs(25), timeout),
        0,
        "active display viewer must keep browser alive even past idle_timeout"
    );
    host.protected_request(
        "alice",
        None,
        "host.browser",
        json!({"op": "display_park", "subscription_id": "sub-1"}),
        json!({"values":[],"targets":[],"unknown":false}),
    )
    .unwrap();
    assert_eq!(
        host.reap_idle_browsers_at(std::time::Instant::now() + Duration::from_secs(25), timeout),
        0,
        "display_park must renew the display viewer lease"
    );
    host.protected_request(
        "alice",
        None,
        "host.browser",
        json!({"op": "display_resume", "observed_by": "human-1", "subscription_id": "sub-1"}),
        json!({"values":[],"targets":[],"unknown":false}),
    )
    .unwrap();
    assert_eq!(
        host.reap_idle_browsers_at(std::time::Instant::now() + Duration::from_secs(25), timeout),
        0,
        "display_resume must track the new subscription ID so the viewer stays protected"
    );
    // Simulate an L3 DirectFrames stream past the 60s viewer lease: touch_display_subscription
    // refreshes both last_activity and display_subscriptions so the viewer stays protected across
    // lease handover and subsequent display_park renewals keep working.
    host.touch_display_subscription("alice", "sub-2");
    assert_eq!(
        host.reap_idle_browsers_at(std::time::Instant::now() + Duration::from_secs(25), timeout),
        0,
        "L3 direct-frame lease touch must keep 0-tab browser alive past idle_timeout"
    );
    host.protected_request(
        "alice",
        None,
        "host.browser",
        json!({"op": "unsubscribe", "subscription_id": "sub-2"}),
        json!({"values":[],"targets":[],"unknown":false}),
    )
    .unwrap();
    assert_eq!(
        host.reap_idle_browsers_at(std::time::Instant::now() + Duration::from_secs(25), timeout),
        1,
        "unsubscribed 0-tab browser must be reaped after idle timeout"
    );

    // 3. A browser with an open tab is never reaped by the 0-tab idle reaper.
    std::fs::remove_file(&empty_flag).unwrap();
    request(&host, "start").unwrap();
    assert_eq!(boots(&root), 3);
    assert_eq!(
        host.reap_idle_browsers_at(
            std::time::Instant::now() + Duration::from_secs(120),
            timeout
        ),
        0,
        "browser with open tabs must stay alive"
    );
    request(&host, "state").unwrap();
    assert_eq!(boots(&root), 3);

    host.shutdown().ok();
}

#[test]
fn asking_for_signed_in_sites_does_not_keep_an_empty_browser_running() {
    let temp = crate::test_support::TestTempDir::new("row-1637-browser-idle-sites");
    let root = temp.path().to_path_buf();
    let script = root.join("controller.sh");
    std::fs::write(&script, IDLE_REAP_CONTROLLER).unwrap();
    std::fs::write(root.join("empty"), b"1").unwrap();
    let host = KernelBrowserHost::new(root.clone());
    host.install_fixture_backend("alice", &script, &root);
    let timeout = Duration::from_secs(20);

    request(&host, "start").unwrap();
    let started = std::time::Instant::now();
    // Settings > Apps asks this every few seconds while it is open.
    request(&host, "signed_in_sites").unwrap();
    assert_eq!(
        host.reap_idle_browsers_at(started + timeout, timeout),
        1,
        "the question is not use of the Browser: it stops when its idle time is over"
    );
}

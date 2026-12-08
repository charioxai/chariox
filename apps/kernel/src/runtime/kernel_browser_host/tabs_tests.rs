//! MP-08/MP-11: authenticated agents open shared tabs, terminal inventory watches them.
use super::*;
use serde_json::json;
const POPUP_AFTER_INPUT_CONTROLLER: &str = r#"set -eu
acted=0
action=
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 case "$request" in
 *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
 *'"method":"host.protect"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
 *'"op":"input"'*) acted=1; action=${request#*'"_action_id":"'}; action=${action%%'"'*}; printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":[{"tab_id":"source","document_id":"doc"},{"tab_id":"other","document_id":"other"}]}}\n' "$id" ;;
 *'"method":"host.browser"'*)
 if [ "$acted" = 1 ]; then
 printf '{"id":%s,"ok":true,"result":{"generation":1,"_tab_creation_actions":{"popup":"%s"},"_tab_openers":{"native":"source","other-popup":"other"},"tabs":[{"tab_id":"source","document_id":"doc"},{"tab_id":"other","document_id":"other"},{"tab_id":"popup","document_id":"popup"},{"tab_id":"native","document_id":"native"},{"tab_id":"other-popup","document_id":"other-popup"}]}}\n' "$id" "$action"
 else
 printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":[{"tab_id":"source","document_id":"doc"},{"tab_id":"other","document_id":"other"}]}}\n' "$id"
 fi ;;
 *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
 esac
done
"#;
#[test]
fn mp08_delayed_popup_inventory_preserves_completed_agent_action_attribution() {
    let root = std::env::temp_dir().join(format!(
        "chariox-am6-delayed-{:032x}",
        rand::random::<u128>()
    ));
    std::fs::create_dir(&root).unwrap();
    let script = root.join("controller.sh");
    std::fs::write(&script, POPUP_AFTER_INPUT_CONTROLLER).unwrap();
    let host = KernelBrowserHost::new(root.clone());
    host.install_fixture_backend("alice", &script, &root);
    host.backend("alice")
        .unwrap()
        .lock()
        .unwrap()
        .start()
        .unwrap();
    host.load_for(
        "alice",
        "mara",
        crate::runtime::kernel_browser_host::KernelBrowserCapability::Browser,
    );
    let policy = json!({"values":[],"targets":[],"unknown":false});
    let action = host.protected_request("alice", Some("mara"), "host.browser", json!({"op":"input","tab_id":"source","generation":1,"document_id":"doc","input":{"kind":"click","x":10,"y":10},"_action_id":"caller-forged"}), policy.clone()).unwrap();
    assert_eq!(action["tabs"].as_array().unwrap().len(), 2);
    let before = host.actor_snapshot("alice").unwrap()["input_ownership"].clone();
    let first = host
        .protected_request(
            "alice",
            None,
            "host.browser",
            json!({"op":"state","observed_by":"terminal:one"}),
            policy.clone(),
        )
        .unwrap();
    let second = host
        .protected_request(
            "alice",
            None,
            "host.browser",
            json!({"op":"state","observed_by":"terminal:two"}),
            policy,
        )
        .unwrap();
    let after = host.actor_snapshot("alice").unwrap()["input_ownership"].clone();
    host.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
    for state in [&first, &second] {
        assert!(state.get("_tab_openers").is_none());
        assert!(state.get("_tab_creation_actions").is_none());
        assert_eq!(state["tabs"][2]["opened_by"]["actor_id"], "agent:mara");
        assert!(state["tabs"][3]["opened_by"].is_null());
        assert!(state["tabs"][4]["opened_by"].is_null());
        assert_eq!(state["agent_activity"]["tab_id"], "popup");
    }
    assert_eq!(first["agent_activity"], second["agent_activity"]);
    assert_eq!(before, after);
}

#[test]
fn mp10_agent_lists_and_reaches_the_popup_its_click_opened_while_another_agent_is_focused() {
    let root = std::env::temp_dir().join(format!(
        "chariox-am6-popup-grant-{:032x}",
        rand::random::<u128>()
    ));
    std::fs::create_dir(&root).unwrap();
    let script = root.join("controller.sh");
    std::fs::write(&script, POPUP_AFTER_INPUT_CONTROLLER).unwrap();
    let host = KernelBrowserHost::new(root.clone());
    host.install_fixture_backend("alice", &script, &root);
    host.backend("alice")
        .unwrap()
        .lock()
        .unwrap()
        .start()
        .unwrap();
    host.load_for(
        "alice",
        "mara",
        crate::runtime::kernel_browser_host::KernelBrowserCapability::Browser,
    );
    let policy = json!({"values":[],"targets":[],"unknown":false});
    host.protected_request("alice", Some("mara"), "host.browser", json!({"op":"input","tab_id":"source","generation":1,"document_id":"doc","input":{"kind":"click","x":10,"y":10}}), policy.clone()).unwrap();
    let listed = host
        .protected_request(
            "alice",
            Some("mara"),
            "host.browser",
            json!({"op":"state"}),
            policy.clone(),
        )
        .unwrap();
    let ids = |state: &serde_json::Value| {
        state["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tab| tab["tab_id"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert!(
        ids(&listed).contains(&"popup".to_string()),
        "the click's own popup is listed: {:?}",
        ids(&listed)
    );
    assert!(
        ids(&listed).contains(&"other-popup".to_string()),
        "every agent lists every tab"
    );
    host.protected_request(
        "alice",
        Some("mara"),
        "host.browser",
        json!({"op":"snapshot","tab_id":"popup","generation":1,"document_id":"popup"}),
        policy,
    )
    .unwrap();
    host.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn mp08_every_viewer_sees_agent_opener_and_activity_without_taking_control() {
    let root =
        std::env::temp_dir().join(format!("chariox-am6-tabs-{:032x}", rand::random::<u128>()));
    std::fs::create_dir(&root).unwrap();
    let script = root.join("controller.sh");
    std::fs::write(&script, r#"set -eu
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 case "$request" in
 *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
 *'"method":"host.protect"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
 *'"method":"host.browser"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","generation":1,"tab_id":"host-agent","_tab_openers":{"unrelated":"host-agent"},"tabs":[{"tab_id":"host-agent","document_id":"doc","url":"https://developer.mozilla.org","title":"MDN"}]}}\n' "$id" ;;
 *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
 esac
done
"#).unwrap();
    let host = KernelBrowserHost::new(root.clone());
    host.install_fixture_backend("alice", &script, &root);
    host.backend("alice")
        .unwrap()
        .lock()
        .unwrap()
        .start()
        .unwrap();
    host.load_for(
        "alice",
        "mara",
        crate::runtime::kernel_browser_host::KernelBrowserCapability::Browser,
    );
    let policy = json!({"values":[],"targets":[],"unknown":false});
    host.protected_request(
        "alice",
        Some("mara"),
        "host.browser",
        json!({"op":"open","url":"https://developer.mozilla.org"}),
        policy.clone(),
    )
    .unwrap();
    let before = host.actor_snapshot("alice").unwrap()["input_ownership"].clone();
    let mut receipts = Vec::new();
    for viewer in ["terminal:one", "terminal:two"] {
        let result = host
            .protected_request(
                "alice",
                None,
                "host.browser",
                json!({"op":"state","observed_by":viewer}),
                policy.clone(),
            )
            .unwrap();
        receipts.push(result);
    }
    let after = host.actor_snapshot("alice").unwrap()["input_ownership"].clone();
    host.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
    for result in receipts {
        assert!(result.get("_tab_openers").is_none());
        assert_eq!(result["tabs"][0]["opened_by"]["actor_id"], "agent:mara");
        // Miguel 2026-10-15: an agent without an alias is "(no-name)", never its id or ref.
        assert_eq!(result["tabs"][0]["opened_by"]["display_label"], "(no-name)");
        assert_eq!(result["tabs"][0]["title"], "MDN");
        assert_eq!(result["tabs"][0]["url"], "https://developer.mozilla.org");
        assert_eq!(result["agent_activity"]["tab_id"], "host-agent");
        assert_eq!(after, before);
    }
}

#[test]
fn mp08_mp10_mp11_downloads_list_every_tab_and_follow_session_cleanup() {
    let root = std::env::temp_dir().join(format!(
        "chariox-download-grant-{:032x}",
        rand::random::<u128>()
    ));
    std::fs::create_dir(&root).unwrap();
    let script = root.join("controller.sh");
    std::fs::write(&script, r#"set -eu
root=$1
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 case "$request" in
 *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
 *'"method":"host.protect"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
 *'"method":"host.downloads.cleanup"'*) printf cleaned > "$root/cleaned"; printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
 *'"method":"host.browser"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tab_id":"mine","tabs":[{"tab_id":"mine","document_id":"d"},{"tab_id":"other","document_id":"x"}],"downloads":[{"download_id":"a","tab_id":"mine","state":"done","path":"/private/room-a/a"},{"download_id":"b","tab_id":"other","state":"done","path":"/private/room-b/b"}]}}\n' "$id" ;;
 *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
 esac
done
"#).unwrap();
    let host = KernelBrowserHost::new(root.clone());
    host.install_fixture_backend("alice", &script, &root);
    host.backend("alice")
        .unwrap()
        .lock()
        .unwrap()
        .start()
        .unwrap();
    host.load_for(
        "alice",
        "mara",
        crate::runtime::kernel_browser_host::KernelBrowserCapability::Browser,
    );
    let policy = json!({"values":[],"targets":[],"unknown":false});
    host.protected_request(
        "alice",
        Some("mara"),
        "host.browser",
        json!({"op":"open","url":"https://example.com","_download_session":"room-a"}),
        policy.clone(),
    )
    .unwrap();
    let state = host
        .protected_request(
            "alice",
            Some("mara"),
            "host.browser",
            json!({"op":"state"}),
            policy.clone(),
        )
        .unwrap();
    // Every agent has the kernel browser: it sees and acts on every tab's downloads.
    assert_eq!(state["downloads"].as_array().unwrap().len(), 2);
    host.protected_request(
        "alice",
        Some("mara"),
        "host.browser",
        json!({"op":"cancel_download","tab_id":"other","generation":1,"download_id":"b"}),
        policy,
    )
    .unwrap();
    host.cleanup_session_downloads("unrelated-room").unwrap();
    assert!(!root.join("cleaned").exists());
    host.backend("alice")
        .unwrap()
        .lock()
        .unwrap()
        .stop()
        .unwrap();
    host.cleanup_session_downloads("room-a").unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join("cleaned")).unwrap(),
        "cleaned"
    );
    host.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unfocused_agent_lists_every_tab_without_prior_leases() {
    let root = std::env::temp_dir().join(format!(
        "chariox-owner-tabs-{:032x}",
        rand::random::<u128>()
    ));
    std::fs::create_dir(&root).unwrap();
    let script = root.join("controller.sh");
    std::fs::write(&script, POPUP_AFTER_INPUT_CONTROLLER).unwrap();
    let host = KernelBrowserHost::new(root.clone());
    host.install_fixture_backend("alice", &script, &root);
    host.backend("alice")
        .unwrap()
        .lock()
        .unwrap()
        .start()
        .unwrap();
    host.load_for(
        "alice",
        "mara",
        crate::runtime::kernel_browser_host::KernelBrowserCapability::Browser,
    );
    let policy = json!({"values":[],"targets":[],"unknown":false});
    let before = host
        .protected_request(
            "alice",
            Some("mara"),
            "host.browser",
            json!({"op":"state"}),
            policy.clone(),
        )
        .unwrap();
    assert_eq!(before["tabs"].as_array().unwrap().len(), 2);
    host.revoke_agent("mara");
    host.load_for(
        "alice",
        "ben",
        crate::runtime::kernel_browser_host::KernelBrowserCapability::Browser,
    );
    let unfocused = host
        .protected_request(
            "alice",
            Some("ben"),
            "host.browser",
            json!({"op":"state"}),
            policy,
        )
        .unwrap();
    host.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!(
        unfocused["tabs"].as_array().unwrap().len(),
        2,
        "every agent sees the owner's tabs"
    );
}

#[test]
fn row952_host_allows_joining_person_and_idle_agent_tabs_and_refuses_active_agent_conflicts() {
    let root = std::env::temp_dir().join(format!(
        "chariox-row952-host-{:032x}",
        rand::random::<u128>()
    ));
    std::fs::create_dir(&root).unwrap();
    let script = root.join("controller.sh");
    std::fs::write(&script, r#"set -eu
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 case "$request" in
  *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
  *'"method":"host.protect"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
  *'"method":"host.browser"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","generation":1,"tabs":[{"tab_id":"person-tab","document_id":"doc-p"},{"tab_id":"page-popup","document_id":"doc-g"}]}}\n' "$id" ;;
  *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
 esac
done
"#).unwrap();
    let host = KernelBrowserHost::new(root.clone());
    host.install_fixture_backend("alice", &script, &root);
    host.backend("alice")
        .unwrap()
        .lock()
        .unwrap()
        .start()
        .unwrap();
    let policy = json!({"values":[],"targets":[],"unknown":false});
    // Seed both tabs (person-opened and page-opened, no agent opener).
    host.protected_request(
        "alice",
        None,
        "host.browser",
        json!({"op":"state"}),
        policy.clone(),
    )
    .unwrap();
    // Agent Mara joins page-popup directly.
    host.protected_request(
        "alice",
        Some("mara"),
        "host.browser",
        json!({"op":"navigate","tab_id":"page-popup","generation":1,"url":"https://accounts.google.com/"}),
        policy.clone(),
    )
    .unwrap();
    // Agent Noor can still read page-popup while Mara is actively using it.
    host.protected_request(
        "alice",
        Some("noor"),
        "host.browser",
        json!({"op":"snapshot","tab_id":"page-popup","generation":1}),
        policy.clone(),
    )
    .unwrap();
    // Agent Noor's mutation on page-popup is refused while Mara is actively using it.
    let err = host
        .protected_request(
            "alice",
            Some("noor"),
            "host.browser",
            json!({"op":"input","tab_id":"page-popup","generation":1,"document_id":"doc-g","input":{"kind":"click","x":10,"y":10}}),
            policy.clone(),
        )
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("agent_tab_busy"),
        "expected agent_tab_busy, got {err}"
    );
    // Agent Noor can join person-tab without conflict.
    host.protected_request(
        "alice",
        Some("noor"),
        "host.browser",
        json!({"op":"navigate","tab_id":"person-tab","generation":1,"url":"https://example.com/"}),
        policy.clone(),
    )
    .unwrap();
    // Once Mara finishes its turn, Noor can join and mutate page-popup.
    // Checking liveness must never hold the actor lock (KERNEL_LOCK_DISCIPLINE).
    host.release_idle_agents("alice", |agent_id| {
        assert!(
            host.actor_model("alice").unwrap().try_lock().is_ok(),
            "release_idle_agents must drop the actor lock before querying store state"
        );
        agent_id == "noor"
    });
    host.protected_request(
        "alice",
        Some("noor"),
        "host.browser",
        json!({"op":"input","tab_id":"page-popup","generation":1,"document_id":"doc-g","input":{"kind":"click","x":10,"y":10}}),
        policy.clone(),
    )
    .unwrap();
    // The person can always act on a tab an agent is actively using.
    host.protected_request(
        "alice",
        None,
        "host.browser",
        json!({"op":"input","tab_id":"page-popup","generation":1,"document_id":"doc-g","input":{"kind":"click","x":20,"y":20}}),
        policy,
    )
    .unwrap();
    host.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

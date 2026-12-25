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

const ROW_1373_ASSISTANT_TAB_CONTROLLER: &str = r#"set -eu
log="$1"
has_room=0
has_wiki=0
active="google"
emit_tabs() {
  tabs='{"tab_id":"google","document_id":"doc-google"}'
  if [ "$has_room" = 1 ]; then
    tabs="$tabs,{\"tab_id\":\"room-tab\",\"document_id\":\"doc-room\"}"
  fi
  if [ "$has_wiki" = 1 ]; then
    tabs="$tabs,{\"tab_id\":\"wiki-tab\",\"document_id\":\"doc-wiki\"}"
  fi
  printf '[%s]' "$tabs"
}
while IFS= read -r request; do
  id=${request#*:}; id=${id%%,*}
  case "$request" in
  *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
  *'"method":"host.protect"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
  *'"op":"open"'*)
    printf '%s\n' "$request" >> "$log"
    case "$request" in
    *'"_bring_to_front":true'*)
      has_wiki=1
      active="wiki-tab"
      printf '{"id":%s,"ok":true,"result":{"generation":1,"tab_id":"wiki-tab","active_tab_id":"%s","tabs":%s}}\n' "$id" "$active" "$(emit_tabs)" ;;
    *)
      has_room=1
      printf '{"id":%s,"ok":true,"result":{"generation":1,"tab_id":"room-tab","active_tab_id":"%s","tabs":%s}}\n' "$id" "$active" "$(emit_tabs)" ;;
    esac ;;
  *'"op":"navigate"'*)
    printf '%s\n' "$request" >> "$log"
    case "$request" in
    *'"_bring_to_front":true'*)
      tab=${request#*'"tab_id":"'}; tab=${tab%%'"'*}
      active="$tab" ;;
    esac
    printf '{"id":%s,"ok":true,"result":{"generation":1,"active_tab_id":"%s","tabs":%s}}\n' "$id" "$active" "$(emit_tabs)" ;;
  *'"method":"host.browser"'*)
    printf '{"id":%s,"ok":true,"result":{"generation":1,"active_tab_id":"%s","tabs":%s}}\n' "$id" "$active" "$(emit_tabs)" ;;
  *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
  esac
done
"#;

#[test]
fn row_1373_assistant_person_tab_ownership_and_bring_to_front() {
    let root = std::env::temp_dir().join(format!(
        "chariox-r1373-assistant-{:032x}",
        rand::random::<u128>()
    ));
    std::fs::create_dir(&root).unwrap();
    let log = root.join("requests.ndjson");
    let script = root.join("controller.sh");
    std::fs::write(
        &script,
        ROW_1373_ASSISTANT_TAB_CONTROLLER
            .replace("\"$1\"", &format!("{:?}", log.display().to_string())),
    )
    .unwrap();
    let host = KernelBrowserHost::new(root.clone());
    host.install_fixture_backend("alice", &script, &root);
    host.backend("alice")
        .unwrap()
        .lock()
        .unwrap()
        .start()
        .unwrap();
    for agent in ["room-agent", "assistant-1"] {
        host.load_for(
            "alice",
            agent,
            crate::runtime::kernel_browser_host::KernelBrowserCapability::Browser,
        );
    }
    let policy = json!({"values":[],"targets":[],"unknown":false});

    // 1. Regular Room agent opens a tab: Room-scoped (`owner_room_id = "room-1"`), stays hidden from person view.
    let room_open = host
        .protected_request(
            "alice",
            Some("room-agent"),
            "host.browser",
            json!({"op":"open","url":"https://docs.example","focused_agent":true,"_download_session":"room-1"}),
            policy.clone(),
        )
        .unwrap();
    assert_eq!(room_open["tab_id"], "room-tab");

    // 2. Assistant opens a tab (`_person_tab: true`, `_bring_to_front: true`, `_download_session: "assistant-room"`):
    //    belongs to person scope (`owner_room_id: null`) and becomes `active_tab_id`.
    let wiki_open = host
        .protected_request(
            "alice",
            Some("assistant-1"),
            "host.browser",
            json!({"op":"open","url":"https://wikipedia.org","focused_agent":true,"_download_session":"assistant-room","_person_tab":true,"_bring_to_front":true}),
            policy.clone(),
        )
        .unwrap();
    assert_eq!(wiki_open["tab_id"], "wiki-tab");

    // Person-scoped Browser state sees Google + Wikipedia (NOT room-tab) with Wikipedia active.
    let person_state = host
        .protected_request(
            "alice",
            None,
            "host.browser",
            json!({"op":"state","observed_by":"terminal:phone","_owner_scope":"person"}),
            policy.clone(),
        )
        .unwrap();
    let person_tabs: Vec<&str> = person_state["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tab| tab["tab_id"].as_str().unwrap())
        .collect();
    assert_eq!(person_tabs, vec!["google", "wiki-tab"]);
    assert_eq!(person_state["active_tab_id"], "wiki-tab");
    let wiki_row = person_state["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tab| tab["tab_id"] == "wiki-tab")
        .unwrap();
    assert!(wiki_row["owner_room_id"].is_null());

    // 3. Assistant second `open` reuses `wiki-tab` (Row 755 -> rewritten to `navigate`), keeping `_bring_to_front: true`.
    let reused = host
        .protected_request(
            "alice",
            Some("assistant-1"),
            "host.browser",
            json!({"op":"open","url":"https://en.wikipedia.org/wiki/Mars","focused_agent":true,"_download_session":"assistant-room","_person_tab":true,"_bring_to_front":true}),
            policy.clone(),
        )
        .unwrap();
    assert_eq!(reused["tab_id"], "wiki-tab");

    // 4. Assistant direct `navigate` on person-scope `google` gets `_bring_to_front: true`,
    //    whereas direct `navigate` on Room-1's `room-tab` does NOT get `_bring_to_front: true`.
    let nav_google = host
        .protected_request(
            "alice",
            Some("assistant-1"),
            "host.browser",
            json!({"op":"navigate","tab_id":"google","generation":1,"url":"https://google.com/search?q=mars","focused_agent":true,"_download_session":"assistant-room","_person_tab":true}),
            policy.clone(),
        )
        .unwrap();
    assert_eq!(nav_google["active_tab_id"], "google");

    // Release room-agent's active-use hold so assistant-1 can reach room-tab and prove
    // direct Assistant `navigate` on a Room-owned tab still never gets `_bring_to_front`.
    host.release_idle_agents("alice", |agent_id| agent_id != "room-agent");

    let nav_room = host
        .protected_request(
            "alice",
            Some("assistant-1"),
            "host.browser",
            json!({"op":"navigate","tab_id":"room-tab","generation":1,"url":"https://docs.example/2","focused_agent":true,"_download_session":"assistant-room","_person_tab":true}),
            policy,
        )
        .unwrap();
    assert_eq!(nav_room["active_tab_id"], "google");

    host.shutdown().unwrap();
    let logged: Vec<serde_json::Value> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    std::fs::remove_dir_all(root).unwrap();

    // Logged controller calls: [0]=room open, [1]=wiki open, [2]=reused wiki navigate, [3]=direct google navigate, [4]=direct room-tab navigate.
    assert_eq!(logged.len(), 5);
    assert!(logged[0]["params"].get("_bring_to_front").is_none());
    assert_eq!(logged[1]["params"]["_bring_to_front"], true);
    assert_eq!(logged[2]["params"]["op"], "navigate");
    assert_eq!(logged[2]["params"]["_bring_to_front"], true);
    assert_eq!(logged[3]["params"]["op"], "navigate");
    assert_eq!(logged[3]["params"]["_bring_to_front"], true);
    assert_eq!(logged[4]["params"]["op"], "navigate");
    assert!(logged[4]["params"].get("_bring_to_front").is_none());
}

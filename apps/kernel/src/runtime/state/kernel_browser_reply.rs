// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 552: what an agent's kernel_browser action returns about the tabs. The host answers every
//! action with the whole tab list and each tab's favicon (about 9k tokens with 14 tabs open); an
//! agent needs the acted tab and, only when tabs opened or closed, that change. The full list is
//! the answer to an explicit `state`, `start`, `restart` or `stop` (the browser's whole new state), still without the icon bytes.
use serde_json::Value;
use std::collections::BTreeSet;

/// Tab ids an agent was last told about, kept per agent by the caller.
/// `None` means this agent has not yet received a baseline tab inventory.
pub(super) type SeenTabs = Option<BTreeSet<String>>;

/// Rewrites the host's reply for the agent. `op` is the command's op, `acting_tab` its `tab_id`.
/// A read of the state (or a start, restart or stop) lists every tab; any other action answers with the acted tab,
/// `tab_count` only when establishing a baseline or when the tab count changed, and `tabs_changed` only when tabs
/// opened or closed since the agent last heard. Icons never reach the agent.
pub(super) fn slim_agent_reply(
    op: &str,
    acting_tab: Option<&str>,
    mut payload: Value,
    seen: &mut SeenTabs,
) -> Value {
    let acting = acting_tab
        .map(str::to_owned)
        .or_else(|| payload["tab_id"].as_str().map(str::to_owned));
    super::kernel_browser_password_save::strip_owner_only_dialogs(&mut payload);
    let Some(object) = payload.as_object_mut() else {
        return payload;
    };
    object.remove("history_url");
    let Some(Value::Array(mut tabs)) = object.remove("tabs") else {
        return payload;
    };
    for tab in tabs.iter_mut().filter_map(Value::as_object_mut) {
        tab.remove("favicon_png_base64");
        tab.remove("favicon_hash");
        tab.remove("back_url");
        tab.remove("forward_url");
    }
    let id = |tab: &Value| tab["tab_id"].as_str().map(str::to_owned);
    let ids: BTreeSet<String> = tabs.iter().filter_map(id).collect();
    if matches!(op, "state" | "start" | "restart" | "stop") {
        object.insert("tabs".into(), Value::Array(tabs));
        *seen = Some(ids);
        return payload;
    }
    if let Some(tab) = tabs.iter().find(|tab| id(tab) == acting) {
        object.insert("tab".into(), tab.clone());
    }
    match seen {
        None => {
            object.insert("tab_count".into(), tabs.len().into());
        }
        Some(previous) => {
            let opened: Vec<Value> = tabs
                .iter()
                .filter(|tab| id(tab).is_some_and(|id| !previous.contains(&id)))
                .cloned()
                .collect();
            let closed: Vec<&String> = previous.difference(&ids).collect();
            if !opened.is_empty() || !closed.is_empty() {
                object.insert(
                    "tabs_changed".into(),
                    serde_json::json!({"opened": opened, "closed": closed}),
                );
            }
            if ids.len() != previous.len() {
                object.insert("tab_count".into(), tabs.len().into());
            }
        }
    }
    *seen = Some(ids);
    payload
}

/// Runs `reply` against the tabs this agent was last told about.
pub(super) fn slim_for_agent(
    agent_id: &str,
    op: &str,
    acting_tab: Option<&str>,
    payload: Value,
) -> Value {
    static SEEN: std::sync::OnceLock<
        std::sync::Mutex<std::collections::BTreeMap<String, SeenTabs>>,
    > = std::sync::OnceLock::new();
    let mut by_agent = SEEN
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // One small set per agent; a kernel with a very long agent list starts over rather than grow.
    if by_agent.len() > 1024 {
        by_agent.clear();
    }
    let seen = by_agent.entry(agent_id.to_owned()).or_default();
    slim_agent_reply(op, acting_tab, payload, seen)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tab(index: usize) -> Value {
        json!({"tab_id":format!("host-tab-{index}"),"document_id":format!("doc-{index}"),
            "title":format!("Tab {index}"),"url":format!("https://site{index}.example.com/inbox"),
            "favicon_png_base64":"iVBORw0KGgo".repeat(400),"favicon_hash":"0011223344556677"})
    }

    fn reply(count: usize) -> Value {
        json!({"generation":4,"state":"running","tabs":(0..count).map(tab).collect::<Vec<_>>(),
            "viewport":{"css_width":1280,"css_height":800},"document_id":"doc-3"})
    }

    /// ~4 characters per token: the cell's "under about 1k tokens" is 4 KB of reply text.
    const ONE_K_TOKENS: usize = 4_000;

    #[test]
    fn twenty_clicks_in_one_tab_with_fourteen_open_each_reply_under_one_k_tokens() {
        let mut seen = SeenTabs::default();
        // The first reply of an agent sets its baseline.
        let first = slim_agent_reply("input", Some("host-tab-3"), reply(14), &mut seen);
        assert!(
            first.to_string().len() < ONE_K_TOKENS,
            "{}",
            first.to_string().len()
        );
        assert_eq!(first["tab_count"], 14);
        for _ in 0..20 {
            let slim = slim_agent_reply("input", Some("host-tab-3"), reply(14), &mut seen);
            let text = slim.to_string();
            assert!(text.len() < ONE_K_TOKENS, "{} bytes", text.len());
            assert!(!text.contains("favicon"), "icons never reach the agent");
            assert!(
                slim.get("tabs_changed").is_none(),
                "nothing opened or closed"
            );
            assert!(
                slim.get("tab_count").is_none(),
                "unchanged tab count is not repeated"
            );
            assert_eq!(slim["tab"]["tab_id"], "host-tab-3");
            assert_eq!(slim["generation"], 4);
        }
    }

    #[test]
    fn a_popup_shows_as_one_added_tab_and_a_close_as_one_removed() {
        let mut seen = SeenTabs::default();
        slim_agent_reply("input", Some("host-tab-3"), reply(14), &mut seen);
        let opened = slim_agent_reply("input", Some("host-tab-3"), reply(15), &mut seen);
        let added = opened["tabs_changed"]["opened"].as_array().unwrap();
        assert_eq!(added.len(), 1);
        assert_eq!(added[0]["tab_id"], "host-tab-14");
        assert!(added[0].get("favicon_png_base64").is_none());
        assert_eq!(opened["tabs_changed"]["closed"], json!([]));
        assert_eq!(opened["tab_count"], 15);
        // The next action reports it once, not again.
        let quiet = slim_agent_reply("input", Some("host-tab-3"), reply(15), &mut seen);
        assert!(quiet.get("tabs_changed").is_none());
        assert!(quiet.get("tab_count").is_none());
        let closed = slim_agent_reply("close", Some("host-tab-14"), reply(14), &mut seen);
        assert_eq!(closed["tabs_changed"]["closed"], json!(["host-tab-14"]));
        assert_eq!(closed["tab_count"], 14);
    }

    #[test]
    fn an_explicit_state_read_lists_every_tab_without_icon_bytes() {
        let mut seen = SeenTabs::default();
        let state = slim_agent_reply("state", None, reply(14), &mut seen);
        assert_eq!(state["tabs"].as_array().unwrap().len(), 14);
        assert!(!state.to_string().contains("favicon"));
        // A read also sets the baseline: a later click reports only changes after it.
        let click = slim_agent_reply("input", Some("host-tab-0"), reply(14), &mut seen);
        assert!(click.get("tabs_changed").is_none());
        assert!(click.get("tab_count").is_none());
    }

    #[test]
    fn a_reply_without_tabs_or_the_acting_tab_is_left_alone() {
        let mut seen = SeenTabs::default();
        let image = json!({"generation":2,"image_base64":"AAAA","tab_id":"t"});
        assert_eq!(
            slim_agent_reply("screenshot", Some("t"), image.clone(), &mut seen),
            image
        );
        let gone = slim_agent_reply("input", Some("missing"), reply(3), &mut seen);
        assert_eq!(gone["tab_count"], 3);
        assert!(gone.get("tab").is_none());
    }
    #[test]
    fn a_start_a_restart_and_a_stop_answer_with_the_whole_tab_list_like_a_state_read() {
        for op in ["state", "start", "restart", "stop"] {
            let mut seen = SeenTabs::default();
            let out = slim_agent_reply(op, None, reply(3), &mut seen);
            assert_eq!(
                out["tabs"].as_array().map(Vec::len),
                Some(3),
                "{op} lists every tab"
            );
            assert!(
                out.get("tab_count").is_none(),
                "{op} is not a compact action reply"
            );
        }
        let mut seen = SeenTabs::default();
        let stopped = slim_agent_reply(
            "stop",
            None,
            json!({"state":"stopped","tabs":[]}),
            &mut seen,
        );
        assert_eq!(
            stopped["tabs"],
            json!([]),
            "a stop keeps its empty tab list"
        );
        for op in ["input", "open", "navigate", "close", "wait"] {
            let mut seen = SeenTabs::default();
            let out = slim_agent_reply(op, Some("host-tab-1"), reply(3), &mut seen);
            assert!(
                out.get("tabs").is_none(),
                "{op} stays a compact action reply"
            );
        }
    }

    #[test]
    fn agent_replies_omit_viewer_history_urls_in_both_directions() {
        let mut seen = SeenTabs::default();
        let payload = json!({
            "generation": 4,
            "state": "running",
            "history_url": "https://site.example.com/login?token=vault-secret-top",
            "tabs": [{
                "tab_id": "host-tab-0",
                "document_id": "doc-2",
                "title": "Next",
                "url": "https://site.example.com/done",
                "back_url": "https://site.example.com/login?token=vault-secret-back",
                "forward_url": "https://site.example.com/next?token=vault-secret-fwd",
                "can_go_back": true,
                "can_go_forward": true
            }]
        });
        let state_out = slim_agent_reply("state", None, payload.clone(), &mut seen);
        let state_text = state_out.to_string();
        assert!(
            !state_text.contains("history_url"),
            "state omits top-level history_url"
        );
        assert!(!state_text.contains("vault-secret-top"));
        assert!(!state_text.contains("back_url"), "state omits back_url");
        assert!(
            !state_text.contains("forward_url"),
            "state omits forward_url"
        );
        assert!(!state_text.contains("vault-secret-back"));
        assert!(!state_text.contains("vault-secret-fwd"));

        let action_out = slim_agent_reply("input", Some("host-tab-0"), payload, &mut seen);
        let action_text = action_out.to_string();
        assert!(
            !action_text.contains("history_url"),
            "input reply omits top-level history_url"
        );
        assert!(!action_text.contains("vault-secret-top"));
        assert!(
            !action_text.contains("back_url"),
            "acting tab omits back_url"
        );
        assert!(
            !action_text.contains("forward_url"),
            "acting tab omits forward_url"
        );
        assert!(!action_text.contains("vault-secret-back"));
        assert!(!action_text.contains("vault-secret-fwd"));
    }

    #[test]
    fn row_552_unchanged_navigation_omits_tab_count_and_changes_report_it() {
        let mut seen = SeenTabs::default();
        let initial = slim_agent_reply("open", Some("host-tab-0"), reply(1), &mut seen);
        assert_eq!(initial["tab"]["tab_id"], "host-tab-0");
        assert_eq!(initial["tab_count"], 1, "first baseline reports tab_count");

        let nav_same = slim_agent_reply("navigate", Some("host-tab-0"), reply(1), &mut seen);
        assert_eq!(nav_same["tab"]["tab_id"], "host-tab-0");
        assert!(
            nav_same.get("tab_count").is_none(),
            "unchanged navigation must omit tab_count: {nav_same}"
        );
        assert!(nav_same.get("tabs_changed").is_none());

        let opened = slim_agent_reply("open", Some("host-tab-1"), reply(2), &mut seen);
        assert_eq!(opened["tab"]["tab_id"], "host-tab-1");
        assert_eq!(opened["tab_count"], 2, "count increase reports tab_count");
        assert_eq!(
            opened["tabs_changed"]["opened"].as_array().unwrap().len(),
            1
        );

        let nav_second = slim_agent_reply("navigate", Some("host-tab-1"), reply(2), &mut seen);
        assert!(
            nav_second.get("tab_count").is_none(),
            "subsequent unchanged navigation omits tab_count: {nav_second}"
        );

        let closed = slim_agent_reply("close", Some("host-tab-1"), reply(1), &mut seen);
        assert_eq!(closed["tab_count"], 1, "count decrease reports tab_count");
        assert_eq!(closed["tabs_changed"]["closed"], json!(["host-tab-1"]));

        let closed_last = slim_agent_reply("close", Some("host-tab-0"), reply(0), &mut seen);
        assert_eq!(closed_last["tab_count"], 0, "closing last tab reports 0");
        assert_eq!(closed_last["tabs_changed"]["closed"], json!(["host-tab-0"]));

        let reopened = slim_agent_reply("open", Some("host-tab-0"), reply(1), &mut seen);
        assert_eq!(reopened["tab_count"], 1, "reopening from 0 reports 1");
        assert_eq!(
            reopened["tabs_changed"]["opened"].as_array().unwrap().len(),
            1
        );

        let swapped_payload = json!({
            "generation": 4,
            "state": "running",
            "tabs": [tab(2)]
        });
        let swapped = slim_agent_reply("open", Some("host-tab-2"), swapped_payload, &mut seen);
        assert_eq!(swapped["tabs_changed"]["closed"], json!(["host-tab-0"]));
        assert_eq!(swapped["tabs_changed"]["opened"][0]["tab_id"], "host-tab-2");
        assert!(
            swapped.get("tab_count").is_none(),
            "same-count swap reports tabs_changed without repeating tab_count"
        );
    }

    #[test]
    fn agent_replies_strip_owner_only_save_password_dialogs() {
        let mut seen = SeenTabs::default();
        let mut payload = reply(1);
        payload["dialogs"] = json!([
            {"dialog_id": "d-save", "kind": "save_password", "message": "Save password for site0.example.com to Vault?", "origin": "https://site0.example.com"},
            {"dialog_id": "d-alert", "kind": "alert", "message": "Done", "origin": "https://site0.example.com"}
        ]);
        let out = slim_agent_reply("state", None, payload, &mut seen);
        let dialogs = out["dialogs"].as_array().unwrap();
        assert_eq!(dialogs.len(), 1);
        assert_eq!(dialogs[0]["dialog_id"], "d-alert");
    }
}

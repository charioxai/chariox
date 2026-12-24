//! What is known about an action before an agent runs it, in general words: does it change
//! something, reach other people, spend, delete for good, touch security, or return private
//! messages. A device decides from these facts, never from an App's name.
use chariox_app_package::v2::{group_of, ActionDoes, ActionLabel, AgentActionGroup, VIEW_TOOLS};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ActionFacts {
    pub(crate) changes: bool,
    /// Returns mail, messages or what else the App signed as private. Todos and calendar are not.
    pub(crate) private: bool,
    pub(crate) reaches_people: bool,
    pub(crate) spends: bool,
    pub(crate) permanent: bool,
    pub(crate) security: bool,
    /// `false`: nothing the machine can trust says what it does.
    pub(crate) declared: bool,
    /// The App signed a way to reach something outside this machine.
    pub(crate) leaves_the_machine: bool,
}

/// Row 1409: whether an action the owner asked for on the locked phone waits for the unlock.
pub(crate) fn waits_while_locked(facts: &ActionFacts) -> bool {
    // Without a way out an App can neither send nor pay, whatever it leaves unsaid.
    (!facts.declared && facts.leaves_the_machine)
        || facts.private
        || facts.reaches_people
        || facts.spends
        || facts.permanent
        || facts.security
}

/// The one place that reads what an App signed about its action `action` (its local name).
/// `groups` are all of the App's; `leaves_the_machine` is its signed way out.
pub(crate) fn app_action_facts(
    groups: &[AgentActionGroup],
    leaves_the_machine: bool,
    action: &str,
) -> ActionFacts {
    let app_has = |label| groups.iter().any(|group| group.labels.contains(&label));
    // An App that writes to people and shows private things holds what they wrote: all of it waits.
    let holds_messages = app_has(ActionLabel::Private) && app_has(ActionLabel::ReachesPeople);
    if VIEW_TOOLS.contains(&action) {
        // A view shows everything the App can read.
        return ActionFacts {
            private: app_has(ActionLabel::Private),
            declared: !groups.iter().any(AgentActionGroup::is_undeclared),
            leaves_the_machine,
            ..ActionFacts::default()
        };
    }
    let Some(group) = group_of(groups, action).filter(|group| !group.is_undeclared()) else {
        return ActionFacts {
            changes: true,
            private: holds_messages,
            leaves_the_machine,
            ..ActionFacts::default()
        };
    };
    let has = |label| group.labels.contains(&label);
    ActionFacts {
        changes: group.does == ActionDoes::Change,
        private: has(ActionLabel::Private) || holds_messages,
        reaches_people: has(ActionLabel::ReachesPeople),
        spends: has(ActionLabel::Spends),
        permanent: has(ActionLabel::Permanent),
        security: has(ActionLabel::Security),
        declared: true,
        leaves_the_machine,
    }
}

/// Chariox's own tools by their name without prefix, `.` as `_`. A family ends in `*`; the most
/// exact entry decides, so `call_status` comes before `call_*`.
const ORDINARY: &[&str] = &[
    "agent_app_action",
    "agents_*",
    "app_view_catalog",
    "app_view_changes",
    "app_view_state",
    "app_views",
    "appearance_*",
    "apply_patch",
    "patch_artifact",
    "call_status",
    "commands_*",
    "device_camera",
    "edit_artifact",
    "environment_check",
    "environment_propose",
    "environment_read",
    "environment_save",
    "environment_setup",
    "environment_update",
    "events_*",
    "file_copy",
    "files_*",
    "get_session_agent",
    "guides_*",
    "handoff_request",
    "history_*",
    "http_request",
    "images_load",
    "jobs_*",
    "kernel_browser",
    "kernel_browser_share",
    "kernel_computer",
    "list_credential_handles",
    "list_extensions",
    "list_session_agents",
    "list_skills",
    "load_*",
    "machines_limits",
    "machines_options",
    "machines_status",
    "manage_skills",
    "mandate_list_resources",
    "mandate_record_resource",
    "meta_*",
    "move_artifact",
    "notification_sources",
    "notification_unsubscribe",
    "notify_person",
    "owner_view",
    "peek_agent",
    "permission_prompt",
    "promote_agent_message",
    "query_recall",
    "read_*",
    "request_popup",
    "room_*",
    "search_recall",
    "send_agent_message",
    "slice_*",
    "store_get",
    "store_list",
    "terminal_*",
    "tools_find",
    "trace_*",
    "ui_catalog",
    "ui_changes",
    "ui_clients",
    "ui_highlight",
    "ui_point",
    "ui_state",
    "vault_uses",
    "visual_*",
    "watcher_dry_run",
    "watcher_status",
    "whats_new",
    "workflow_code_canvas_contract",
    "workflow_code_export",
    "workflow_code_list",
    "workflow_code_package_export",
    "workflow_code_read",
    "workflow_code_run",
    "workflow_code_source_export*",
    "workflow_code_validate",
    "workflow_registry_get",
    "workflow_registry_list",
    "workflow_registry_run",
    "write_artifact",
    // Judged by the request they carry, or by what the App signed.
    "app_view_batch",
    "app_view_invoke",
    "device_wifi",
    "kernel_request",
];
const REACHES_PEOPLE: &[&str] = &["call_*", "messages_*"];
const SECURITY: &[&str] = &[
    "agent_auth_register",
    "environment_use_vault_entry",
    "http_request_with_credential",
    "kernel_browser_paste_secret",
    "kernels_*",
    "manage_credential_vault",
    "oauth_*",
    "paste_secret_*",
    "privileged_run",
    "register_*",
    "request_credential_secret",
    "request_extension",
    "send_secret_to_terminal",
    "store_install",
    "vault_*",
];
const SPENDS: &[&str] = &[
    "machines_acquire",
    "machines_release",
    "machines_set_limits",
];
const PERMANENT: &[&str] = &[
    "delete_artifact",
    "mandate_revoke_resource",
    "mandate_set_resource_revoke",
];

/// The tool's name without prefix, `.` as `_`; the Meta names of the workflow tools do the same
/// work as the plain ones.
pub(crate) fn plain_tool_name(tool: &str) -> String {
    let name = tool.strip_prefix("mcp__chariox__").unwrap_or(tool);
    let name = name.replace('.', "_");
    let name = name.strip_prefix("chariox_").unwrap_or(&name);
    match name.strip_prefix("meta_") {
        Some(rest) if rest.starts_with("workflow_") => rest.to_owned(),
        _ => name.to_owned(),
    }
}

/// How exactly `list` names the tool, by the length of its best entry.
pub(crate) fn names_tool(list: &[&str], name: &str) -> Option<usize> {
    list.iter()
        .filter(|entry| match entry.strip_suffix('*') {
            Some(family) => name.starts_with(family),
            None => **entry == name,
        })
        .map(|entry| entry.len())
        .max()
}

/// Facts about one of Chariox's own tools; `None` for a tool nobody described here.
pub(crate) fn own_tool_facts(tool: &str) -> Option<ActionFacts> {
    let name = plain_tool_name(tool);
    let declared = ActionFacts {
        declared: true,
        ..ActionFacts::default()
    };
    let people = ActionFacts {
        changes: true,
        private: true,
        reaches_people: true,
        ..declared
    };
    let security = ActionFacts {
        changes: true,
        security: true,
        ..declared
    };
    let spends = ActionFacts {
        changes: true,
        spends: true,
        ..declared
    };
    let permanent = ActionFacts {
        changes: true,
        permanent: true,
        ..declared
    };
    [
        (ORDINARY, declared),
        (REACHES_PEOPLE, people),
        (SECURITY, security),
        (SPENDS, spends),
        (PERMANENT, permanent),
    ]
    .into_iter()
    .filter_map(|(list, facts)| names_tool(list, &name).map(|exact| (exact, facts)))
    .max_by_key(|(exact, _)| *exact)
    .map(|(_, facts)| facts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn signed(groups: serde_json::Value) -> Vec<AgentActionGroup> {
        serde_json::from_value(groups).unwrap()
    }

    /// Each App as it signs its actions today; the rule never sees its name.
    #[test]
    fn row_1409_apps_work_on_the_locked_phone_except_what_reaches_other_people() {
        let group = |id: &str, does: &str, labels: &[&str]| json!({"id": id, "name": id, "does": does, "labels": labels, "actions": [id]});
        let calendar = signed(json!([
            group("read", "read", &[]),
            group("change", "change", &[]),
            group("invite", "change", &["reaches_people"])
        ]));
        let mail = signed(json!([
            group("read", "read", &["private"]),
            group("sort", "change", &[]),
            group("send", "change", &["reaches_people"]),
            group("accounts", "change", &["security"])
        ]));
        let camera = signed(json!([
            group("gallery", "read", &["private"]),
            group("capture", "change", &[]),
            group("delete", "change", &["private"]),
            group("bring_back", "change", &[])
        ]));
        let github = signed(json!([
            group("read", "read", &[]),
            group("comment", "change", &["reaches_people"])
        ]));
        let shop = signed(json!([group("order", "change", &["spends"])]));
        // A package of the first format cannot say what its functions do.
        let silent = signed(json!([
            {"id": "everything", "name": "Everything this App does", "does": "change", "actions": ["do"]}
        ]));
        for (what, groups, action, out, waits) in [
            ("calendar: read", &calendar, "read", true, false),
            ("calendar: its view", &calendar, "view_state", true, false),
            ("calendar: add an entry", &calendar, "change", true, false),
            ("calendar: invite", &calendar, "invite", true, true),
            ("mail: read", &mail, "read", true, true),
            ("mail: its view", &mail, "view_state", true, true),
            ("mail: its changes", &mail, "view_changes", true, true),
            ("mail: sort", &mail, "sort", true, true),
            ("mail: send", &mail, "send", true, true),
            (
                "mail: a preview of a mail",
                &mail,
                "send_preview",
                true,
                true,
            ),
            ("camera: take a photo", &camera, "capture", false, false),
            ("camera: see photos", &camera, "gallery", false, true),
            ("camera: delete", &camera, "delete", false, true),
            ("camera: bring back", &camera, "bring_back", false, false),
            ("github: read", &github, "read", true, false),
            ("github: comment", &github, "comment", true, true),
            ("shop: order", &shop, "order", true, true),
            (
                "todo: says nothing, stays here",
                &silent,
                "do",
                false,
                false,
            ),
            ("todo: its view", &silent, "view_state", false, false),
            (
                "slack: says nothing, has a connection",
                &silent,
                "do",
                true,
                true,
            ),
            ("slack: its view", &silent, "view_state", true, true),
        ] {
            let facts = app_action_facts(groups, out, action);
            assert_eq!(waits_while_locked(&facts), waits, "{what}: {facts:?}");
        }
    }

    /// Who holds a locked phone can talk to it, so a delete waits for the unlock there; on the
    /// unlocked phone it asks nothing, because the photo comes back for a day.
    #[test]
    fn a_photo_delete_waits_only_on_the_locked_phone_and_bringing_back_never() {
        let mut manifest: serde_json::Value =
            serde_json::from_str(include_str!("../../../camera/app.json")).unwrap();
        let camera = signed(manifest["agentActions"].take());
        for (action, waits_when_locked) in
            [("camera_delete_media", true), ("camera_undo_delete", false)]
        {
            let facts = app_action_facts(&camera, false, action);
            assert_eq!(waits_while_locked(&facts), waits_when_locked, "{action}");
            assert!(
                !group_of(&camera, action).unwrap().asks_at_first(),
                "{action}"
            );
        }
    }

    #[test]
    fn row_1409_own_tools_that_send_pay_delete_or_open_the_vault_wait() {
        let waits = |tool| own_tool_facts(tool).is_none_or(|facts| waits_while_locked(&facts));
        for tool in [
            "chariox.call.place",
            "mcp__chariox__chariox_messages_send",
            "chariox_messages_read_thread",
            "chariox.vault.use_env",
            "chariox.machines.acquire",
            "chariox.delete_artifact",
            "chariox.something_new",
        ] {
            assert!(waits(tool), "{tool}");
        }
        for tool in [
            "chariox.call.status",
            "chariox.events.timer",
            "chariox.kernel_browser",
            "chariox.terminal_send",
            "chariox.jobs.run",
            "chariox.files.trash",
            "chariox.history.read",
            "chariox.meta.workflow_code.list",
        ] {
            assert!(!waits(tool), "{tool}");
        }
    }
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! What is known about an action before an agent runs it, in general words: does it change
//! something, reach other people, spend, delete for good, touch security, or return private
//! messages.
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

/// Row 1409 / row 2369: whether an action's signed facts alone require waiting for unlock.
pub(crate) fn waits_while_locked(facts: &ActionFacts) -> bool {
    // Without a way out an App can neither send nor pay, whatever it leaves unsaid.
    (!facts.declared && facts.leaves_the_machine)
        || facts.private
        || facts.reaches_people
        || facts.spends
        || facts.permanent
        || facts.security
}

/// Built-in Music actions that stay light while the phone is locked (excludes folder selection).
pub(crate) const LIGHT_MUSIC_ACTIONS: &[&str] = &[
    "music_now",
    "music_songs",
    "music_stations",
    "music_find_station",
    "music_play",
    "music_pause",
    "music_next",
    "music_previous",
    "music_volume",
    "music_star",
    "view_state",
    "view_changes",
];

/// Apps whose non-sensitive actions stay light while the phone is locked: Todo, weather, time,
/// clock and timer. Every other App (including Mail, Calendar, Camera and any new App) waits.
pub(crate) const LIGHT_APP_IDS: &[&str] = &[
    "com.chariox.todo",
    "com.chariox.weather",
    "com.chariox.clock",
    "com.chariox.time",
    "com.chariox.timer",
];

/// Verified publisher id for first-party Chariox Apps. A third-party App claiming a
/// `com.chariox.*` package id never passes the light allowlist.
pub(crate) const FIRST_PARTY_PUBLISHER_ID: &str = "com.chariox";

/// Row 2369: default-hold rule for App actions in a spoken locked turn. Only actions explicitly
/// named as light on verified first-party Chariox Apps (music playback/selection, Todo,
/// time/weather/timer) run while locked, and only when their signed facts do not mark them
/// private, outward-reaching, spending, permanent or security-related. Everything else waits
/// until unlock.
pub(crate) fn app_action_waits_while_locked(
    publisher_id: &str,
    app_id: &str,
    groups: &[AgentActionGroup],
    leaves_the_machine: bool,
    action: &str,
) -> bool {
    if waits_while_locked(&app_action_facts(groups, leaves_the_machine, action)) {
        return true;
    }
    if publisher_id != FIRST_PARTY_PUBLISHER_ID {
        return true;
    }
    match app_id {
        "com.chariox.music" => !LIGHT_MUSIC_ACTIONS.contains(&action),
        id if LIGHT_APP_IDS.contains(&id) => false,
        _ => true,
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn signed(groups: serde_json::Value) -> Vec<AgentActionGroup> {
        serde_json::from_value(groups).unwrap()
    }

    /// Signed facts still catch sensitive labels on any App before the light allowlist is checked.
    #[test]
    fn row_2369_only_named_light_app_actions_run_while_locked() {
        let group = |id: &str, does: &str, labels: &[&str]| json!({"id": id, "name": id, "does": does, "labels": labels, "actions": [id]});
        let todo = signed(json!([
            group("todo_list", "read", &[]),
            group("todo_add", "change", &[]),
            group("todo_purge", "change", &["permanent"]),
            group("todo_share", "change", &["reaches_people"])
        ]));
        let weather = signed(json!([
            group("weather_now", "read", &[]),
            group("weather_alert_settings", "change", &["security"])
        ]));
        let silent = signed(json!([
            {"id": "everything", "name": "Everything this App does", "does": "change", "actions": ["do"]}
        ]));
        for (what, publisher_id, app_id, groups, action, out, waits) in [
            (
                "todo: list",
                FIRST_PARTY_PUBLISHER_ID,
                "com.chariox.todo",
                &todo,
                "todo_list",
                false,
                false,
            ),
            (
                "todo: add",
                FIRST_PARTY_PUBLISHER_ID,
                "com.chariox.todo",
                &todo,
                "todo_add",
                false,
                false,
            ),
            (
                "todo: view",
                FIRST_PARTY_PUBLISHER_ID,
                "com.chariox.todo",
                &todo,
                "view_state",
                false,
                false,
            ),
            (
                "todo: permanent waits",
                FIRST_PARTY_PUBLISHER_ID,
                "com.chariox.todo",
                &todo,
                "todo_purge",
                false,
                true,
            ),
            (
                "todo: reaches people waits",
                FIRST_PARTY_PUBLISHER_ID,
                "com.chariox.todo",
                &todo,
                "todo_share",
                false,
                true,
            ),
            (
                "weather: read",
                FIRST_PARTY_PUBLISHER_ID,
                "com.chariox.weather",
                &weather,
                "weather_now",
                true,
                false,
            ),
            (
                "weather: security waits",
                FIRST_PARTY_PUBLISHER_ID,
                "com.chariox.weather",
                &weather,
                "weather_alert_settings",
                true,
                true,
            ),
            (
                "todo: undeclared offline",
                FIRST_PARTY_PUBLISHER_ID,
                "com.chariox.todo",
                &silent,
                "do",
                false,
                false,
            ),
            (
                "todo: undeclared network waits",
                FIRST_PARTY_PUBLISHER_ID,
                "com.chariox.todo",
                &silent,
                "do",
                true,
                true,
            ),
            (
                "spoofed third-party todo waits",
                "com.evil.spoof",
                "com.chariox.todo",
                &todo,
                "todo_add",
                false,
                true,
            ),
            (
                "spoofed third-party music waits",
                "com.evil.spoof",
                "com.chariox.music",
                &todo,
                "music_play",
                false,
                true,
            ),
            (
                "unknown app waits even offline",
                FIRST_PARTY_PUBLISHER_ID,
                "com.example.notes",
                &silent,
                "do",
                false,
                true,
            ),
            (
                "unknown app view waits",
                FIRST_PARTY_PUBLISHER_ID,
                "com.example.notes",
                &silent,
                "view_state",
                false,
                true,
            ),
            (
                "github app waits",
                "com.example",
                "com.example.github",
                &todo,
                "todo_list",
                true,
                true,
            ),
        ] {
            assert_eq!(
                app_action_waits_while_locked(publisher_id, app_id, groups, out, action),
                waits,
                "{what}"
            );
        }
    }

    /// Every built-in App manifest's functions: only light Music playback/selection runs while
    /// locked; Mail, Calendar, Camera and Music folder selection all wait.
    #[test]
    fn row_2369_builtin_app_manifests_hold_everything_except_light_music() {
        for (raw, expected_light) in [
            (include_str!("../../../music/app.json"), LIGHT_MUSIC_ACTIONS),
            (include_str!("../../../mail/app.json"), &[][..]),
            (include_str!("../../../calendar/app.json"), &[][..]),
            (include_str!("../../../camera/app.json"), &[][..]),
        ] {
            let mut manifest: serde_json::Value = serde_json::from_str(raw).unwrap();
            let publisher_id = manifest["publisher"]["id"].as_str().unwrap().to_string();
            let app_id = manifest["appId"].as_str().unwrap().to_string();
            let groups = signed(manifest["agentActions"].take());
            let leaves = manifest["capabilities"].get("network").is_some()
                || manifest["capabilities"].get("tcp").is_some();
            let mut actions: Vec<String> = groups
                .iter()
                .flat_map(|g| g.actions.iter().cloned())
                .collect();
            if let Some(idempotent) = manifest["idempotentTools"].as_array() {
                for item in idempotent {
                    if let Some(name) = item.as_str() {
                        actions.push(name.to_string());
                    }
                }
            }
            actions.push("view_state".to_string());
            actions.push("view_changes".to_string());
            actions.sort();
            actions.dedup();
            assert!(!actions.is_empty(), "{app_id}");
            for action in actions {
                let waits =
                    app_action_waits_while_locked(&publisher_id, &app_id, &groups, leaves, &action);
                let should_be_light = expected_light.contains(&action.as_str());
                assert_eq!(
                    !waits, should_be_light,
                    "{app_id}:{action} light={} expected={should_be_light}",
                    !waits
                );
                assert!(
                    app_action_waits_while_locked(
                        "com.thirdparty",
                        &app_id,
                        &groups,
                        leaves,
                        &action
                    ),
                    "third-party publisher spoofing {app_id}:{action} must wait"
                );
            }
        }
    }

    /// Camera delete still carries the `private` label while undo stays non-asking when unlocked.
    #[test]
    fn a_photo_delete_waits_only_on_the_locked_phone_and_bringing_back_never() {
        let mut manifest: serde_json::Value =
            serde_json::from_str(include_str!("../../../camera/app.json")).unwrap();
        let camera = signed(manifest["agentActions"].take());
        for (action, waits_by_facts) in
            [("camera_delete_media", true), ("camera_undo_delete", false)]
        {
            let facts = app_action_facts(&camera, false, action);
            assert_eq!(waits_while_locked(&facts), waits_by_facts, "{action}");
            assert!(
                !group_of(&camera, action).unwrap().asks_at_first(),
                "{action}"
            );
            assert!(
                app_action_waits_while_locked(
                    FIRST_PARTY_PUBLISHER_ID,
                    "com.chariox.camera",
                    &camera,
                    false,
                    action
                ),
                "all Camera App actions wait while locked: {action}"
            );
        }
    }
}

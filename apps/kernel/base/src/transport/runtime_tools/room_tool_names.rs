// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Transitional room names reuse the existing typed handlers and schemas.
use super::*;

pub fn room_name(meta: &str) -> Option<String> {
    let name = match meta {
        NOTIFICATION_SOURCES
        | NOTIFICATION_SUBSCRIBE
        | NOTIFICATION_UNSUBSCRIBE
        | NOTIFY_PERSON => meta.into(),
        WATCHER_CREATE | WATCHER_DRY_RUN | WATCHER_ACTIVATE | WATCHER_STATUS | WATCHER_REMOVE => {
            meta.into()
        }
        MESSAGES_LIST_THREADS
        | MESSAGES_READ_THREAD
        | MESSAGES_SEND
        | MESSAGES_GET_RULES
        | MESSAGES_SET_RULES
        | MESSAGES_PROPOSE_REPLY
        | MESSAGES_DELETE_MESSAGE => meta.into(),
        META_HISTORY_SEARCH_TOOL => "chariox.history.search".into(),
        META_SESSION_OVERVIEW_TOOL => "chariox.room.overview".into(),
        META_RUN_COMMAND_TOOL => "chariox.room.run_command".into(),
        META_SEARCH_COMMANDS_TOOL => "chariox.commands.search".into(),
        META_LIST_COMMANDS_TOOL => "chariox.commands.list".into(),
        META_COMMAND_DOCS_TOOL => "chariox.commands.docs".into(),
        META_SEARCH_GUIDES_TOOL => "chariox.guides.search".into(),
        META_LIST_GUIDES_TOOL => "chariox.guides.list".into(),
        META_READ_GUIDE_TOOL => "chariox.guides.read".into(),
        META_TURN_OVERVIEW_TOOL => "chariox.history.turn".into(),
        META_TURN_BLOB_TOOL => "chariox.history.read".into(),
        META_SUBSCRIBE_TRACE_TOOL => "chariox.trace.subscribe".into(),
        META_POLL_TRACE_TOOL => "chariox.trace.poll".into(),
        META_WAIT_TRACE_TOOL => "chariox.trace.wait".into(),
        META_UNSUBSCRIBE_TRACE_TOOL => "chariox.trace.unsubscribe".into(),
        _ if meta.starts_with("chariox.meta.workflow_code.")
            || meta.starts_with("chariox.meta.workflow_registry.") =>
        {
            meta.replacen("chariox.meta.", "chariox.", 1)
        }
        _ => return None,
    };
    Some(name)
}

pub fn canonical_room_tool_name(tool: &str) -> Option<&'static str> {
    // Names are provider-neutral; official harnesses may normalize dots to underscores.
    let tool = tool.strip_prefix("mcp__chariox__").unwrap_or(tool);
    static NAMES: std::sync::OnceLock<Vec<(&'static str, String, String)>> =
        std::sync::OnceLock::new();
    NAMES
        .get_or_init(|| {
            meta_runtime_tool_specs()
                .into_iter()
                .chain(messages_tool_specs())
                .filter_map(|spec| {
                    let name = room_name(&spec.name)?;
                    let canonical =
                        super::meta_tool_names::canonical_legacy_meta_tool_name(&spec.name)?;
                    Some((canonical, name.clone(), name.replace('.', "_")))
                })
                .collect()
        })
        .iter()
        .find_map(|(canonical, dotted, normalized)| {
            (tool == dotted || tool == normalized).then_some(*canonical)
        })
}

/// The authority rules of every room tool, stated once here instead of on each of them.
const ROOM_RUN_COMMAND_DESCRIPTION: &str = "Run a room command (syntax in chariox.commands.docs) in the current room, or reach other rooms of the same owner on this kernel with room agents, room cards and agent answer --room, under current authority; no sudo or capability authority is inherited. Secret cards stay owner-only and guests cannot reach other rooms. Read, message and prompt any peer. Spawn regular agents and create workflows without an agent quota or a task plan. New workflow bindings require yourself or your immutable direct children; existing public same-room workflows may execute their saved peer bindings. Mutate only workflow objects you or your direct children created; rename or delete only direct children.";

pub fn room_runtime_tool_specs() -> Vec<RuntimeToolSpec> {
    meta_runtime_tool_specs().into_iter().filter_map(|mut spec| {
        spec.name = room_name(&spec.name)?;
        if matches!(spec.name.as_str(), "chariox.commands.search" | "chariox.history.search")
            || is_notification_tool(&spec.name)
        {
            return Some(spec);
        }
        if spec.name == "chariox.history.read" {
            spec.description = "Read a sanitized public event_ref returned by chariox.history.search. For a longer event, pass next_offset as offset with the same event_ref until next_offset is null; truncated true on that last page: the rest is not kept here. Each page rechecks authorization and protection. Limited to the caller room, even under /sudo.".into();
            spec.input_schema = serde_json::json!({"type":"object","required":["event_ref"],"properties":{"event_ref":{"type":"string"},"offset":{"type":"integer","minimum":0},"session_id":{"type":"string"}},"additionalProperties":false});
            return Some(spec);
        }
        if spec.name == "chariox.history.turn" {
            spec.description = "Read a peer's public turn events; in another room only the answer of an agent you started or asked (exact agent_ref, turn_ref). No private reasoning or hidden context.".into();
            return Some(spec);
        }
        spec.description = if spec.name == "chariox.room.run_command" {
            ROOM_RUN_COMMAND_DESCRIPTION.into()
        } else {
            format!("{}: a room tool under your current authority; the rules are in chariox.room.run_command and the syntax in chariox.commands.docs.", spec.name)
        };
        Some(spec)
    }).collect()
}

#[cfg(test)]
mod history_search_tests {
    use super::*;

    #[test]
    fn the_authority_rules_are_stated_once_on_run_command() {
        let specs = room_runtime_tool_specs();
        let with_rules: Vec<&str> = specs
            .iter()
            .filter(|spec| spec.description.contains("immutable direct children"))
            .map(|spec| spec.name.as_str())
            .collect();
        assert_eq!(with_rules, ["chariox.room.run_command"]);
        let pointers: Vec<&RuntimeToolSpec> = specs
            .iter()
            .filter(|spec| {
                spec.description
                    .contains("a room tool under your current authority")
            })
            .collect();
        assert!(
            pointers.len() > 20,
            "{} pointer descriptions",
            pointers.len()
        );
        for spec in pointers {
            assert!(spec.description.len() < 260, "{}", spec.name);
        }
    }

    #[test]
    fn public_history_search_is_a_room_tool() {
        // MP-08 / MP-10 / MP-11, A09: fail first on the PR1 catalog.
        let specs = room_runtime_tool_specs();
        assert!(specs
            .iter()
            .any(|spec| spec.name == "chariox.history.search"));
    }

    #[test]
    fn notification_tools_keep_their_own_descriptions_in_the_room() {
        let room = room_runtime_tool_specs();
        for spec in notification_tool_specs() {
            let listed = room.iter().find(|room| room.name == spec.name).unwrap();
            assert_eq!(listed.description, spec.description, "{}", spec.name);
        }
    }
    #[test]
    fn public_history_protocol_493_schema_snapshot() {
        use sha2::{Digest, Sha256};
        assert_eq!(
            crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
            crate::test_support::expected_local_protocol_version()
        );
        let specs = room_runtime_tool_specs();
        let search = specs
            .iter()
            .find(|s| s.name == "chariox.history.search")
            .unwrap();
        let read = specs
            .iter()
            .find(|s| s.name == "chariox.history.read")
            .unwrap();
        let shape = serde_json::json!({"search":search.input_schema,"read":read.input_schema});
        let hash = format!("{:x}", Sha256::digest(serde_json::to_vec(&shape).unwrap()));
        assert_eq!(
            hash,
            "c84df1324c121918b37a20f778fa35c5886ee88b4b553c2af09b2917de1dfdd2"
        );
        for name in [
            "chariox.history.search",
            "chariox_history_search",
            "mcp__chariox__chariox_history_search",
        ] {
            assert_eq!(
                canonical_room_tool_name(name),
                Some(META_HISTORY_SEARCH_TOOL)
            );
        }
    }
}

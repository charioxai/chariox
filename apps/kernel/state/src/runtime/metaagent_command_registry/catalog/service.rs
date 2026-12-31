// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::super::{MetaCommandDoc, MetaCommandPolicy};

/// Rows 1139–1141: the person's Files, Notifications and Machines buttons as room commands. The
/// JSON object holds the fields an action uses; `machine` names another machine of the owner.
pub const COMMANDS: &[MetaCommandDoc] = &[
    // Row 1144 / Row 1460: the person's Archived Rooms list (paginated) and restore.
    MetaCommandDoc {
        name: "archived-rooms", aliases: &[], usage: "archived-rooms <list|restore> ['<json>']",
        examples: &["archived-rooms list", r#"archived-rooms list '{"limit":50,"offset":0}'"#, r#"archived-rooms restore '{"session_id":"18f0aa"}'"#],
        tags: &["rooms", "archived", "ended", "restore"], intents: &["list archived rooms", "restore an ended room"],
        scope: "kernel", mutates: true, policy: MetaCommandPolicy::Allow, authority: "owner's agents", routed: true,
        description: "Ended Rooms outside archived Projects: list {limit?, offset?} (paginated, default limit 50, max 200; returns rooms, total, offset, limit, has_more, next_offset); restore {session_id} (a Room of an archived Project comes back with its Project). Each takes machine?.",
    },
    MetaCommandDoc {
        name: "files", aliases: &[], usage: "files <mkdir|move|empty_trash|sync_create|sync_list|sync_status|sync_pause|sync_resume|sync_remove|path_in_use> ['<json>']",
        examples: &[r#"files mkdir '{"path":"~/work/reports"}'"#, r#"files path_in_use '{"path":"/tmp/work"}'"#, r#"files empty_trash '{"all":true}'"#, "files sync_list", r#"files sync_create '{"path":"~/docs","machines":[{"machine":"laptop","path":"~/docs"}]}'"#],
        tags: &["files", "folder", "move", "rename", "trash", "sync", "path_in_use", "lsof", "open_files"], intents: &["create a folder", "move or rename a file", "empty the trash", "sync a folder between machines", "check whether a path or folder is in use by another process"],
        scope: "kernel", mutates: true, policy: MetaCommandPolicy::Allow, authority: "owner's agents", routed: true,
        description: "mkdir {path, machine?}; move {source, destination_folder, name?, conflict: fail|replace|keep_both|skip, source_machine?, destination_machine?, wait_seconds?}; empty_trash {trash_paths} on this machine, or {all: true} for the whole Trash; sync_create {path, machines:[{machine,path}], name?, ignore_patterns?, machine?}; sync_list {machine?}; sync_status|sync_pause|sync_resume|sync_remove {sync_id, machine?}; path_in_use {path} (processes on this machine using path, names and pids only). Fields of other actions are refused.",
    },
    MetaCommandDoc {
        name: "notifications", aliases: &["inbox"], usage: "notifications <list|list_inbox|show|act|clear_group|mark_read|mark_unread|dismiss|snooze|mute|unmute|...> ['<json>']",
        examples: &["notifications list", "notifications list_inbox", r#"notifications act '{"card_ids":["c1"],"choice":"Approve"}'"#, r#"notifications mark_read '{"card_ids":["c1"]}'"#, r#"notifications snooze '{"card_ids":["c1"],"until_ms":1800000000000}'"#],
        tags: &["notifications", "inbox", "cards", "alerts", "unread", "snooze", "mute", "subscription"], intents: &["read pending notifications and inbox cards", "answer or clear a notification card", "snooze or dismiss a notification", "manage notification subscriptions"],
        scope: "kernel", mutates: true, policy: MetaCommandPolicy::Allow, authority: "owner's agents", routed: true,
        description: "list; list_inbox {origin?: room_agent|assistant|app|chariox, app_id?, section?: needs_you|apps|information, unread?, snoozed?}: every machine's cards, ranked, with group and actions; show {card_ids: [one]}; act {card_ids: [one], choice, reply?}: one listed action (an answer, or read|unread|dismiss); a card only the person answers is refused with why; clear_group {group}: dismiss its notices, never a card that needs the person; mark_read|mark_unread|dismiss {card_ids}; snooze {card_ids, until_ms?}; mute|unmute {agent_id}; list_subscriptions; set_mode {subscription_id, mode: queue|steer}; pause|resume|test|trace|remove {subscription_id}; set_subscriber {subscription_id, agent_id}. To send a new notification use chariox.notify_person. Takes machine? or kernel?.",
    },
    MetaCommandDoc {
        name: "machines", aliases: &[], usage: "machines <action> ['<json>']",
        examples: &["machines identity", "machines list_processes", r#"machines forget '{"machine_ref":"old-laptop"}'"#],
        tags: &["machines", "processes", "context", "forget", "identity", "pid", "sha256", "version"], intents: &["inspect this kernel's process identity, binary sha, start time, protocol version and build commit", "list or stop machine processes", "copy context to a machine", "forget an offline machine"],
        scope: "kernel", mutates: true, policy: MetaCommandPolicy::Allow, authority: "owner's agents", routed: true,
        description: "identity (this kernel's pid, /proc stat start_time_ticks, linux_boot_id, started_at_ms, protocol version, release version, source_commit and executable_sha256); list_processes {session_id?, provider?}; stop_processes {session_id, process_id or agent_id}; start_process_now {session_id, process_id}; run_process_remotely {session_id, process_id, destination_machine?}; teardown_providers {provider?, force?} (every provider process, or one provider's); copy_context {ticket or owner_managed, launch_id?}; copy_context_status {context_id}; copy_context_target {context_id, plan_digest}; list_remote; forget {machine_ref}; undo_forget {machine_ref} (forgotten on that kernel, by id or a unique name); forget_gateway {name}. All except identity take machine?.",
    },
    // Rows 1142–1143: the person's Voice/Dictation settings and Slices page.
    MetaCommandDoc {
        name: "voice", aliases: &[], usage: "voice <action> ['<json>']",
        examples: &["voice get", r#"voice set_language '{"target":"dictation","language":"fr"}'"#],
        tags: &["voice", "dictation", "speech", "language", "settings"], intents: &["change the dictation or speech language", "choose the voice service", "read voice settings"],
        scope: "kernel", mutates: true, policy: MetaCommandPolicy::Allow, authority: "owner's agents", routed: true,
        description: "get|download_model {target?}; set_service {service: local|openai|elevenlabs, target?: voice|dictation (default voice)}; clear_service {target?: voice|dictation (default voice)}; set_language {language: code, or null to detect any language and keep the list, target?}; set_languages {languages: [codes, main first], auto_detect?} (dictation only); set_voice {voice} (speech only); set_live_voice {mode: auto|off, provider?, voice?} (calls; omitted provider/voice keep current, null clears); set_talk_live_voice {mode: auto|off, provider?, voice?} (Talk; omitted provider/voice keep current, null clears). target for get|download_model|set_language: dictation|voice|both (default both). Changing spoken voice never changes dictation; use target: dictation to change dictation. Each takes machine?. API keys stay with the person.",
    },
    MetaCommandDoc {
        name: "slices", aliases: &[], usage: "slices <action> ['<json>']",
        examples: &["slices list", r#"slices stop '{"slice_ref":"dev"}'"#],
        tags: &["slices", "slice", "start", "stop", "delete", "remove"], intents: &["list saved slices", "start or stop a slice", "delete a slice", "remove a slice"],
        scope: "kernel", mutates: true, policy: MetaCommandPolicy::Allow, authority: "owner's agents", routed: true,
        description: "The person's Slices page on any of the owner's machines: list (every saved Slice; `slice list` shows only the Slices this Room may use); inspect|start|stop|delete {slice_ref}. Each takes machine?.",
    },
];

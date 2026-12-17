use super::super::{MetaCommandDoc, MetaCommandPolicy};

/// Rows 1139–1141: the person's Files, Notifications and Machines buttons as room commands. The
/// JSON object holds the fields an action uses; `machine` names another machine of the owner.
pub(super) const COMMANDS: &[MetaCommandDoc] = &[
    MetaCommandDoc {
        name: "files", aliases: &[], usage: "files <mkdir|move|empty_trash|sync_create|sync_list|sync_status|sync_pause|sync_resume|sync_remove> ['<json>']",
        examples: &[r#"files mkdir '{"path":"~/work/reports"}'"#, r#"files move '{"source":"~/a.txt","destination_folder":"~/b","conflict":"keep_both"}'"#, "files sync_list", r#"files sync_create '{"path":"~/docs","machines":[{"machine":"laptop","path":"~/docs"}]}'"#],
        tags: &["files", "folder", "move", "rename", "trash", "sync"], intents: &["create a folder", "move or rename a file", "empty the trash", "sync a folder between machines"],
        scope: "kernel", mutates: true, policy: MetaCommandPolicy::Allow, authority: "owner's agents", routed: true,
        description: "mkdir {path, machine?}; move {source, destination_folder, name?, conflict: fail|replace|keep_both|skip, source_machine?, destination_machine?, wait_seconds?}; empty_trash {trash_paths?, machine?}; sync_create {path, machines:[{machine,path}], name?, ignore_patterns?, machine?}; sync_list {machine?}; sync_status|sync_pause|sync_resume|sync_remove {sync_id, machine?}.",
    },
    MetaCommandDoc {
        name: "notifications", aliases: &[], usage: "notifications <action> ['<json>']",
        examples: &["notifications list_inbox", r#"notifications snooze '{"card_ids":["c1"],"until_ms":1800000000000}'"#],
        tags: &["notifications", "inbox", "snooze", "mute", "subscription"], intents: &["read notifications", "snooze or dismiss a notification", "manage notification subscriptions"],
        scope: "kernel", mutates: true, policy: MetaCommandPolicy::Allow, authority: "owner's agents", routed: true,
        description: "list_inbox; mark_read|mark_unread|dismiss {card_ids}; snooze {card_ids, until_ms}; mute|unmute {session_id, agent_id}; list_subscriptions; set_mode {subscription_id, mode: queue|steer}; pause|resume|test|trace|remove {subscription_id}; set_subscriber {subscription_id, agent_id}. Each takes machine?.",
    },
    MetaCommandDoc {
        name: "machines", aliases: &[], usage: "machines <action> ['<json>']",
        examples: &["machines list_processes", r#"machines forget '{"machine_ref":"old-laptop"}'"#],
        tags: &["machines", "processes", "context", "forget"], intents: &["list or stop machine processes", "copy context to a machine", "forget an offline machine"],
        scope: "kernel", mutates: true, policy: MetaCommandPolicy::Allow, authority: "owner's agents", routed: true,
        description: "list_processes {session_id?}; stop_processes {session_id}; start_process_now|run_process_remotely {session_id, process_id, destination_machine?}; teardown_providers {agent_id?, provider?, force?}; copy_context {ticket, owner_managed?, destination_machine?, launch_id?}; copy_context_status {context_id}; copy_context_target {context_id, plan_digest}; list_remote; forget|undo_forget {machine_ref}; forget_gateway {name}. Each takes machine?.",
    },
];

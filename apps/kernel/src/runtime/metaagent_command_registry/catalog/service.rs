use super::super::{MetaCommandDoc, MetaCommandPolicy};

/// Rows 1139–1141: the person's Files, Notifications and Machines buttons as room commands. The
/// JSON object holds the fields an action uses; `machine` names another machine of the owner.
pub(super) const COMMANDS: &[MetaCommandDoc] = &[
    // Row 1144 / Row 1460: the person's Archived Rooms list (paginated) and restore.
    MetaCommandDoc {
        name: "archived-rooms", aliases: &[], usage: "archived-rooms <list|restore> ['<json>']",
        examples: &["archived-rooms list", r#"archived-rooms list '{"limit":50,"offset":0}'"#, r#"archived-rooms restore '{"session_id":"18f0aa"}'"#],
        tags: &["rooms", "archived", "ended", "restore"], intents: &["list archived rooms", "restore an ended room"],
        scope: "kernel", mutates: true, policy: MetaCommandPolicy::Allow, authority: "owner's agents", routed: true,
        description: "Ended Rooms outside archived Projects: list {limit?, offset?} (paginated, default limit 50, max 200; returns rooms, total, offset, limit, has_more, next_offset); restore {session_id} (a Room of an archived Project comes back with its Project). Each takes machine?.",
    },
    MetaCommandDoc {
        name: "files", aliases: &[], usage: "files <mkdir|move|empty_trash|sync_create|sync_list|sync_status|sync_pause|sync_resume|sync_remove> ['<json>']",
        examples: &[r#"files mkdir '{"path":"~/work/reports"}'"#, r#"files empty_trash '{"all":true}'"#, "files sync_list", r#"files sync_create '{"path":"~/docs","machines":[{"machine":"laptop","path":"~/docs"}]}'"#],
        tags: &["files", "folder", "move", "rename", "trash", "sync"], intents: &["create a folder", "move or rename a file", "empty the trash", "sync a folder between machines"],
        scope: "kernel", mutates: true, policy: MetaCommandPolicy::Allow, authority: "owner's agents", routed: true,
        description: "mkdir {path, machine?}; move {source, destination_folder, name?, conflict: fail|replace|keep_both|skip, source_machine?, destination_machine?, wait_seconds?}; empty_trash {trash_paths} on this machine, or {all: true} for the whole Trash; sync_create {path, machines:[{machine,path}], name?, ignore_patterns?, machine?}; sync_list {machine?}; sync_status|sync_pause|sync_resume|sync_remove {sync_id, machine?}. Fields of other actions are refused.",
    },
    MetaCommandDoc {
        name: "notifications", aliases: &["inbox"], usage: "notifications <list|list_inbox|mark_read|mark_unread|dismiss|snooze|mute|unmute|...> ['<json>']",
        examples: &["notifications list", "notifications list_inbox", r#"notifications mark_read '{"card_ids":["c1"]}'"#, r#"notifications snooze '{"card_ids":["c1"],"until_ms":1800000000000}'"#],
        tags: &["notifications", "inbox", "cards", "alerts", "unread", "snooze", "mute", "subscription"], intents: &["read pending notifications and inbox cards", "snooze or dismiss a notification", "manage notification subscriptions"],
        scope: "kernel", mutates: true, policy: MetaCommandPolicy::Allow, authority: "owner's agents", routed: true,
        description: "list / list_inbox; mark_read|mark_unread|dismiss {card_ids}; snooze {card_ids, until_ms?}; mute|unmute {agent_id}; list_subscriptions; set_mode {subscription_id, mode: queue|steer}; pause|resume|test|trace|remove {subscription_id}; set_subscriber {subscription_id, agent_id}. To send a new notification use chariox.notify_person. Takes machine? or kernel?.",
    },
    MetaCommandDoc {
        name: "machines", aliases: &[], usage: "machines <action> ['<json>']",
        examples: &["machines list_processes", r#"machines forget '{"machine_ref":"old-laptop"}'"#],
        tags: &["machines", "processes", "context", "forget"], intents: &["list or stop machine processes", "copy context to a machine", "forget an offline machine"],
        scope: "kernel", mutates: true, policy: MetaCommandPolicy::Allow, authority: "owner's agents", routed: true,
        description: "list_processes {session_id?, provider?}; stop_processes {session_id, process_id or agent_id}; start_process_now {session_id, process_id}; run_process_remotely {session_id, process_id, destination_machine?}; teardown_providers {provider?, force?} (every provider process, or one provider's); copy_context {ticket or owner_managed, launch_id?}; copy_context_status {context_id}; copy_context_target {context_id, plan_digest}; list_remote; forget {machine_ref}; undo_forget {machine_ref} (forgotten here, by id or a unique name); forget_gateway {name}. All but undo_forget take machine?.",
    },
];

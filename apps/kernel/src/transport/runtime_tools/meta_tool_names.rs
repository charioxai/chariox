use super::*;

pub fn canonical_meta_tool_name(tool_name: &str) -> Option<&'static str> {
    if let Some(name) = super::room_tool_names::canonical_room_tool_name(tool_name) {
        return Some(name);
    }
    canonical_legacy_meta_tool_name(tool_name)
}

pub(super) fn canonical_legacy_meta_tool_name(tool_name: &str) -> Option<&'static str> {
    match tool_name {
        NOTIFICATION_SOURCES
        | "chariox_notification_sources"
        | "mcp__chariox__chariox_notification_sources" => Some(NOTIFICATION_SOURCES),
        NOTIFICATION_SUBSCRIBE
        | "chariox_notification_subscribe"
        | "mcp__chariox__chariox_notification_subscribe" => Some(NOTIFICATION_SUBSCRIBE),
        NOTIFICATION_UNSUBSCRIBE
        | "chariox_notification_unsubscribe"
        | "mcp__chariox__chariox_notification_unsubscribe" => Some(NOTIFICATION_UNSUBSCRIBE),
        NOTIFY_PERSON | "chariox_notify_person" | "mcp__chariox__chariox_notify_person" => {
            Some(NOTIFY_PERSON)
        }
        WATCHER_CREATE => Some(WATCHER_CREATE),
        WATCHER_DRY_RUN => Some(WATCHER_DRY_RUN),
        WATCHER_ACTIVATE => Some(WATCHER_ACTIVATE),
        WATCHER_STATUS => Some(WATCHER_STATUS),
        WATCHER_REMOVE => Some(WATCHER_REMOVE),
        MESSAGES_LIST_THREADS
        | "chariox_messages_list_threads"
        | "mcp__chariox__chariox_messages_list_threads" => Some(MESSAGES_LIST_THREADS),
        MESSAGES_READ_THREAD
        | "chariox_messages_read_thread"
        | "mcp__chariox__chariox_messages_read_thread" => Some(MESSAGES_READ_THREAD),
        MESSAGES_SEND | "chariox_messages_send" | "mcp__chariox__chariox_messages_send" => {
            Some(MESSAGES_SEND)
        }
        MESSAGES_GET_RULES
        | "chariox_messages_get_rules"
        | "mcp__chariox__chariox_messages_get_rules" => Some(MESSAGES_GET_RULES),
        MESSAGES_SET_RULES
        | "chariox_messages_set_rules"
        | "mcp__chariox__chariox_messages_set_rules" => Some(MESSAGES_SET_RULES),
        MESSAGES_PROPOSE_REPLY
        | "chariox_messages_propose_reply"
        | "mcp__chariox__chariox_messages_propose_reply" => Some(MESSAGES_PROPOSE_REPLY),
        MESSAGES_DELETE_MESSAGE
        | "chariox_messages_delete_message"
        | "mcp__chariox__chariox_messages_delete_message" => Some(MESSAGES_DELETE_MESSAGE),
        META_HISTORY_SEARCH_TOOL
        | "chariox_meta_history_search"
        | "mcp__chariox__chariox_meta_history_search" => Some(META_HISTORY_SEARCH_TOOL),
        META_SESSION_OVERVIEW_TOOL
        | "chariox_meta_session_overview"
        | "mcp__chariox__meta_session_overview"
        | "mcp__chariox__chariox_meta_session_overview" => Some(META_SESSION_OVERVIEW_TOOL),
        META_SEARCH_COMMANDS_TOOL
        | "chariox_meta_search_commands"
        | "mcp__chariox__meta_search_commands"
        | "mcp__chariox__chariox_meta_search_commands" => Some(META_SEARCH_COMMANDS_TOOL),
        META_LIST_COMMANDS_TOOL
        | "chariox_meta_list_commands"
        | "mcp__chariox__meta_list_commands"
        | "mcp__chariox__chariox_meta_list_commands" => Some(META_LIST_COMMANDS_TOOL),
        META_COMMAND_DOCS_TOOL
        | "chariox_meta_command_docs"
        | "mcp__chariox__meta_command_docs"
        | "mcp__chariox__chariox_meta_command_docs" => Some(META_COMMAND_DOCS_TOOL),
        META_SEARCH_GUIDES_TOOL
        | "chariox_meta_search_guides"
        | "mcp__chariox__meta_search_guides"
        | "mcp__chariox__chariox_meta_search_guides" => Some(META_SEARCH_GUIDES_TOOL),
        META_LIST_GUIDES_TOOL
        | "chariox_meta_list_guides"
        | "mcp__chariox__meta_list_guides"
        | "mcp__chariox__chariox_meta_list_guides" => Some(META_LIST_GUIDES_TOOL),
        META_READ_GUIDE_TOOL
        | "chariox_meta_read_guide"
        | "mcp__chariox__meta_read_guide"
        | "mcp__chariox__chariox_meta_read_guide" => Some(META_READ_GUIDE_TOOL),
        META_RUN_COMMAND_TOOL
        | "chariox_meta_run_command"
        | "mcp__chariox__meta_run_command"
        | "mcp__chariox__chariox_meta_run_command" => Some(META_RUN_COMMAND_TOOL),
        META_LIST_EVENTS_TOOL
        | "chariox_meta_list_events"
        | "mcp__chariox__meta_list_events"
        | "mcp__chariox__chariox_meta_list_events" => Some(META_LIST_EVENTS_TOOL),
        META_READ_EVENT_TOOL
        | "chariox_meta_read_event"
        | "mcp__chariox__meta_read_event"
        | "mcp__chariox__chariox_meta_read_event" => Some(META_READ_EVENT_TOOL),
        META_ACK_EVENT_TOOL
        | "chariox_meta_ack_event"
        | "mcp__chariox__meta_ack_event"
        | "mcp__chariox__chariox_meta_ack_event" => Some(META_ACK_EVENT_TOOL),
        META_TURN_OVERVIEW_TOOL
        | "chariox_meta_turn_overview"
        | "mcp__chariox__meta_turn_overview"
        | "mcp__chariox__chariox_meta_turn_overview" => Some(META_TURN_OVERVIEW_TOOL),
        META_TURN_BLOB_TOOL
        | "chariox_meta_turn_blob"
        | "mcp__chariox__meta_turn_blob"
        | "mcp__chariox__chariox_meta_turn_blob" => Some(META_TURN_BLOB_TOOL),
        META_SUBSCRIBE_TRACE_TOOL
        | "chariox_meta_subscribe_trace"
        | "mcp__chariox__meta_subscribe_trace"
        | "mcp__chariox__chariox_meta_subscribe_trace" => Some(META_SUBSCRIBE_TRACE_TOOL),
        META_POLL_TRACE_TOOL
        | "chariox_meta_poll_trace"
        | "mcp__chariox__meta_poll_trace"
        | "mcp__chariox__chariox_meta_poll_trace" => Some(META_POLL_TRACE_TOOL),
        META_WAIT_TRACE_TOOL
        | "chariox_meta_wait_trace"
        | "mcp__chariox__meta_wait_trace"
        | "mcp__chariox__chariox_meta_wait_trace" => Some(META_WAIT_TRACE_TOOL),
        META_UNSUBSCRIBE_TRACE_TOOL
        | "chariox_meta_unsubscribe_trace"
        | "mcp__chariox__meta_unsubscribe_trace"
        | "mcp__chariox__chariox_meta_unsubscribe_trace" => Some(META_UNSUBSCRIBE_TRACE_TOOL),
        META_SUBSCRIBE_EVENTS_TOOL
        | "chariox_meta_subscribe_events"
        | "mcp__chariox__meta_subscribe_events"
        | "mcp__chariox__chariox_meta_subscribe_events" => Some(META_SUBSCRIBE_EVENTS_TOOL),
        META_UNSUBSCRIBE_EVENTS_TOOL
        | "chariox_meta_unsubscribe_events"
        | "mcp__chariox__meta_unsubscribe_events"
        | "mcp__chariox__chariox_meta_unsubscribe_events" => Some(META_UNSUBSCRIBE_EVENTS_TOOL),
        META_LIST_SUBSCRIPTIONS_TOOL
        | "chariox_meta_list_subscriptions"
        | "mcp__chariox__meta_list_subscriptions"
        | "mcp__chariox__chariox_meta_list_subscriptions" => Some(META_LIST_SUBSCRIPTIONS_TOOL),
        META_READ_TASK_TOOL
        | "chariox_meta_read_task"
        | "mcp__chariox__meta_read_task"
        | "mcp__chariox__chariox_meta_read_task" => Some(META_READ_TASK_TOOL),
        META_UPDATE_TASK_TOOL
        | "chariox_meta_update_task"
        | "mcp__chariox__meta_update_task"
        | "mcp__chariox__chariox_meta_update_task" => Some(META_UPDATE_TASK_TOOL),
        META_READ_PLAN_TOOL
        | "chariox_meta_read_plan"
        | "mcp__chariox__meta_read_plan"
        | "mcp__chariox__chariox_meta_read_plan" => Some(META_READ_PLAN_TOOL),
        META_UPDATE_PLAN_TOOL
        | "chariox_meta_update_plan"
        | "mcp__chariox__meta_update_plan"
        | "mcp__chariox__chariox_meta_update_plan" => Some(META_UPDATE_PLAN_TOOL),
        META_COMPLETE_TASK_TOOL
        | "chariox_meta_complete_task"
        | "mcp__chariox__meta_complete_task"
        | "mcp__chariox__chariox_meta_complete_task" => Some(META_COMPLETE_TASK_TOOL),
        META_MARK_BLOCKED_TOOL
        | "chariox_meta_mark_blocked"
        | "mcp__chariox__meta_mark_blocked"
        | "mcp__chariox__chariox_meta_mark_blocked" => Some(META_MARK_BLOCKED_TOOL),
        META_WORKFLOW_CODE_CREATE_TOOL
        | "chariox_meta_workflow_code_create"
        | "mcp__chariox__meta_workflow_code_create"
        | "mcp__chariox__chariox_meta_workflow_code_create" => Some(META_WORKFLOW_CODE_CREATE_TOOL),
        META_WORKFLOW_CODE_READ_TOOL
        | "chariox_meta_workflow_code_read"
        | "mcp__chariox__meta_workflow_code_read"
        | "mcp__chariox__chariox_meta_workflow_code_read" => Some(META_WORKFLOW_CODE_READ_TOOL),
        META_WORKFLOW_CODE_LIST_TOOL
        | "chariox_meta_workflow_code_list"
        | "mcp__chariox__meta_workflow_code_list"
        | "mcp__chariox__chariox_meta_workflow_code_list" => Some(META_WORKFLOW_CODE_LIST_TOOL),
        META_WORKFLOW_CODE_UPDATE_TOOL
        | "chariox_meta_workflow_code_update"
        | "mcp__chariox__meta_workflow_code_update"
        | "mcp__chariox__chariox_meta_workflow_code_update" => Some(META_WORKFLOW_CODE_UPDATE_TOOL),
        META_WORKFLOW_CODE_DELETE_TOOL
        | "chariox_meta_workflow_code_delete"
        | "mcp__chariox__meta_workflow_code_delete"
        | "mcp__chariox__chariox_meta_workflow_code_delete" => Some(META_WORKFLOW_CODE_DELETE_TOOL),
        META_WORKFLOW_CODE_VALIDATE_TOOL
        | "chariox_meta_workflow_code_validate"
        | "mcp__chariox__meta_workflow_code_validate"
        | "mcp__chariox__chariox_meta_workflow_code_validate" => {
            Some(META_WORKFLOW_CODE_VALIDATE_TOOL)
        }
        META_WORKFLOW_CODE_APPLY_TOOL
        | "chariox_meta_workflow_code_apply"
        | "mcp__chariox__meta_workflow_code_apply"
        | "mcp__chariox__chariox_meta_workflow_code_apply" => Some(META_WORKFLOW_CODE_APPLY_TOOL),
        META_WORKFLOW_CODE_RUN_TOOL
        | "chariox_meta_workflow_code_run"
        | "mcp__chariox__meta_workflow_code_run"
        | "mcp__chariox__chariox_meta_workflow_code_run" => Some(META_WORKFLOW_CODE_RUN_TOOL),
        META_WORKFLOW_CODE_EXPORT_TOOL
        | "chariox_meta_workflow_code_export"
        | "mcp__chariox__meta_workflow_code_export"
        | "mcp__chariox__chariox_meta_workflow_code_export" => Some(META_WORKFLOW_CODE_EXPORT_TOOL),
        META_WORKFLOW_CODE_IMPORT_TOOL
        | "chariox_meta_workflow_code_import"
        | "mcp__chariox__meta_workflow_code_import"
        | "mcp__chariox__chariox_meta_workflow_code_import" => Some(META_WORKFLOW_CODE_IMPORT_TOOL),
        META_WORKFLOW_CODE_PACKAGE_EXPORT_TOOL
        | "chariox_meta_workflow_code_package_export"
        | "mcp__chariox__meta_workflow_code_package_export"
        | "mcp__chariox__chariox_meta_workflow_code_package_export" => {
            Some(META_WORKFLOW_CODE_PACKAGE_EXPORT_TOOL)
        }
        META_WORKFLOW_CODE_PACKAGE_IMPORT_TOOL
        | "chariox_meta_workflow_code_package_import"
        | "mcp__chariox__meta_workflow_code_package_import"
        | "mcp__chariox__chariox_meta_workflow_code_package_import" => {
            Some(META_WORKFLOW_CODE_PACKAGE_IMPORT_TOOL)
        }
        META_WORKFLOW_CODE_SOURCE_EXPORT_TOOL
        | "chariox_meta_workflow_code_source_export"
        | "mcp__chariox__meta_workflow_code_source_export"
        | "mcp__chariox__chariox_meta_workflow_code_source_export" => {
            Some(META_WORKFLOW_CODE_SOURCE_EXPORT_TOOL)
        }
        META_WORKFLOW_CODE_SOURCE_EXPORT_DIRECTORY_TOOL
        | META_WORKFLOW_CODE_SOURCE_EXPORT_DIR_ALIAS_TOOL
        | "chariox_meta_workflow_code_source_export_directory"
        | "mcp__chariox__meta_workflow_code_source_export_directory"
        | "mcp__chariox__chariox_meta_workflow_code_source_export_directory"
        | "chariox_meta_workflow_code_source_export_dir"
        | "mcp__chariox__meta_workflow_code_source_export_dir"
        | "mcp__chariox__chariox_meta_workflow_code_source_export_dir" => {
            Some(META_WORKFLOW_CODE_SOURCE_EXPORT_DIRECTORY_TOOL)
        }
        META_WORKFLOW_CODE_CANVAS_CONTRACT_TOOL
        | "chariox_meta_workflow_code_canvas_contract"
        | "mcp__chariox__meta_workflow_code_canvas_contract"
        | "mcp__chariox__chariox_meta_workflow_code_canvas_contract" => {
            Some(META_WORKFLOW_CODE_CANVAS_CONTRACT_TOOL)
        }
        META_WORKFLOW_REGISTRY_LIST_TOOL
        | "chariox_meta_workflow_registry_list"
        | "mcp__chariox__meta_workflow_registry_list"
        | "mcp__chariox__chariox_meta_workflow_registry_list" => {
            Some(META_WORKFLOW_REGISTRY_LIST_TOOL)
        }
        META_WORKFLOW_REGISTRY_GET_TOOL
        | "chariox_meta_workflow_registry_get"
        | "mcp__chariox__meta_workflow_registry_get"
        | "mcp__chariox__chariox_meta_workflow_registry_get" => {
            Some(META_WORKFLOW_REGISTRY_GET_TOOL)
        }
        META_WORKFLOW_REGISTRY_ADD_TOOL
        | "chariox_meta_workflow_registry_add"
        | "mcp__chariox__meta_workflow_registry_add"
        | "mcp__chariox__chariox_meta_workflow_registry_add" => {
            Some(META_WORKFLOW_REGISTRY_ADD_TOOL)
        }
        META_WORKFLOW_REGISTRY_ADD_FROM_WORKFLOW_TOOL
        | "chariox_meta_workflow_registry_add_from_workflow"
        | "mcp__chariox__meta_workflow_registry_add_from_workflow"
        | "mcp__chariox__chariox_meta_workflow_registry_add_from_workflow" => {
            Some(META_WORKFLOW_REGISTRY_ADD_FROM_WORKFLOW_TOOL)
        }
        META_WORKFLOW_REGISTRY_DELETE_TOOL
        | "chariox_meta_workflow_registry_delete"
        | "mcp__chariox__meta_workflow_registry_delete"
        | "mcp__chariox__chariox_meta_workflow_registry_delete" => {
            Some(META_WORKFLOW_REGISTRY_DELETE_TOOL)
        }
        META_WORKFLOW_REGISTRY_LOAD_TOOL
        | "chariox_meta_workflow_registry_load"
        | "mcp__chariox__meta_workflow_registry_load"
        | "mcp__chariox__chariox_meta_workflow_registry_load" => {
            Some(META_WORKFLOW_REGISTRY_LOAD_TOOL)
        }
        META_WORKFLOW_REGISTRY_RUN_TOOL
        | "chariox_meta_workflow_registry_run"
        | "mcp__chariox__meta_workflow_registry_run"
        | "mcp__chariox__chariox_meta_workflow_registry_run" => {
            Some(META_WORKFLOW_REGISTRY_RUN_TOOL)
        }
        _ => None,
    }
}

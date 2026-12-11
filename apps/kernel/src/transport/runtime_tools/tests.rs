use super::*;

#[cfg(test)]
mod workspace_live_sync_tests {
    use super::*;

    #[test]
    fn workspace_live_sync_specs_expose_read_and_edit_tools() {
        let specs = workspace_live_sync_runtime_tool_specs();
        assert!(specs.iter().any(|spec| spec.name == READ_ARTIFACT_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == READ_ARTIFACT_TOOL_ALIAS));
        assert!(specs.iter().any(|spec| spec.name == EDIT_ARTIFACT_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == EDIT_ARTIFACT_TOOL_ALIAS));
        assert!(!specs.iter().any(|spec| spec.name == APPLY_PATCH_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == PATCH_ARTIFACT_TOOL_ALIAS));
        assert!(!specs.iter().any(|spec| spec.name == APPLY_PATCH_TOOL_ALIAS));
        assert!(specs.iter().any(|spec| spec.name == WRITE_ARTIFACT_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == WRITE_ARTIFACT_TOOL_ALIAS));
        assert!(specs.iter().any(|spec| spec.name == DELETE_ARTIFACT_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == DELETE_ARTIFACT_TOOL_ALIAS));
        assert!(specs.iter().any(|spec| spec.name == MOVE_ARTIFACT_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == MOVE_ARTIFACT_TOOL_ALIAS));
    }

    #[test]
    fn extension_specs_expose_discovery_and_request_tools() {
        let specs = extension_runtime_tool_specs();
        assert!(specs.iter().any(|spec| spec.name == LIST_EXTENSIONS_TOOL));
        assert!(specs.iter().any(|spec| spec.name == REQUEST_EXTENSION_TOOL));
        assert!(specs.iter().any(|spec| spec.name == REGISTER_MCP_TOOL));
        assert!(!specs.iter().any(|spec| spec.name == "register_skill_path"));
        assert!(specs
            .iter()
            .any(|spec| spec.name == REGISTER_ENVIRONMENT_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == REGISTER_SCRIPT_PATH_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == REGISTER_CONNECTOR_PATH_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == REGISTER_CONNECTOR_ADAPTER_PATH_TOOL));
        assert!(!specs.iter().any(|spec| spec.name == "list_extensions"));
        assert!(!specs.iter().any(|spec| spec.name == "request_extension"));
    }

    #[test]
    fn recall_specs_expose_search_and_query_tools_without_compat_aliases() {
        let specs = recall_runtime_tool_specs();
        assert!(specs.iter().any(|spec| spec.name == SEARCH_RECALL_TOOL));
        assert!(specs.iter().any(|spec| spec.name == QUERY_RECALL_TOOL));
        assert!(!specs.iter().any(|spec| spec.name == "search_recall"));
        assert!(!specs.iter().any(|spec| spec.name == "query_recall"));
    }

    #[test]
    fn workflow_specs_expose_agent_app_action_tool() {
        let specs = workflow_runtime_tool_specs();
        assert!(specs
            .iter()
            .any(|spec| spec.name == AGENT_APP_ACTION_TOOL_QUALIFIED));
        assert_eq!(
            canonical_workflow_tool_name("mcp__chariox__chariox_agent_app_action"),
            Some(AGENT_APP_ACTION_TOOL)
        );
    }

    #[test]
    fn workflow_specs_have_no_event_tools() {
        let specs = workflow_runtime_tool_specs();
        assert!(!specs.iter().any(|spec| spec.name.contains("event_")));
        assert_eq!(
            canonical_workflow_tool_name("mcp__chariox__event_context"),
            None
        );
        assert_eq!(
            canonical_workflow_tool_name("mcp__chariox__event_action"),
            None
        );
    }

    #[test]
    fn intermediate_workflow_output_tool_spec_describes_user_visible_multi_emit_channel() {
        let specs = workflow_runtime_tool_specs();
        let spec = specs
            .iter()
            .find(|spec| spec.name == VALIDATE_AND_SUBMIT_INTERMEDIATE_WORKFLOW_RUN_OUTPUT_TOOL)
            .expect("intermediate workflow output tool spec should exist");

        assert!(spec
            .description
            .contains("one user-visible intermediate workflow output event"));
        assert!(spec
            .description
            .contains("may be called multiple times in one workflow node turn"));
        assert!(spec
            .description
            .contains("does not send data to downstream nodes"));
    }

    #[test]
    fn meta_event_specs_describe_visible_event_prompts() {
        let specs = meta_runtime_tool_specs();
        let list_events = specs
            .iter()
            .find(|spec| spec.name == META_LIST_EVENTS_TOOL)
            .expect("meta list events tool should be exposed");
        assert!(list_events.description.contains("visible runtime prompts"));
        assert!(!list_events.description.contains("prompt injection"));
    }

    #[test]
    fn meta_specs_expose_guide_tools() {
        let specs = meta_runtime_tool_specs();
        assert!(specs
            .iter()
            .any(|spec| spec.name == META_SEARCH_GUIDES_TOOL));
        assert!(specs.iter().any(|spec| spec.name == META_LIST_GUIDES_TOOL));
        assert!(specs.iter().any(|spec| spec.name == META_READ_GUIDE_TOOL));
        assert_eq!(
            canonical_meta_tool_name("mcp__chariox__chariox_meta_read_guide"),
            Some(META_READ_GUIDE_TOOL)
        );
    }

    #[test]
    fn meta_specs_expose_workflow_code_tools() {
        let specs = meta_runtime_tool_specs();
        assert!(specs
            .iter()
            .any(|spec| spec.name == META_WORKFLOW_CODE_CREATE_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == META_WORKFLOW_CODE_READ_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == META_WORKFLOW_CODE_LIST_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == META_WORKFLOW_CODE_UPDATE_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == META_WORKFLOW_CODE_DELETE_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == META_WORKFLOW_CODE_VALIDATE_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == META_WORKFLOW_CODE_APPLY_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == META_WORKFLOW_CODE_RUN_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == META_WORKFLOW_CODE_EXPORT_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == META_WORKFLOW_CODE_IMPORT_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == META_WORKFLOW_CODE_PACKAGE_EXPORT_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == META_WORKFLOW_CODE_PACKAGE_IMPORT_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == META_WORKFLOW_CODE_SOURCE_EXPORT_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == META_WORKFLOW_CODE_SOURCE_EXPORT_DIRECTORY_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == META_WORKFLOW_CODE_CANVAS_CONTRACT_TOOL));
        assert_eq!(
            canonical_meta_tool_name("mcp__chariox__chariox_meta_workflow_code_create"),
            Some(META_WORKFLOW_CODE_CREATE_TOOL)
        );
        assert_eq!(
            canonical_meta_tool_name("mcp__chariox__meta_workflow_code_list"),
            Some(META_WORKFLOW_CODE_LIST_TOOL)
        );
        assert_eq!(
            canonical_meta_tool_name("mcp__chariox__meta_workflow_code_delete"),
            Some(META_WORKFLOW_CODE_DELETE_TOOL)
        );
        assert_eq!(
            canonical_meta_tool_name("mcp__chariox__meta_workflow_code_apply"),
            Some(META_WORKFLOW_CODE_APPLY_TOOL)
        );
        assert_eq!(
            canonical_meta_tool_name("mcp__chariox__meta_workflow_code_run"),
            Some(META_WORKFLOW_CODE_RUN_TOOL)
        );
        assert_eq!(
            canonical_meta_tool_name("mcp__chariox__meta_workflow_code_export"),
            Some(META_WORKFLOW_CODE_EXPORT_TOOL)
        );
        assert_eq!(
            canonical_meta_tool_name("mcp__chariox__meta_workflow_code_import"),
            Some(META_WORKFLOW_CODE_IMPORT_TOOL)
        );
        assert_eq!(
            canonical_meta_tool_name("mcp__chariox__meta_workflow_code_package_export"),
            Some(META_WORKFLOW_CODE_PACKAGE_EXPORT_TOOL)
        );
        assert_eq!(
            canonical_meta_tool_name("mcp__chariox__meta_workflow_code_package_import"),
            Some(META_WORKFLOW_CODE_PACKAGE_IMPORT_TOOL)
        );
        assert_eq!(
            canonical_meta_tool_name("mcp__chariox__meta_workflow_code_source_export"),
            Some(META_WORKFLOW_CODE_SOURCE_EXPORT_TOOL)
        );
        assert_eq!(
            canonical_meta_tool_name("mcp__chariox__meta_workflow_code_source_export_directory"),
            Some(META_WORKFLOW_CODE_SOURCE_EXPORT_DIRECTORY_TOOL)
        );
        assert_eq!(
            canonical_meta_tool_name("mcp__chariox__meta_workflow_code_source_export_dir"),
            Some(META_WORKFLOW_CODE_SOURCE_EXPORT_DIRECTORY_TOOL)
        );
        assert_eq!(
            canonical_meta_tool_name("mcp__chariox__meta_workflow_code_canvas_contract"),
            Some(META_WORKFLOW_CODE_CANVAS_CONTRACT_TOOL)
        );
    }

    #[test]
    fn workflow_code_meta_specs_advertise_languages_and_provider_rebindings() {
        let specs = meta_runtime_tool_specs();
        for tool_name in [
            META_WORKFLOW_CODE_CREATE_TOOL,
            META_WORKFLOW_CODE_UPDATE_TOOL,
            META_WORKFLOW_CODE_VALIDATE_TOOL,
            META_WORKFLOW_CODE_APPLY_TOOL,
            META_WORKFLOW_CODE_RUN_TOOL,
        ] {
            let spec = specs
                .iter()
                .find(|spec| spec.name == tool_name)
                .expect("workflow-code tool should exist");
            assert!(
                spec.input_schema
                    .pointer("/properties/language/enum")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|values| values
                        .iter()
                        .any(|value| value.as_str() == Some("javascript"))),
                "{tool_name} should advertise canonical JavaScript language"
            );
            assert!(
                spec.input_schema
                    .pointer("/properties/language/enum")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|values| values
                        .iter()
                        .any(|value| value.as_str() == Some("typescript"))),
                "{tool_name} should advertise canonical TypeScript language"
            );
        }

        let apply = specs
            .iter()
            .find(|spec| spec.name == META_WORKFLOW_CODE_APPLY_TOOL)
            .expect("workflow-code apply tool should exist");
        assert_eq!(
            apply
                .input_schema
                .pointer("/properties/provider_rebindings/items/properties/account_profile/type"),
            Some(&serde_json::json!("string"))
        );

        let canvas_contract = specs
            .iter()
            .find(|spec| spec.name == META_WORKFLOW_CODE_CANVAS_CONTRACT_TOOL)
            .expect("workflow-code canvas contract tool should exist");
        assert!(canvas_contract.description.contains("canvas dimensions"));
        assert_eq!(
            canvas_contract
                .input_schema
                .pointer("/additionalProperties"),
            Some(&serde_json::json!(false))
        );
    }

    #[test]
    fn slice_specs_expose_screen_input_and_ocr_tools() {
        let specs = slice_runtime_tool_specs();
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_SCREEN_STATUS_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_SCREEN_STATUS_TOOL_ALIAS));
        assert!(specs.iter().any(|spec| spec.name == SLICE_SCREENSHOT_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_SCREENSHOT_TOOL_ALIAS));
        assert!(specs.iter().any(|spec| spec.name == SLICE_OCR_TOOL));
        assert!(specs.iter().any(|spec| spec.name == SLICE_FIND_TEXT_TOOL));
        assert!(specs.iter().any(|spec| spec.name == SLICE_MOUSE_TOOL));
        assert!(specs.iter().any(|spec| spec.name == SLICE_KEYBOARD_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_CLIPBOARD_WRITE_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_CLIPBOARD_WRITE_TOOL_ALIAS));
        let mouse = specs
            .iter()
            .find(|spec| spec.name == SLICE_MOUSE_TOOL)
            .expect("mouse tool spec");
        assert_eq!(
            mouse.input_schema["properties"]["button"]["enum"],
            serde_json::json!(["left", "middle", "right"])
        );
        assert_eq!(
            mouse.input_schema["properties"]["horizontal_steps"]["type"],
            "integer"
        );
        let keyboard = specs
            .iter()
            .find(|spec| spec.name == SLICE_KEYBOARD_TOOL)
            .expect("keyboard tool spec");
        assert_eq!(keyboard.input_schema["properties"]["repeat"]["minimum"], 1);
        assert_eq!(keyboard.input_schema["properties"]["repeat"]["maximum"], 32);
        let clipboard_write = specs
            .iter()
            .find(|spec| spec.name == SLICE_CLIPBOARD_WRITE_TOOL)
            .expect("clipboard write tool spec");
        assert_eq!(
            clipboard_write.input_schema["properties"]["text"]["maxLength"],
            262_144
        );
        assert!(clipboard_write.description.contains("write-only"));
        let status = specs
            .iter()
            .find(|spec| spec.name == SLICE_SCREEN_STATUS_TOOL)
            .expect("screen status tool spec");
        assert!(status.description.contains("canonical Room dimensions"));
        assert!(!status.description.contains("noVNC"));
        let ocr = specs
            .iter()
            .find(|spec| spec.name == SLICE_OCR_TOOL)
            .expect("OCR tool spec");
        assert_eq!(
            ocr.input_schema["properties"]["artifact_id"]["type"],
            "string"
        );
        let find_text = specs
            .iter()
            .find(|spec| spec.name == SLICE_FIND_TEXT_TOOL)
            .expect("find text tool spec");
        assert_eq!(
            find_text.input_schema["properties"]["query"]["minLength"],
            1
        );
        assert_eq!(
            find_text.input_schema["properties"]["query"]["maxLength"],
            4096
        );
        assert_eq!(
            find_text.input_schema["properties"]["artifact_id"]["type"],
            "string"
        );
        assert!(specs.iter().any(|spec| spec.name == SLICE_OPEN_URL_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_BROWSER_STATUS_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_BROWSER_STATUS_TOOL_ALIAS));
        let tab = specs
            .iter()
            .find(|spec| spec.name == SLICE_BROWSER_TAB_TOOL)
            .expect("browser tab tool spec");
        assert_eq!(
            tab.input_schema["properties"]["action"]["enum"],
            serde_json::json!(["activate", "close"])
        );
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_BROWSER_TAB_TOOL_ALIAS));
        let history = specs
            .iter()
            .find(|spec| spec.name == SLICE_BROWSER_HISTORY_TOOL)
            .expect("browser history tool spec");
        assert_eq!(
            history.input_schema["properties"]["action"]["enum"],
            serde_json::json!(["back", "forward", "reload"])
        );
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_BROWSER_HISTORY_TOOL_ALIAS));
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_BROWSER_FIND_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_BROWSER_FILL_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_BROWSER_CLICK_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_BROWSER_SUBMIT_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_BROWSER_DIALOG_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_BROWSER_DIALOG_TOOL_ALIAS));
        for name in [
            "chariox.slice_browser_events",
            "slice_browser_events",
            "chariox.slice_browser_downloads",
            "slice_browser_downloads",
            "chariox.slice_browser_upload",
            "slice_browser_upload",
            "chariox.slice_browser_permission",
            "slice_browser_permission",
        ] {
            assert!(
                specs.iter().any(|spec| spec.name == name),
                "missing runtime browser tool {name}"
            );
        }
        let permission = specs
            .iter()
            .find(|spec| spec.name == SLICE_BROWSER_PERMISSION_TOOL)
            .expect("browser permission tool spec");
        assert_eq!(
            permission.input_schema["properties"]["permission"]["enum"],
            serde_json::json!([
                "camera",
                "clipboard-read-write",
                "clipboard-sanitized-write",
                "display-capture",
                "geolocation",
                "local-fonts",
                "microphone",
                "midi",
                "midi-sysex",
                "notifications"
            ])
        );
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_BROWSER_TEXT_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_BROWSER_WAIT_FOR_TEXT_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_BROWSER_WAIT_FOR_TEXT_TOOL_ALIAS));
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_BROWSER_WAIT_FOR_SELECTOR_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == SLICE_BROWSER_WAIT_FOR_IDLE_TOOL));
    }

    #[test]
    fn credential_specs_expose_browser_and_computer_secret_paste_tools() {
        let specs = credential_runtime_tool_specs();
        assert!(specs
            .iter()
            .any(|spec| spec.name == PASTE_SECRET_TO_SLICE_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == PASTE_SECRET_TO_SLICE_TOOL_ALIAS));
        assert!(specs
            .iter()
            .any(|spec| spec.name == PASTE_SECRET_TO_COMPUTER_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == PASTE_SECRET_TO_COMPUTER_TOOL_ALIAS));
        // MP-08/MP-10/MP-11 A06: generation uses the ordinary dedicated `chariox.vault.generate` tool.
        assert!(!specs
            .iter()
            .any(|spec| spec.name.contains("generated_credential")));
        assert!(specs
            .iter()
            .any(|spec| spec.name == REQUEST_CREDENTIAL_SECRET_TOOL));
        assert!(specs
            .iter()
            .any(|spec| spec.name == REQUEST_CREDENTIAL_SECRET_TOOL_ALIAS));
        let create = specs
            .iter()
            .find(|spec| spec.name == REQUEST_CREDENTIAL_SECRET_TOOL)
            .expect("requested credential tool spec");
        assert!(
            create.input_schema["properties"]["credential"]["properties"]["allowed_uses"]["items"]
                ["enum"]
                .as_array()
                .is_some_and(|uses| uses.contains(&serde_json::json!("computer")))
        );
        assert!(
            create.input_schema["properties"]["credential"]["properties"]["injection"]
                ["properties"]["kind"]["enum"]
                .as_array()
                .is_some_and(|kinds| kinds.contains(&serde_json::json!("computer")))
        );
    }

    #[test]
    fn controller_browser_tool_arguments_are_closed_bounded_and_path_redacted() {
        let events: SliceBrowserEventsArgs = serde_json::from_value(serde_json::json!({
            "browser_generation": 7
        }))
        .expect("minimal event poll arguments");
        assert_eq!(events.cursor, 0);
        assert_eq!(events.limit, 100);
        assert!(
            serde_json::from_value::<SliceBrowserEventsArgs>(serde_json::json!({
                "browser_generation": 7,
                "unexpected": true
            }))
            .is_err()
        );

        let upload: SliceBrowserUploadArgs = serde_json::from_value(serde_json::json!({
            "field_id": "element-1",
            "files": ["/private/must-not-appear.txt"]
        }))
        .expect("bounded upload arguments");
        let debug = format!("{upload:?}");
        assert!(debug.contains("file_count"));
        assert!(!debug.contains("must-not-appear"));
    }

    #[test]
    fn clipboard_write_arguments_are_redacted_and_zeroizing() {
        fn assert_zeroize<T: zeroize::Zeroize>() {}

        assert_zeroize::<SliceClipboardWriteArgs>();
        let mut args: SliceClipboardWriteArgs = serde_json::from_value(serde_json::json!({
            "text": "clipboard-review-canary"
        }))
        .expect("clipboard write arguments");
        let debug = format!("{args:?}");
        assert!(debug.contains("[redacted clipboard text]"));
        assert!(!debug.contains("clipboard-review-canary"));
        zeroize::Zeroize::zeroize(&mut args);
        assert!(args.text.is_empty());

        let args: SliceClipboardWriteArgs = serde_json::from_value(serde_json::json!({
            "text": "clipboard-review-canary"
        }))
        .expect("clipboard write arguments");
        let text = args.into_zeroizing();
        assert_eq!(text.as_str(), "clipboard-review-canary");
    }

    #[test]
    fn canonical_extension_tool_name_accepts_provider_aliases() {
        assert_eq!(
            canonical_extension_tool_name("mcp__chariox__list_extensions"),
            Some(LIST_EXTENSIONS_TOOL)
        );
        assert_eq!(
            canonical_extension_tool_name("mcp__chariox__chariox_request_extension"),
            Some(REQUEST_EXTENSION_TOOL)
        );
        assert_eq!(
            canonical_extension_tool_name("mcp__chariox__register_mcp"),
            Some(REGISTER_MCP_TOOL)
        );
        assert_eq!(
            canonical_extension_tool_name("mcp__chariox__chariox_register_connector_adapter_path"),
            Some(REGISTER_CONNECTOR_ADAPTER_PATH_TOOL)
        );
        assert_eq!(canonical_extension_tool_name("unknown"), None);
    }

    #[test]
    fn canonical_recall_tool_name_accepts_provider_aliases() {
        assert_eq!(
            canonical_recall_tool_name("mcp__chariox__search_recall"),
            Some(SEARCH_RECALL_TOOL)
        );
        assert_eq!(
            canonical_recall_tool_name("mcp__chariox__chariox_query_recall"),
            Some(QUERY_RECALL_TOOL)
        );
        assert_eq!(canonical_recall_tool_name("unknown"), None);
    }

    #[test]
    fn canonical_slice_tool_name_accepts_provider_aliases() {
        assert_eq!(
            canonical_slice_tool_name("mcp__chariox__slice_screenshot"),
            Some(SLICE_SCREENSHOT_TOOL)
        );
        assert_eq!(
            canonical_slice_tool_name("mcp__chariox__chariox_slice_mouse"),
            Some(SLICE_MOUSE_TOOL)
        );
        assert_eq!(
            canonical_slice_tool_name("mcp__chariox__slice_clipboard_write"),
            Some(SLICE_CLIPBOARD_WRITE_TOOL)
        );
        assert_eq!(
            canonical_slice_tool_name("slice_open_url"),
            Some(SLICE_OPEN_URL_TOOL)
        );
        assert_eq!(
            canonical_slice_tool_name("mcp__chariox__slice_browser_fill"),
            Some(SLICE_BROWSER_FILL_TOOL)
        );
        assert_eq!(
            canonical_slice_tool_name("slice_browser_status"),
            Some(SLICE_BROWSER_STATUS_TOOL)
        );
        assert_eq!(
            canonical_slice_tool_name("mcp__chariox__slice_browser_tab"),
            Some(SLICE_BROWSER_TAB_TOOL)
        );
        assert_eq!(
            canonical_slice_tool_name("mcp__chariox__slice_browser_history"),
            Some(SLICE_BROWSER_HISTORY_TOOL)
        );
        assert_eq!(
            canonical_slice_tool_name("mcp__chariox__slice_browser_wait_for_text"),
            Some(SLICE_BROWSER_WAIT_FOR_TEXT_TOOL)
        );
        assert_eq!(
            canonical_slice_tool_name("slice_browser_wait_for_idle"),
            Some(SLICE_BROWSER_WAIT_FOR_IDLE_TOOL)
        );
        assert_eq!(
            canonical_slice_tool_name("mcp__chariox__slice_browser_dialog"),
            Some(SLICE_BROWSER_DIALOG_TOOL)
        );
        assert_eq!(
            canonical_slice_tool_name("mcp__chariox__slice_browser_events"),
            Some("chariox.slice_browser_events")
        );
        assert_eq!(
            canonical_slice_tool_name("slice_browser_downloads"),
            Some("chariox.slice_browser_downloads")
        );
        assert_eq!(
            canonical_slice_tool_name("mcp__chariox__slice_browser_upload"),
            Some("chariox.slice_browser_upload")
        );
        assert_eq!(
            canonical_slice_tool_name("slice_browser_permission"),
            Some("chariox.slice_browser_permission")
        );
        assert_eq!(canonical_slice_tool_name("unknown"), None);
    }

    #[test]
    fn canonical_credential_tool_name_accepts_browser_paste_aliases() {
        assert_eq!(
            canonical_credential_tool_name("mcp__chariox__chariox_create_generated_credential"),
            None
        );
        assert_eq!(
            canonical_credential_tool_name("request_credential_secret"),
            Some(REQUEST_CREDENTIAL_SECRET_TOOL)
        );
        assert_eq!(
            canonical_credential_tool_name("paste_secret_to_slice"),
            Some(PASTE_SECRET_TO_SLICE_TOOL)
        );
        assert_eq!(
            canonical_credential_tool_name("mcp__chariox__paste_secret_to_slice"),
            Some(PASTE_SECRET_TO_SLICE_TOOL)
        );
        assert_eq!(
            canonical_credential_tool_name("paste_secret_to_computer"),
            Some(PASTE_SECRET_TO_COMPUTER_TOOL)
        );
        assert_eq!(
            canonical_credential_tool_name("mcp__chariox__paste_secret_to_computer"),
            Some(PASTE_SECRET_TO_COMPUTER_TOOL)
        );
        assert_eq!(
            canonical_credential_tool_name("manage_credential_vault"),
            Some(MANAGE_CREDENTIAL_VAULT_TOOL)
        );
        assert_eq!(canonical_credential_tool_name("unknown"), None);
    }

    #[test]
    fn canonical_workspace_live_sync_tool_name_accepts_provider_aliases() {
        assert_eq!(
            canonical_workspace_live_sync_tool_name("mcp__chariox__read_artifact"),
            Some(READ_ARTIFACT_TOOL)
        );
        assert_eq!(
            canonical_workspace_live_sync_tool_name("mcp__chariox__chariox_read_artifact"),
            Some(READ_ARTIFACT_TOOL)
        );
        assert_eq!(
            canonical_workspace_live_sync_tool_name("read_artifact"),
            Some(READ_ARTIFACT_TOOL)
        );
        assert_eq!(
            canonical_workspace_live_sync_tool_name("edit_artifact"),
            Some(EDIT_ARTIFACT_TOOL)
        );
        assert_eq!(
            canonical_workspace_live_sync_tool_name("patch_artifact"),
            Some(APPLY_PATCH_TOOL)
        );
        assert_eq!(
            canonical_workspace_live_sync_tool_name("chariox_apply_patch"),
            Some(APPLY_PATCH_TOOL)
        );
        assert_eq!(
            canonical_workspace_live_sync_tool_name("chariox_patch_artifact"),
            Some(APPLY_PATCH_TOOL)
        );
        assert_eq!(canonical_workspace_live_sync_tool_name("unknown"), None);
    }

    #[test]
    fn managed_edit_args_accept_text_replace_shape() {
        let args = serde_json::from_value::<WorkspaceLiveSyncEditArtifactArgs>(serde_json::json!({
            "path": "src/lib.rs",
            "snapshot_id": "snap:1",
            "old_text": "before",
            "new_text": "after"
        }))
        .expect("workspace live sync edit args should parse");

        assert_eq!(args.path, "src/lib.rs");
        assert_eq!(args.old_text.as_deref(), Some("before"));
        assert_eq!(args.new_text, "after");
    }

    #[test]
    fn managed_write_args_accept_text_content_shape() {
        let args =
            serde_json::from_value::<WorkspaceLiveSyncWriteArtifactArgs>(serde_json::json!({
                "path": "src/lib.rs",
                "content_text": "hello"
            }))
            .expect("workspace live sync write args should parse");

        assert_eq!(args.path, "src/lib.rs");
        assert_eq!(args.content_text.as_deref(), Some("hello"));
        assert_eq!(args.content_base64, None);
    }

    #[test]
    fn managed_write_args_accept_opaque_content_shape() {
        let args =
            serde_json::from_value::<WorkspaceLiveSyncWriteArtifactArgs>(serde_json::json!({
                "path": "assets/blob.bin",
                "content_base64": "AAEC",
                "domain": "opaque"
            }))
            .expect("managed opaque write args should parse");

        assert_eq!(args.path, "assets/blob.bin");
        assert_eq!(args.content_text, None);
        assert_eq!(args.content_base64.as_deref(), Some("AAEC"));
    }

    #[test]
    fn managed_apply_patch_args_accept_patch_text_shape() {
        let args = serde_json::from_value::<WorkspaceLiveSyncApplyPatchArgs>(serde_json::json!({
            "patch_text": "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-old\n+new\n*** End Patch",
            "domain": "text"
        }))
        .expect("managed apply patch args should parse");

        assert!(args.patch_text.contains("*** Begin Patch"));
        assert_eq!(args.domain.as_deref(), Some("text"));
    }

    #[test]
    fn managed_delete_args_accept_path_shape() {
        let args =
            serde_json::from_value::<WorkspaceLiveSyncDeleteArtifactArgs>(serde_json::json!({
                "path": "src/lib.rs"
            }))
            .expect("managed delete args should parse");

        assert_eq!(args.path, "src/lib.rs");
    }

    #[test]
    fn managed_move_args_accept_path_shape() {
        let args = serde_json::from_value::<WorkspaceLiveSyncMoveArtifactArgs>(serde_json::json!({
            "from_path": "src/old.rs",
            "to_path": "src/new.rs",
            "old_text": "old",
            "new_text": "new"
        }))
        .expect("managed move args should parse");

        assert_eq!(args.from_path, "src/old.rs");
        assert_eq!(args.to_path, "src/new.rs");
        assert_eq!(args.old_text.as_deref(), Some("old"));
        assert_eq!(args.new_text.as_deref(), Some("new"));
    }

    #[test]
    fn managed_move_args_treat_empty_transform_fields_as_absent_for_non_text() {
        let args = serde_json::from_value::<WorkspaceLiveSyncMoveArtifactArgs>(serde_json::json!({
            "from_path": "from.bin",
            "to_path": "to.bin",
            "old_text": "",
            "new_text": "",
            "domain": "opaque"
        }))
        .expect("managed move args should parse");

        assert!(!args.has_non_text_transform_fields());
    }

    #[test]
    fn managed_move_args_treat_empty_transform_pair_as_absent_for_text() {
        let args = serde_json::from_value::<WorkspaceLiveSyncMoveArtifactArgs>(serde_json::json!({
            "from_path": "from.txt",
            "to_path": "to.txt",
            "old_text": "",
            "new_text": "",
            "domain": "text"
        }))
        .expect("managed move args should parse");

        assert_eq!(args.normalized_text_transform_fields(), (None, None));
    }

    #[test]
    fn generic_json_output_schema_validator_accepts_valid_output() {
        let schema = serde_json::json!({
            "type": "object",
            "required": ["answer"],
            "additionalProperties": false,
            "properties": {
                "answer": {"type": "string"}
            }
        });
        validate_json_output_schema("test_schema", &schema, r#"{"answer":"ok"}"#)
            .expect("valid output should pass schema validation");
    }

    #[test]
    fn generic_json_output_schema_validator_reports_invalid_output() {
        let schema = serde_json::json!({
            "type": "object",
            "required": ["answer"],
            "additionalProperties": false,
            "properties": {
                "answer": {"type": "string"}
            }
        });
        let error = validate_json_output_schema("test_schema", &schema, r#"{"extra":true}"#)
            .expect_err("invalid output should fail schema validation");
        assert!(error.contains("required") || error.contains("Additional properties"));
    }

    #[test]
    fn workflow_handoff_schema_validator_keeps_schema_ref_contract() {
        let path = std::env::temp_dir().join(format!(
            "chariox-workflow-schema-{}.json",
            crate::session::unix_epoch_ms()
        ));
        std::fs::write(
            &path,
            r#"{"type":"object","required":["status"],"properties":{"status":{"type":"string"}},"additionalProperties":false}"#,
        )
        .expect("schema file should be writable");
        validate_workflow_handoff_schema(
            path.to_str().expect("schema path should be utf8"),
            r#"{"status":"ok"}"#,
        )
        .expect("workflow handoff schema-ref validation should still pass");
        let _ = std::fs::remove_file(path);
    }
}

// MP-08/MP-10/MP-11: the provider contract must match the kernel approval boundary.
#[test]
fn computer_credential_description_matches_target_bound_approval() {
    let specs = credential_runtime_tool_specs();
    for name in [
        PASTE_SECRET_TO_COMPUTER_TOOL,
        PASTE_SECRET_TO_COMPUTER_TOOL_ALIAS,
    ] {
        let spec = specs.iter().find(|spec| spec.name == name).unwrap();
        assert!(spec.description.contains("unmasked"));
        assert!(spec
            .description
            .contains("exact focused window and control"));
        assert!(!spec.description.contains("Use only when"));
    }
}

// One Question type accepts choices plus free text, or free text alone.
#[test]
fn popup_question_schema_accepts_free_text_only() {
    let specs = credential_runtime_tool_specs();
    for name in [REQUEST_POPUP_TOOL, REQUEST_POPUP_TOOL_ALIAS] {
        let spec = specs.iter().find(|spec| spec.name == name).unwrap();
        assert_eq!(spec.input_schema["properties"]["choices"]["minItems"], 0);
        assert!(spec.description.contains("free-text-only Question"));
    }
}

// MP-08 / MP-10 / MP-11 A02 S02–S03: ordinary messages never silently steer.
#[test]
fn a02_agent_message_defaults_are_nonurgent_and_no_reply() {
    let args: SendAgentMessageArgs = serde_json::from_value(serde_json::json!({
        "agent": "peer", "message": "review result", "origin_prompt_id": "turn-1"
    }))
    .unwrap();
    let value = serde_json::to_value(args).unwrap();
    assert_eq!(value["urgent"], false);
    assert_eq!(value["reply_requested"], false);
    let spec = agent_messaging_runtime_tool_specs()
        .into_iter()
        .find(|s| s.name == SEND_AGENT_MESSAGE_TOOL)
        .unwrap();
    assert_eq!(spec.input_schema["properties"]["urgent"]["type"], "boolean");
}

// MP-08 / MP-09 / MP-10 / MP-11: the provider cuts a blocking popup call at about five minutes, so the
// tool itself tells agents to hand a person-sized step over with wait:false.
#[test]
fn vflag_popup_tool_tells_agents_to_use_wait_false_for_human_steps() {
    let spec = credential_runtime_tool_specs()
        .into_iter()
        .find(|spec| spec.name == REQUEST_POPUP_TOOL)
        .expect("popup tool is advertised");
    assert!(spec
        .description
        .contains("Use wait:false when other work can continue, especially slow person steps"));
    assert!(spec.description.contains(
        "After you yield or end the turn, attributed answers arrive in your inbox and wake you."
    ));
    assert!(spec.description.contains("about 5 minutes"));
}

#[test]
fn popup_tool_tells_agents_a_reply_line_wakes_nobody() {
    let spec = credential_runtime_tool_specs()
        .into_iter()
        .find(|spec| spec.name == REQUEST_POPUP_TOOL)
        .expect("popup tool is advertised");
    assert!(spec
        .description
        .contains("A `FOR <name>:` reply wakes nobody."));
    assert!(spec.input_schema["properties"]["idempotency_key"].is_object());
}

fn assert_nested_array_schemas_have_items(schema: &serde_json::Value, path: &str, tool: &str) {
    let Some(map) = schema.as_object() else {
        return;
    };
    if map.get("type").and_then(serde_json::Value::as_str) == Some("array") {
        assert!(
            map.get("items").is_some_and(serde_json::Value::is_object),
            "tool `{tool}` at `{path}` has type=array without an object `items` schema"
        );
    }
    if let Some(properties) = map.get("properties").and_then(serde_json::Value::as_object) {
        for (key, value) in properties {
            assert_nested_array_schemas_have_items(
                value,
                &format!("{path}.properties.{key}"),
                tool,
            );
        }
    }
    if let Some(items) = map.get("items") {
        assert_nested_array_schemas_have_items(items, &format!("{path}.items"), tool);
    }
    for combinator in ["oneOf", "anyOf", "allOf"] {
        if let Some(variants) = map.get(combinator).and_then(serde_json::Value::as_array) {
            for (index, variant) in variants.iter().enumerate() {
                assert_nested_array_schemas_have_items(
                    variant,
                    &format!("{path}.{combinator}[{index}]"),
                    tool,
                );
            }
        }
    }
}

// MP-08 / MP-09 / MP-10 / MP-11 (Row 762): Anthropic's Messages API (and
// OpenCode Go Claude models) reject tool input_schemas that place `oneOf`,
// `anyOf`, `allOf`, or `not` at the top level or omit root `type: "object"` /
// `properties`.
#[test]
fn all_runtime_tool_input_schemas_are_provider_compliant() {
    let mut specs = Vec::new();
    specs.extend(workflow_runtime_tool_specs());
    specs.extend(extension_runtime_tool_specs());
    specs.extend(recall_runtime_tool_specs());
    specs.extend(credential_runtime_tool_specs());
    specs.extend(agent_messaging_runtime_tool_specs());
    specs.extend(agent_peek_runtime_tool_specs());
    specs.extend(agent_run_tool_specs());
    specs.extend(agent_event_tool_specs());
    specs.extend(skill_runtime_tool_specs());
    specs.extend(slice_runtime_tool_specs());
    specs.extend(terminal_runtime_tool_specs());
    specs.extend(meta_runtime_tool_specs());
    specs.extend(workspace_live_sync_runtime_tool_specs());
    specs.extend(room_runtime_tool_specs());
    specs.extend(notification_tool_specs());
    specs.push(permission_prompt_runtime_tool_spec());
    specs.push(crate::transport::mcp_server::lean_tools_find_spec_for_test());
    specs.extend(crate::runtime::state::extra_runtime_tool_specs_for_test());

    assert!(
        specs.len() >= 60,
        "expected full built-in runtime tool catalog, got {}",
        specs.len()
    );
    let mut violations = Vec::new();
    for spec in &specs {
        let Some(root) = spec.input_schema.as_object() else {
            violations.push(format!("{}: input_schema is not a JSON object", spec.name));
            continue;
        };
        if root.get("type").and_then(serde_json::Value::as_str) != Some("object") {
            violations.push(format!("{}: root type is not \"object\"", spec.name));
        }
        if !root
            .get("properties")
            .is_some_and(serde_json::Value::is_object)
        {
            violations.push(format!(
                "{}: root schema missing `properties` object",
                spec.name
            ));
        }
        for forbidden in ["oneOf", "anyOf", "allOf", "not"] {
            if root.contains_key(forbidden) {
                violations.push(format!(
                    "{}: forbidden top-level `{forbidden}` combinator at tool input_schema root",
                    spec.name
                ));
            }
        }
        assert_nested_array_schemas_have_items(&spec.input_schema, "$", &spec.name);
    }
    assert!(
        violations.is_empty(),
        "non-compliant runtime tool schemas:\n{}",
        violations.join("\n")
    );
}

#[test]
fn every_runtime_tool_schema_satisfies_strict_provider_json_schema_rules() {
    let mut specs = Vec::new();
    specs.extend(agent_event_tool_specs());
    specs.extend(agent_messaging_runtime_tool_specs());
    specs.extend(agent_peek_runtime_tool_specs());
    specs.extend(agent_run_tool_specs());
    specs.extend(credential_runtime_tool_specs());
    specs.extend(extension_runtime_tool_specs());
    specs.extend(meta_runtime_tool_specs());
    specs.push(permission_prompt_runtime_tool_spec());
    specs.extend(recall_runtime_tool_specs());
    specs.extend(room_runtime_tool_specs());
    specs.extend(skill_runtime_tool_specs());
    specs.extend(slice_runtime_tool_specs());
    specs.extend(terminal_runtime_tool_specs());
    specs.extend(workflow_runtime_tool_specs());
    specs.extend(workspace_live_sync_runtime_tool_specs());

    assert!(!specs.is_empty());
    let mut failures = Vec::new();
    for spec in &specs {
        if let Err(error) = validate_provider_tool_input_schema(&spec.name, &spec.input_schema) {
            failures.push(error);
        }
    }
    assert!(
        failures.is_empty(),
        "tool schemas rejected by strict provider validation:\n{}",
        failures.join("\n")
    );
}

#[test]
fn normalize_provider_tool_input_schema_fills_minimal_object_shapes() {
    assert_eq!(
        normalize_provider_tool_input_schema(serde_json::json!({})),
        serde_json::json!({"type": "object", "properties": {}})
    );
    assert_eq!(
        normalize_provider_tool_input_schema(serde_json::json!({"type": "object"})),
        serde_json::json!({"type": "object", "properties": {}})
    );
}

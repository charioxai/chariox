// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Rows 1142–1143: the `voice` and `slices` room commands. Each runs the same kernel request the
//! person's Voice/Dictation settings and Slices page use, is found through
//! chariox.commands.docs/search rather than listed as a tool, and keeps secrets with the person.
use std::sync::Arc;
use tokio::sync::Mutex;

use crate::app::{DaemonApp, KernelSessionService};
use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::local::{
    CreateSliceRequest, DictationCommand, DictationProvider, DictationRequest, DictationResult,
    ListSlicesRequest, LocalDaemonRequest, LocalDaemonResponse, SliceRefRequest, VoiceCommand,
    VoiceRequest, VoiceResult,
};
use crate::provider::{
    AgentEndpointMode, AgentExecutionMode, AgentPermissionLevel, LaunchProviderRequest,
    ProviderClientInterface, ProviderLaunchResult, RuntimeMcpBinding, RuntimeProviderRun,
};
use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
use crate::runtime::router::CommandRouter;
use crate::session::CreateSessionRequest;
use crate::slice::{SliceBackendKind, SliceDisplayBackend, SliceDisplayMode};
use crate::test_support::TestTempDir;
use crate::transport::runtime_tools::RuntimeToolResult;
use crate::voice::VoiceProvider;

struct VoiceSlicesFixture {
    _temp: TestTempDir,
    root: std::path::PathBuf,
    workspace: std::path::PathBuf,
    router: Arc<CommandRouter>,
    auth: String,
    session_id: String,
    agent_id: String,
}

fn fixture(label: &str) -> VoiceSlicesFixture {
    let temp = TestTempDir::new(&format!("voice-slices-{label}"));
    let root = temp.path().to_path_buf();
    let home = root.join("home");
    let chariox_home = root.join("chariox-home");
    let workspace = home.join("work");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&chariox_home).unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("CHARIOX_HOME", &chariox_home);
    std::env::remove_var("XDG_DATA_HOME");

    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let token = format!("voice-slices-token-{label}");
    let launch = LaunchProviderRequest::new(
        session.id(),
        "dev-stub",
        "dev-stub",
        "default",
        "voice-slices-model",
    )
    .with_agent_id(agent.id())
    .with_client_interface(ProviderClientInterface::Chariox)
    .with_execution_mode(AgentExecutionMode::Build)
    .with_permission_level(AgentPermissionLevel::Required)
    .with_runtime_mcp_binding(RuntimeMcpBinding::new("http://127.0.0.1:1/mcp", &token));
    let launch_result = ProviderLaunchResult {
        endpoint_mode: AgentEndpointMode::External,
        process_label: "dev-stub".into(),
        pty_target: None,
        pty_program: None,
        pty_args: Vec::new(),
        pty_env: std::collections::BTreeMap::new(),
        pty_env_remove: Vec::new(),
        working_directory: None,
        structured_endpoint: Some("stdio://dev-stub".into()),
    };
    let mut run = RuntimeProviderRun::new("run-voice-slices-1", &launch, launch_result);
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());

    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        8,
    ));
    router.provider_run_projection.update(run);
    VoiceSlicesFixture {
        _temp: temp,
        root,
        workspace,
        router,
        auth: token,
        session_id: session.id().to_string(),
        agent_id: agent.id().to_string(),
    }
}

impl VoiceSlicesFixture {
    async fn call_tool(
        &self,
        tool: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        self.router
            .dispatch_authenticated_runtime_tool_call(&self.auth, tool, arguments)
            .await
    }

    /// Runs `<family> <action> '<json>'` through chariox.room.run_command; a refusal is its error text.
    async fn run(
        &self,
        family: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, String> {
        let mut arguments = arguments.as_object().cloned().unwrap_or_default();
        let action = arguments
            .remove("action")
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap();
        let command = format!(
            "{family} {action} '{}'",
            serde_json::Value::Object(arguments)
        );
        let result = self
            .call_tool(
                "chariox.room.run_command",
                serde_json::json!({ "command": command }),
            )
            .await
            .map_err(|error| error.to_string())?;
        if result.ok {
            Ok(result)
        } else {
            Err(result.payload["error"]
                .as_str()
                .unwrap_or_default()
                .to_owned())
        }
    }

    async fn person_request(
        &self,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        // The person's own client: Dictation and Voice are the person's settings.
        let mut command = KernelCommand::from_local_request("person-vs", None, None, &request);
        command.caller = KernelCaller::default()
            .with_connection_class(crate::local::KernelConnectionClass::Terminal);
        self.router.dispatch(command, request).await
    }
}

#[tokio::test]
async fn row_1142_voice_and_dictation_non_secret_settings_and_person_only_boundaries() {
    crate::test_support::isolated_env_test!();
    let f = fixture("voice");

    let initial = f
        .run("voice", serde_json::json!({ "action": "get" }))
        .await
        .unwrap();
    assert!(initial.ok, "{:?}", initial.payload);
    assert!(initial.payload["dictation"]["Dictation"]["result"]["status"].is_object());
    assert!(initial.payload["voice"]["Voice"]["result"]["status"].is_object());

    // Default `set_service` targets spoken voice only; dictation requires explicit `target: "dictation"`.
    let set_svc = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_service", "service": "openai" }),
        )
        .await
        .unwrap();
    assert!(set_svc.ok, "{:?}", set_svc.payload);
    let set_dict_svc = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_service", "service": "openai", "target": "dictation" }),
        )
        .await
        .unwrap();
    assert!(set_dict_svc.ok, "{:?}", set_dict_svc.payload);

    let set_lang = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_language", "language": "es" }),
        )
        .await
        .unwrap();
    assert!(set_lang.ok, "{:?}", set_lang.payload);

    let set_voice = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_voice", "voice": "alloy" }),
        )
        .await
        .unwrap();
    assert!(set_voice.ok, "{:?}", set_voice.payload);

    // Person's Dictation(Status) and Voice(Status) reflect exact non-secret updates.
    match f
        .person_request(LocalDaemonRequest::Dictation(DictationRequest {
            command: DictationCommand::Status,
        }))
        .await
        .unwrap()
    {
        LocalDaemonResponse::Dictation {
            result: DictationResult::Status { status },
        } => {
            assert!(status.configured);
            assert_eq!(status.service, DictationProvider::Openai);
            assert_eq!(status.languages, vec!["es".to_string()]);
            assert!(!status.auto_detect);
        }
        other => panic!("unexpected dictation response: {other:?}"),
    }
    match f
        .person_request(LocalDaemonRequest::Voice(VoiceRequest {
            command: VoiceCommand::Status,
        }))
        .await
        .unwrap()
    {
        LocalDaemonResponse::Voice {
            result: VoiceResult::Status { status },
        } => {
            assert!(status.configured);
            assert_eq!(status.service, VoiceProvider::Openai);
            assert_eq!(status.language.as_deref(), Some("es"));
            assert_eq!(status.voice.as_deref(), Some("alloy"));
        }
        other => panic!("unexpected voice response: {other:?}"),
    }

    // One argument shape per action: `set_voice` is speech only and takes no `target`, and a
    // field of another action is refused instead of ignored.
    for (arguments, field) in [
        (
            serde_json::json!({ "target": "dictation", "action": "set_voice", "voice": "alloy" }),
            "target",
        ),
        (
            serde_json::json!({ "action": "get", "service": "openai" }),
            "service",
        ),
        (
            serde_json::json!({ "action": "clear_service", "language": "fr" }),
            "language",
        ),
    ] {
        let refused = f.run("voice", arguments).await.unwrap_err();
        assert!(
            refused.contains("unknown field") && refused.contains(field),
            "{refused}"
        );
    }

    // Unknown secret fields (API keys / Vault secrets) are rejected by deny_unknown_fields.
    let secret_attempt = f
        .run(
            "voice",
            serde_json::json!({ "action": "get", "api_key": "sk-secret" }),
        )
        .await
        .unwrap_err();
    assert!(
        secret_attempt.to_string().contains("unknown field"),
        "{secret_attempt}"
    );

    // Audio upload / speech synthesis remain strictly person-only for KernelAgent callers.
    for person_only in [
        LocalDaemonRequest::Dictation(DictationRequest {
            command: DictationCommand::AppendAudio {
                upload_id: "u1".into(),
                offset: 0,
                pcm_base64: "AQAB".into(),
            },
        }),
        LocalDaemonRequest::Voice(VoiceRequest {
            command: VoiceCommand::SpeakText {
                text: "hello".into(),
                raw: false,
                context: None,
            },
        }),
    ] {
        let mut command =
            KernelCommand::from_local_request("agent-audio", None, None, &person_only);
        command.caller = KernelCaller::for_source(&KernelCommandSource::LocalIpc)
            .with_connection_class(crate::local::KernelConnectionClass::KernelAgent);
        let err = f.router.dispatch(command, person_only).await.unwrap_err();
        assert!(
            matches!(err, DaemonError::UserDomainRefused { .. }),
            "expected UserDomainRefused, got {err:?}"
        );
    }

    // Clear service targets spoken voice by default; clearing dictation requires `target: "dictation"`.
    let cleared = f
        .run("voice", serde_json::json!({ "action": "clear_service" }))
        .await
        .unwrap();
    assert!(cleared.ok, "{:?}", cleared.payload);
    let cleared_dict = f
        .run(
            "voice",
            serde_json::json!({ "action": "clear_service", "target": "dictation" }),
        )
        .await
        .unwrap();
    assert!(cleared_dict.ok, "{:?}", cleared_dict.payload);
    match f
        .person_request(LocalDaemonRequest::Dictation(DictationRequest {
            command: DictationCommand::Status,
        }))
        .await
        .unwrap()
    {
        LocalDaemonResponse::Dictation {
            result: DictationResult::Status { status },
        } => assert!(!status.configured),
        other => panic!("unexpected dictation response: {other:?}"),
    }
    match f
        .person_request(LocalDaemonRequest::Voice(VoiceRequest {
            command: VoiceCommand::Status,
        }))
        .await
        .unwrap()
    {
        LocalDaemonResponse::Voice {
            result: VoiceResult::Status { status },
        } => assert!(!status.configured),
        other => panic!("unexpected voice response: {other:?}"),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn row_1143_slices_list_inspect_start_stop_delete_and_refusals() {
    use std::os::unix::fs::PermissionsExt;

    crate::test_support::isolated_env_test!();
    let f = fixture("slices");

    // Isolate the Docker slice provisioner so start/stop/delete exercise the real
    // slice command executor without touching host Docker.
    let action_log = f.root.join("slice-actions.log");
    let provisioner = f.root.join("slice-provisioner.sh");
    std::fs::write(
        &provisioner,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 0\n",
            action_log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&provisioner, std::fs::Permissions::from_mode(0o700)).unwrap();

    let saved_vars: Vec<_> = [
        "CHARIOX_SLICE_DOCKER_PROVISIONER",
        "CHARIOX_SLICE_DOCKER_BROKER_SOCKET",
        "CHARIOX_SLICE_DOCKER_BROKER_FD",
        "CHARIOX_SLICE_DOCKER_BROKER_REQUIRED",
    ]
    .into_iter()
    .map(|name| (name, std::env::var_os(name)))
    .collect();
    std::env::set_var("CHARIOX_SLICE_DOCKER_PROVISIONER", &provisioner);
    std::env::remove_var("CHARIOX_SLICE_DOCKER_BROKER_SOCKET");
    std::env::remove_var("CHARIOX_SLICE_DOCKER_BROKER_FD");
    std::env::remove_var("CHARIOX_SLICE_DOCKER_BROKER_REQUIRED");

    let run = async {
        // 1. Empty list matches person's ListSlices.
        let initial = f
            .run("slices", serde_json::json!({ "action": "list" }))
            .await
            .unwrap();
        assert!(initial.ok, "{:?}", initial.payload);
        let person_initial = f
            .person_request(LocalDaemonRequest::ListSlices(ListSlicesRequest))
            .await
            .unwrap();
        assert_eq!(
            initial.payload,
            serde_json::to_value(person_initial).unwrap()
        );

        // 2. Create a real slice record via person request.
        let created = f
            .person_request(LocalDaemonRequest::CreateSlice(CreateSliceRequest {
                source_slice_ref: None,
                name: "r1143-slice".into(),
                backend: SliceBackendKind::LocalDocker,
                os: "linux".into(),
                display_mode: SliceDisplayMode::Headless,
                display_backend: SliceDisplayBackend::default(),
                workspace_id: Some(f.workspace.to_string_lossy().into_owned()),
                worktree_id: Some(f.workspace.to_string_lossy().into_owned()),
                workspace_mount: None,
                development: None,
                worker_kernel_ref: None,
                display_url: None,
                provider_auth: Vec::new(),
                from_saved_state: None,
                base: None,
            }))
            .await
            .unwrap();
        let slice_id = match created {
            LocalDaemonResponse::SliceCreated { slice } => slice.id,
            other => panic!("expected SliceCreated, got {other:?}"),
        };

        // 3. List & inspect via `slices` match person's ListSlices & GetSlice.
        let listed = f
            .run("slices", serde_json::json!({ "action": "list" }))
            .await
            .unwrap();
        assert!(listed.ok, "{:?}", listed.payload);
        let slices = listed.payload["SlicesListed"]["slices"]
            .as_array()
            .expect("slices array");
        assert!(slices.iter().any(|s| s["id"] == slice_id));

        let inspected = f
            .run(
                "slices",
                serde_json::json!({ "action": "inspect", "slice_ref": slice_id }),
            )
            .await
            .unwrap();
        assert!(inspected.ok, "{:?}", inspected.payload);
        let person_slice = f
            .person_request(LocalDaemonRequest::GetSlice(SliceRefRequest {
                slice_ref: slice_id.clone(),
                interactive: false,
            }))
            .await
            .unwrap();
        assert_eq!(
            inspected.payload,
            serde_json::to_value(person_slice).unwrap()
        );

        // 4. Stop via `slices` returns SliceStopped and matches person's GetSlice.
        let stopped = f
            .run(
                "slices",
                serde_json::json!({ "action": "stop", "slice_ref": slice_id }),
            )
            .await
            .unwrap();
        assert!(stopped.ok, "{:?}", stopped.payload);
        assert_eq!(stopped.payload["SliceStopped"]["slice"]["id"], slice_id);

        // 5. Start dispatches through the exact StartSlice path (returns SliceStarted or the
        //    same environment error StartSlice would return, never unknown tool / auth denied).
        let start_res = f
            .run(
                "slices",
                serde_json::json!({ "action": "start", "slice_ref": slice_id }),
            )
            .await;
        match &start_res {
            Ok(res) => assert_eq!(res.payload["SliceStarted"]["slice"]["id"], slice_id),
            Err(err) => {
                assert!(
                    !err.contains("User-domain request refused"),
                    "start must not be refused by authority: {err}"
                );
            }
        }
        // Stop again cleanly if start transitioned it to Running.
        let _ = f
            .run(
                "slices",
                serde_json::json!({ "action": "stop", "slice_ref": slice_id }),
            )
            .await;

        // 6. Delete via `slices` removes the slice from person's ListSlices and GetSlice.
        let deleted = f
            .run(
                "slices",
                serde_json::json!({ "action": "delete", "slice_ref": slice_id }),
            )
            .await
            .unwrap();
        assert!(deleted.ok, "{:?}", deleted.payload);
        assert_eq!(deleted.payload["SliceDeleted"]["slice"]["id"], slice_id);

        match f
            .person_request(LocalDaemonRequest::ListSlices(ListSlicesRequest))
            .await
            .unwrap()
        {
            LocalDaemonResponse::SlicesListed { slices, .. } => {
                assert!(
                    !slices.iter().any(|s| s.id == slice_id),
                    "deleted slice must disappear from person's ListSlices"
                );
            }
            other => panic!("expected SlicesListed, got {other:?}"),
        }
        assert!(f
            .person_request(LocalDaemonRequest::GetSlice(SliceRefRequest {
                slice_ref: slice_id.clone(),
                interactive: false,
            }))
            .await
            .is_err());

        // 7. A field of another action is refused, as are a missing or empty slice_ref and an
        //    unknown slice.
        let list_with_ref = f
            .run(
                "slices",
                serde_json::json!({ "action": "list", "slice_ref": slice_id }),
            )
            .await
            .unwrap_err();
        assert!(
            list_with_ref.contains("unknown field") && list_with_ref.contains("slice_ref"),
            "{list_with_ref}"
        );
        let empty_ref = f
            .run(
                "slices",
                serde_json::json!({ "action": "stop", "slice_ref": " " }),
            )
            .await
            .unwrap_err();
        assert!(empty_ref.contains("slice_ref"), "{empty_ref}");
        let missing_arg = f
            .run("slices", serde_json::json!({ "action": "inspect" }))
            .await
            .unwrap_err();
        assert!(
            missing_arg.to_string().contains("slice_ref"),
            "{missing_arg}"
        );
        let missing_slice = f
            .run(
                "slices",
                serde_json::json!({ "action": "inspect", "slice_ref": "no-such-slice" }),
            )
            .await
            .unwrap_err();
        assert!(!missing_slice.to_string().is_empty());
    }
    .await;

    for (name, previous) in saved_vars {
        match previous {
            Some(val) => std::env::set_var(name, val),
            None => std::env::remove_var(name),
        }
    }
    run
}

/// An agent finds each command by what it wants to do and reads its actions in the docs; neither
/// is a tool in any catalog, and a completion check cannot run them.
#[tokio::test]
async fn rows_1142_1143_commands_are_found_through_command_search_and_docs() {
    crate::test_support::isolated_env_test!();
    let f = fixture("discovery");

    for (query, family, action) in [
        (
            "change the dictation or speech language",
            "voice",
            "set_language",
        ),
        ("start or stop a slice", "slices", "delete"),
    ] {
        let found = f
            .call_tool(
                "chariox.commands.search",
                serde_json::json!({ "query": query }),
            )
            .await
            .unwrap();
        let names: Vec<&str> = found.payload["commands"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|doc| doc["name"].as_str())
            .collect();
        assert!(names.contains(&family), "{query}: {names:?}");
        let docs = f
            .call_tool(
                "chariox.commands.docs",
                serde_json::json!({ "command": family }),
            )
            .await
            .unwrap();
        assert!(docs.ok, "{:?}", docs.payload);
        assert!(
            docs.payload["description"]
                .as_str()
                .unwrap()
                .contains(action),
            "{family}: {:?}",
            docs.payload
        );
    }

    let specs = f.router.runtime_tool_specs_for_auth_token(&f.auth);
    for tool in ["chariox.voice.settings", "chariox.slices"] {
        assert!(!specs.iter().any(|s| s.name == tool), "{tool} is listed");
        let called = f
            .call_tool(tool, serde_json::json!({ "action": "list" }))
            .await;
        assert!(
            called.as_ref().map_or(true, |result| !result.ok),
            "{tool} still runs as a tool: {called:?}"
        );
    }

    f.router
        .runtime_state()
        .start_completion_check_for_test(&f.session_id, &f.agent_id);
    for (family, args) in [
        ("voice", serde_json::json!({ "action": "get" })),
        ("slices", serde_json::json!({ "action": "list" })),
    ] {
        let err = f.run(family, args).await.unwrap_err();
        assert!(
            err.contains("completion_check"),
            "expected completion_check refusal for {family}, got {err}"
        );
    }
}

/// Rows 1142–1143 review (A1): only the owner's own agent (its reach, which `voice` runs through)
/// changes the person's voice settings. An agent's CLI credential, a run of another account or any
/// other caller that is not the person's terminal is refused, as on main, and nothing changes.
#[tokio::test]
async fn voice_settings_are_refused_to_every_caller_but_the_owners_agent() {
    crate::test_support::isolated_env_test!();
    let f = fixture("not-reach");
    let status = |response: LocalDaemonResponse| match response {
        LocalDaemonResponse::Dictation {
            result: DictationResult::Status { status },
        } => (status.configured, status.service, status.languages),
        other => panic!("unexpected dictation response: {other:?}"),
    };
    let dictation_status = || {
        LocalDaemonRequest::Dictation(DictationRequest {
            command: DictationCommand::Status,
        })
    };
    let before = status(f.person_request(dictation_status()).await.unwrap());

    for user_id in [Some("another-account"), None] {
        for request in [
            LocalDaemonRequest::Dictation(DictationRequest {
                command: DictationCommand::SetService {
                    service: DictationProvider::Openai,
                    origin: None,
                },
            }),
            LocalDaemonRequest::Voice(VoiceRequest {
                command: VoiceCommand::SetLanguage {
                    language: Some("de".into()),
                },
            }),
        ] {
            let mut command =
                KernelCommand::from_local_request("agent-cli-probe", None, None, &request);
            let mut caller = KernelCaller::for_source(&KernelCommandSource::LocalCli)
                .with_connection_class(crate::local::KernelConnectionClass::KernelAgent);
            caller.caller_id = "agent-cli:someone-elses-run".into();
            caller.user_id = user_id.map(str::to_owned);
            command.caller = caller;
            let refused = f.router.dispatch(command, request).await.unwrap_err();
            assert!(
                matches!(refused, DaemonError::UserDomainRefused { .. }),
                "{user_id:?}: {refused:?}"
            );
        }
    }
    assert_eq!(
        status(f.person_request(dictation_status()).await.unwrap()),
        before,
        "a refused caller must leave the person's dictation settings unchanged"
    );

    // The owner's own agent still changes them through the `voice` command.
    let set = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_service", "service": "openai", "target": "dictation" }),
        )
        .await
        .unwrap();
    assert!(set.ok, "{:?}", set.payload);
    let (configured, service, _) = status(f.person_request(dictation_status()).await.unwrap());
    assert!(configured);
    assert_eq!(service, DictationProvider::Openai);
}

/// Row 1246 through `voice`: dictation recognizes a list of languages, as on the person's settings
/// page. `set_languages` sets that list; `set_language null` turns on detecting any language and
/// keeps the list the person chose instead of erasing it.
#[tokio::test]
async fn voice_dictation_languages_follow_the_persons_language_list() {
    crate::test_support::isolated_env_test!();
    let f = fixture("languages");
    let dictation = |response: LocalDaemonResponse| match response {
        LocalDaemonResponse::Dictation {
            result: DictationResult::Status { status },
        } => (status.languages, status.auto_detect),
        other => panic!("unexpected dictation response: {other:?}"),
    };
    let status = || {
        LocalDaemonRequest::Dictation(DictationRequest {
            command: DictationCommand::Status,
        })
    };
    let service = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_service", "service": "openai", "target": "dictation" }),
        )
        .await
        .unwrap();
    assert!(service.ok, "{:?}", service.payload);

    let set = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_languages", "languages": ["es", "en"] }),
        )
        .await
        .unwrap();
    assert!(set.ok, "{:?}", set.payload);
    assert!(set.payload.get("voice").is_none(), "{:?}", set.payload);
    assert_eq!(
        dictation(f.person_request(status()).await.unwrap()),
        (vec!["es".to_string(), "en".to_string()], false)
    );

    let any = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_language", "language": null, "target": "dictation" }),
        )
        .await
        .unwrap();
    assert!(any.ok, "{:?}", any.payload);
    assert_eq!(
        dictation(f.person_request(status()).await.unwrap()),
        (vec!["es".to_string(), "en".to_string()], true),
        "detecting any language keeps the person's list"
    );

    // `set_languages` is dictation only: speech output has one language.
    let refused = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_languages", "languages": ["fr"], "target": "voice" }),
        )
        .await
        .unwrap_err();
    assert!(
        refused.contains("unknown field") && refused.contains("target"),
        "{refused}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn row_2416_failed_start_slice_can_be_stopped_and_removed_without_provisioner() {
    use std::os::unix::fs::PermissionsExt;

    crate::test_support::isolated_env_test!();
    let f = fixture("slices-row-2416");

    let bin = f.root.join("bin");
    let docker = bin.join("docker");
    let missing_provisioner = f.root.join("missing-provisioner.sh");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        &docker,
        r##"#!/bin/sh
case "$1 $2" in
  "info --format")
    printf '17179869184\n'
    exit 0
    ;;
  "info"|"info ") exit 0 ;;
  "ps --format") exit 0 ;;
  "inspect --format")
    printf 'Error response from daemon: No such object: %s\n' "$4" >&2
    exit 1
    ;;
  "container inspect")
    printf 'Error response from daemon: No such container: %s\n' "$5" >&2
    exit 1
    ;;
  "volume inspect")
    printf 'Error response from daemon: get %s: no such volume\n' "$3" >&2
    exit 1
    ;;
  *)
    exit 0
    ;;
esac
"##,
    )
    .unwrap();
    std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o700)).unwrap();

    struct RestoreEnv(Vec<(&'static str, Option<std::ffi::OsString>)>);
    impl Drop for RestoreEnv {
        fn drop(&mut self) {
            for (name, previous) in self.0.drain(..) {
                match previous {
                    Some(val) => std::env::set_var(name, val),
                    None => std::env::remove_var(name),
                }
            }
        }
    }
    let previous_path = std::env::var_os("PATH");
    let _restore = RestoreEnv(
        [
            "PATH",
            "CHARIOX_SLICE_DOCKER_PROVISIONER",
            "CHARIOX_SLICE_DOCKER_BROKER_SOCKET",
            "CHARIOX_SLICE_DOCKER_BROKER_FD",
            "CHARIOX_SLICE_DOCKER_BROKER_REQUIRED",
        ]
        .into_iter()
        .map(|name| (name, std::env::var_os(name)))
        .collect(),
    );
    let mut joined_path = bin.as_os_str().to_os_string();
    if let Some(existing) = previous_path {
        joined_path.push(":");
        joined_path.push(existing);
    }
    std::env::set_var("PATH", joined_path);
    std::env::set_var("CHARIOX_SLICE_DOCKER_PROVISIONER", &missing_provisioner);
    std::env::remove_var("CHARIOX_SLICE_DOCKER_BROKER_SOCKET");
    std::env::remove_var("CHARIOX_SLICE_DOCKER_BROKER_FD");
    std::env::remove_var("CHARIOX_SLICE_DOCKER_BROKER_REQUIRED");

    let create_slice = |name: &str| {
        LocalDaemonRequest::CreateSlice(CreateSliceRequest {
            source_slice_ref: None,
            name: name.into(),
            backend: SliceBackendKind::LocalDocker,
            os: "linux".into(),
            display_mode: SliceDisplayMode::Headless,
            display_backend: SliceDisplayBackend::default(),
            workspace_id: Some(f.workspace.to_string_lossy().into_owned()),
            worktree_id: Some(f.workspace.to_string_lossy().into_owned()),
            workspace_mount: None,
            development: None,
            worker_kernel_ref: None,
            display_url: None,
            provider_auth: Vec::new(),
            from_saved_state: None,
            base: None,
        })
    };

    let person_slice_id = match f
        .person_request(create_slice("r2416-person"))
        .await
        .unwrap()
    {
        LocalDaemonResponse::SliceCreated { slice } => slice.id,
        other => panic!("expected SliceCreated, got {other:?}"),
    };
    let start_err = f
        .person_request(LocalDaemonRequest::StartSlice(SliceRefRequest {
            slice_ref: person_slice_id.clone(),
            interactive: false,
        }))
        .await
        .expect_err("start must fail when provisioner is absent");
    assert!(
        start_err
            .to_string()
            .contains("slice Docker provisioner not found"),
        "{start_err}"
    );
    match f
        .person_request(LocalDaemonRequest::GetSlice(SliceRefRequest {
            slice_ref: person_slice_id.clone(),
            interactive: false,
        }))
        .await
        .unwrap()
    {
        LocalDaemonResponse::Slice { slice } => {
            assert_eq!(slice.status, crate::slice::SliceStatus::Unhealthy);
        }
        other => panic!("expected Slice, got {other:?}"),
    }

    // Person can stop the failed-start slice without the provisioner script.
    match f
        .person_request(LocalDaemonRequest::StopSlice(SliceRefRequest {
            slice_ref: person_slice_id.clone(),
            interactive: false,
        }))
        .await
        .expect("stop should succeed without provisioner when nothing exists to stop")
    {
        LocalDaemonResponse::SliceStopped { slice } => {
            assert_eq!(slice.status, crate::slice::SliceStatus::Stopped);
        }
        other => panic!("expected SliceStopped, got {other:?}"),
    }

    // Person can remove the slice without the provisioner script or a confirmation card.
    match f
        .person_request(LocalDaemonRequest::DeleteSlice(SliceRefRequest {
            slice_ref: person_slice_id.clone(),
            interactive: false,
        }))
        .await
        .expect("delete should succeed without provisioner when nothing exists to destroy")
    {
        LocalDaemonResponse::SliceDeleted { slice } => assert_eq!(slice.id, person_slice_id),
        other => panic!("expected SliceDeleted, got {other:?}"),
    }

    // Agent can also remove a failed-start Unhealthy slice directly via `slices` without a confirmation card.
    let agent_slice_id = match f.person_request(create_slice("r2416-agent")).await.unwrap() {
        LocalDaemonResponse::SliceCreated { slice } => slice.id,
        other => panic!("expected SliceCreated, got {other:?}"),
    };
    let _ = f
        .person_request(LocalDaemonRequest::StartSlice(SliceRefRequest {
            slice_ref: agent_slice_id.clone(),
            interactive: false,
        }))
        .await
        .expect_err("start must fail when provisioner is absent");

    let removed = f
        .run(
            "slices",
            serde_json::json!({ "action": "delete", "slice_ref": agent_slice_id }),
        )
        .await
        .expect("agent should remove failed-start slice directly without a confirmation card");
    assert!(removed.ok, "{:?}", removed.payload);
    assert_eq!(
        removed.payload["SliceDeleted"]["slice"]["id"],
        agent_slice_id
    );
    match f
        .person_request(LocalDaemonRequest::ListSlices(ListSlicesRequest))
        .await
        .unwrap()
    {
        LocalDaemonResponse::SlicesListed { slices, .. } => {
            assert!(slices.is_empty(), "both slices must be gone: {slices:?}");
        }
        other => panic!("expected SlicesListed, got {other:?}"),
    }
}

#[tokio::test]
async fn row_2215_and_2518_owner_agent_changes_call_and_talk_live_voice_without_card_while_foreign_callers_stay_refused(
) {
    use crate::voice_capabilities::{LiveVoiceMode, LiveVoiceSettings};

    crate::test_support::isolated_env_test!();
    let f = fixture("live-voice-parity");
    let voice_status = || {
        LocalDaemonRequest::Voice(VoiceRequest {
            command: VoiceCommand::Status,
        })
    };
    let read_pair = |response: LocalDaemonResponse| match response {
        LocalDaemonResponse::Voice {
            result: VoiceResult::Status { status },
        } => (status.live_voice, status.talk_live_voice),
        other => panic!("unexpected voice response: {other:?}"),
    };

    // Owner's agent sets Calls live voice to Standard (off) directly via `voice` command (no card, no question).
    let call_off = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_live_voice", "mode": "off" }),
        )
        .await
        .expect("owner agent may set call live voice");
    assert!(call_off.ok, "{:?}", call_off.payload);

    // Owner's agent sets Talk live voice to Live (auto, gemini/aoede) independently.
    let talk_live = f
        .run(
            "voice",
            serde_json::json!({
                "action": "set_talk_live_voice",
                "mode": "auto",
                "provider": "gemini",
                "voice": "aoede"
            }),
        )
        .await
        .expect("owner agent may set Talk live voice");
    assert!(talk_live.ok, "{:?}", talk_live.payload);

    let (call_choice, talk_choice) = read_pair(f.person_request(voice_status()).await.unwrap());
    assert_eq!(call_choice.mode, LiveVoiceMode::Off);
    assert_eq!(talk_choice.mode, LiveVoiceMode::Auto);
    assert_eq!(talk_choice.provider.as_deref(), Some("gemini"));
    assert_eq!(talk_choice.voice.as_deref(), Some("aoede"));

    // Switching Talk to Standard and back to Live without naming provider/voice keeps the stored provider and voice.
    let talk_off = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_talk_live_voice", "mode": "off" }),
        )
        .await
        .unwrap();
    assert!(talk_off.ok, "{:?}", talk_off.payload);
    let (_, talk_choice) = read_pair(f.person_request(voice_status()).await.unwrap());
    assert_eq!(talk_choice.mode, LiveVoiceMode::Off);
    assert_eq!(talk_choice.provider.as_deref(), Some("gemini"));
    assert_eq!(talk_choice.voice.as_deref(), Some("aoede"));

    let talk_back_live = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_talk_live_voice", "mode": "auto" }),
        )
        .await
        .unwrap();
    assert!(talk_back_live.ok, "{:?}", talk_back_live.payload);
    let (_, talk_choice) = read_pair(f.person_request(voice_status()).await.unwrap());
    assert_eq!(talk_choice.mode, LiveVoiceMode::Auto);
    assert_eq!(talk_choice.provider.as_deref(), Some("gemini"));
    assert_eq!(talk_choice.voice.as_deref(), Some("aoede"));

    // Changing provider without naming a voice drops the old provider's voice id.
    let talk_openai = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_talk_live_voice", "mode": "auto", "provider": "openai" }),
        )
        .await
        .unwrap();
    assert!(talk_openai.ok, "{:?}", talk_openai.payload);
    let (_, talk_choice) = read_pair(f.person_request(voice_status()).await.unwrap());
    assert_eq!(talk_choice.provider.as_deref(), Some("openai"));
    assert_eq!(talk_choice.voice, None);

    // Explicit `null` clears voice or provider when asked.
    let talk_marin = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_talk_live_voice", "mode": "auto", "voice": "marin" }),
        )
        .await
        .unwrap();
    assert!(talk_marin.ok, "{:?}", talk_marin.payload);
    let (_, talk_choice) = read_pair(f.person_request(voice_status()).await.unwrap());
    assert_eq!(talk_choice.provider.as_deref(), Some("openai"));
    assert_eq!(talk_choice.voice.as_deref(), Some("marin"));

    let talk_clear_voice = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_talk_live_voice", "mode": "auto", "voice": null }),
        )
        .await
        .unwrap();
    assert!(talk_clear_voice.ok, "{:?}", talk_clear_voice.payload);
    let (_, talk_choice) = read_pair(f.person_request(voice_status()).await.unwrap());
    assert_eq!(talk_choice.provider.as_deref(), Some("openai"));
    assert_eq!(talk_choice.voice, None);

    let talk_clear_provider = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_talk_live_voice", "mode": "off", "provider": null }),
        )
        .await
        .unwrap();
    assert!(talk_clear_provider.ok, "{:?}", talk_clear_provider.payload);

    // Calls live voice preserves chosen provider/voice across mode flips too, independently of Talk.
    let call_live = f
        .run(
            "voice",
            serde_json::json!({
                "action": "set_live_voice",
                "mode": "auto",
                "provider": "openai",
                "voice": "marin"
            }),
        )
        .await
        .unwrap();
    assert!(call_live.ok, "{:?}", call_live.payload);
    let call_off_keep = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_live_voice", "mode": "off" }),
        )
        .await
        .unwrap();
    assert!(call_off_keep.ok, "{:?}", call_off_keep.payload);
    let call_live_again = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_live_voice", "mode": "auto" }),
        )
        .await
        .unwrap();
    assert!(call_live_again.ok, "{:?}", call_live_again.payload);

    let (call_choice, talk_choice) = read_pair(f.person_request(voice_status()).await.unwrap());
    assert_eq!(call_choice.mode, LiveVoiceMode::Auto);
    assert_eq!(call_choice.provider.as_deref(), Some("openai"));
    assert_eq!(call_choice.voice.as_deref(), Some("marin"));
    assert_eq!(talk_choice.mode, LiveVoiceMode::Off);
    assert_eq!(talk_choice.provider, None);
    assert_eq!(talk_choice.voice, None);

    // Non-owner / foreign callers remain refused for both SetLiveVoice and SetTalkLiveVoice.
    for user_id in [Some("another-account"), None] {
        for command in [
            VoiceCommand::SetLiveVoice {
                live_voice: LiveVoiceSettings {
                    mode: LiveVoiceMode::Off,
                    provider: None,
                    voice: None,
                },
            },
            VoiceCommand::SetTalkLiveVoice {
                live_voice: LiveVoiceSettings {
                    mode: LiveVoiceMode::Auto,
                    provider: Some("openai".into()),
                    voice: None,
                },
            },
        ] {
            let request = LocalDaemonRequest::Voice(VoiceRequest { command });
            let mut cmd =
                KernelCommand::from_local_request("foreign-live-voice-probe", None, None, &request);
            let mut caller = KernelCaller::for_source(&KernelCommandSource::LocalCli)
                .with_connection_class(crate::local::KernelConnectionClass::KernelAgent);
            caller.caller_id = "agent-cli:foreign-run".into();
            caller.user_id = user_id.map(str::to_owned);
            cmd.caller = caller;
            let refused = f.router.dispatch(cmd, request).await.unwrap_err();
            assert!(
                matches!(refused, DaemonError::UserDomainRefused { .. }),
                "{user_id:?}: {refused:?}"
            );
        }
    }
    let (after_call, after_talk) = read_pair(f.person_request(voice_status()).await.unwrap());
    assert_eq!(after_call, call_choice);
    assert_eq!(after_talk, talk_choice);
}

/// The live voice runs on the person's account with a service. In a turn a guest wrote in, the
/// owner's agent does not choose it; in the owner's turn it does.
#[tokio::test]
async fn a_guests_words_do_not_choose_the_live_voice_and_the_owners_do() {
    crate::test_support::isolated_env_test!();
    let f = fixture("live-voice-guest");
    let attach = super::attach_request(&f.session_id, "live-voice-client");
    let mut command = KernelCommand::from_local_request("attach-live-voice", None, None, &attach);
    command.caller = f
        .router
        .local_terminal_caller(KernelCommandSource::LocalIpc, "owner-terminal")
        .await;
    let LocalDaemonResponse::SessionAttached { attachment } =
        f.router.dispatch(command, attach).await.unwrap()
    else {
        panic!("expected SessionAttached");
    };
    let turn = crate::session::PromptQueueItem::new(
        "live-voice-turn",
        attachment.id(),
        &f.agent_id,
        "Change the voice.",
        crate::session::PromptStatus::Queued,
    );
    f.router
        .app
        .lock()
        .await
        .prompt_owner_submit_prepared_prompt(&f.session_id, turn, false)
        .unwrap();
    let choose = |action: &str, provider: &str| {
        serde_json::json!({
            "action": action, "mode": "auto", "provider": provider, "voice": null
        })
    };
    let chosen = || async {
        let status = LocalDaemonRequest::Voice(VoiceRequest {
            command: VoiceCommand::Status,
        });
        match f.person_request(status).await.unwrap() {
            LocalDaemonResponse::Voice {
                result: VoiceResult::Status { status },
            } => (
                status.live_voice.provider.clone(),
                status.talk_live_voice.provider.clone(),
            ),
            other => panic!("unexpected voice response: {other:?}"),
        }
    };
    let actions = ["set_live_voice", "set_talk_live_voice"];

    for action in actions {
        f.run("voice", choose(action, "gemini")).await.unwrap();
    }
    let owners = (Some("gemini".to_string()), Some("gemini".to_string()));
    assert_eq!(chosen().await, owners);

    f.router
        .runtime_state()
        .note_someone_writes(
            &f.session_id,
            &f.agent_id,
            Ok((crate::session::PromptWriter::Guest, None)),
        )
        .expect("the turn runs");
    for action in actions {
        let answer = f.run("voice", choose(action, "openai")).await;
        assert!(answer.is_err(), "{action}: {answer:?}");
    }
    assert_eq!(chosen().await, owners);
    // What v0.1.2 let the agent do stays.
    f.run("voice", serde_json::json!({ "action": "get" }))
        .await
        .unwrap();
}

#[tokio::test]
async fn row3142_voice_set_service_changes_spoken_voice_only_while_dictation_target_stays_open() {
    crate::test_support::isolated_env_test!();
    let f = fixture("voice-r3142");

    // Choosing a service for spoken voice (default target or target: "voice") must NEVER change dictation.
    let set_voice = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_service", "service": "openai" }),
        )
        .await
        .unwrap();
    assert!(set_voice.ok, "{:?}", set_voice.payload);
    assert!(set_voice.payload.get("dictation").is_none());
    assert!(set_voice.payload["voice"]["Voice"]["result"]["status"].is_object());

    match f
        .person_request(LocalDaemonRequest::Dictation(DictationRequest {
            command: DictationCommand::Status,
        }))
        .await
        .unwrap()
    {
        LocalDaemonResponse::Dictation {
            result: DictationResult::Status { status },
        } => {
            assert!(!status.configured, "dictation must remain untouched");
            assert_eq!(status.service, DictationProvider::Local);
        }
        other => panic!("unexpected dictation response: {other:?}"),
    }
    match f
        .person_request(LocalDaemonRequest::Voice(VoiceRequest {
            command: VoiceCommand::Status,
        }))
        .await
        .unwrap()
    {
        LocalDaemonResponse::Voice {
            result: VoiceResult::Status { status },
        } => {
            assert!(status.configured);
            assert_eq!(status.service, VoiceProvider::Openai);
        }
        other => panic!("unexpected voice response: {other:?}"),
    }

    // Explicit target: "dictation" stays open for agents when the person asks for it.
    let set_dict = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_service", "service": "openai", "target": "dictation" }),
        )
        .await
        .unwrap();
    assert!(set_dict.ok, "{:?}", set_dict.payload);
    match f
        .person_request(LocalDaemonRequest::Dictation(DictationRequest {
            command: DictationCommand::Status,
        }))
        .await
        .unwrap()
    {
        LocalDaemonResponse::Dictation {
            result: DictationResult::Status { status },
        } => {
            assert!(status.configured);
            assert_eq!(status.service, DictationProvider::Openai);
        }
        other => panic!("unexpected dictation response: {other:?}"),
    }

    // Clearing spoken voice service without target must leave dictation intact.
    let clear_voice = f
        .run("voice", serde_json::json!({ "action": "clear_service" }))
        .await
        .unwrap();
    assert!(clear_voice.ok, "{:?}", clear_voice.payload);
    match f
        .person_request(LocalDaemonRequest::Dictation(DictationRequest {
            command: DictationCommand::Status,
        }))
        .await
        .unwrap()
    {
        LocalDaemonResponse::Dictation {
            result: DictationResult::Status { status },
        } => {
            assert!(status.configured);
            assert_eq!(status.service, DictationProvider::Openai);
        }
        other => panic!("unexpected dictation response: {other:?}"),
    }
    match f
        .person_request(LocalDaemonRequest::Voice(VoiceRequest {
            command: VoiceCommand::Status,
        }))
        .await
        .unwrap()
    {
        LocalDaemonResponse::Voice {
            result: VoiceResult::Status { status },
        } => assert!(!status.configured),
        other => panic!("unexpected voice response: {other:?}"),
    }
}

#[tokio::test]
async fn row_3142_talk_choice_never_marks_dictation_and_explicit_dictation_records_origin() {
    crate::test_support::isolated_env_test!();
    let f = fixture("r3142-origin");

    // Choosing OpenAI for Voice/Talk (default target) NEVER changes dictation or sets an origin.
    let set_talk = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_service", "service": "openai" }),
        )
        .await
        .unwrap();
    assert!(set_talk.ok, "{:?}", set_talk.payload);
    match f
        .person_request(LocalDaemonRequest::Dictation(DictationRequest {
            command: DictationCommand::Status,
        }))
        .await
        .unwrap()
    {
        LocalDaemonResponse::Dictation {
            result: DictationResult::Status { status },
        } => {
            assert_eq!(status.service, DictationProvider::Local);
            assert!(status.service_origin.is_none());
        }
        other => panic!("unexpected dictation response: {other:?}"),
    }

    // Explicitly naming target="dictation" via agent stamps `service_origin.by == Agent`.
    let set_dict = f
        .run(
            "voice",
            serde_json::json!({ "action": "set_service", "service": "openai", "target": "dictation" }),
        )
        .await
        .unwrap();
    assert!(set_dict.ok, "{:?}", set_dict.payload);
    match f
        .person_request(LocalDaemonRequest::Dictation(DictationRequest {
            command: DictationCommand::Status,
        }))
        .await
        .unwrap()
    {
        LocalDaemonResponse::Dictation {
            result: DictationResult::Status { status },
        } => {
            assert_eq!(status.service, DictationProvider::Openai);
            assert_eq!(
                status.service_origin.as_ref().map(|o| o.by),
                Some(crate::local::DictationServiceOriginKind::Agent)
            );
        }
        other => panic!("unexpected dictation response: {other:?}"),
    }
}

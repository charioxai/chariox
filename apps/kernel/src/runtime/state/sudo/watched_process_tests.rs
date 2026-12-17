//! MP-08 / MP-09 / MP-10 / MP-11: sudo never changes execution or write mode.
use super::tests::{fixture_with_options, running};

#[tokio::test]
async fn sudo_operations_watched_commands_keep_plan_and_write_fences() {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    use crate::provider::{AgentExecutionMode, AgentPermissionLevel};
    let mut failures = Vec::new();
    for (mode, write_access) in [
        (
            AgentExecutionMode::Plan,
            crate::provider::ProviderWriteAccessMode::Unrestricted,
        ),
        (
            AgentExecutionMode::Build,
            crate::provider::ProviderWriteAccessMode::WorkspaceLiveSyncManaged,
        ),
        (
            AgentExecutionMode::Build,
            crate::provider::ProviderWriteAccessMode::WorkspaceLiveSyncTracked,
        ),
    ] {
        let f = fixture_with_options(None, true);
        let turn = running(&f);
        let mut snapshot = serde_json::to_value(&f.run).unwrap();
        snapshot["write_access_mode"] = serde_json::to_value(write_access).unwrap();
        let run: crate::provider::RuntimeProviderRun = serde_json::from_value(snapshot).unwrap();
        f.app.lock().await.providers_mut().insert_run_for_test(run);
        f.state
            .owned
            .provider_store
            .update_run_execution_config(f.run.id(), mode, AgentPermissionLevel::Required)
            .unwrap();
        let Outcome::Task(task) = f
            .state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: turn.owner_user_id.clone(),
                room: turn.session_id.clone(),
                agent: turn.agent_id.clone(),
                prompt: turn.prompt_id.clone().unwrap(),
                run: Some(f.run.id().into()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap()
        else {
            panic!("task missing")
        };
        let result = f
            .router
            .dispatch_authenticated_runtime_tool_call(
                "sudo-fixture-bearer",
                "chariox.events.process",
                serde_json::json!({"work_id":task.task_id, "origin_prompt_id":turn.prompt_id,
                "label":"restricted run must not execute", "argv":["/bin/echo","must-not-run"],
                "match_text":"must-not-run"}),
            )
            .await;
        f.state.owned.agent_wakes.processes.shutdown();
        match result {
            Ok(_) => failures.push(format!("{mode:?}/{write_access:?}")),
            Err(error) => {
                let text = error.to_string();
                assert!(
                    text.contains("This Room cannot run this command")
                        && text.contains("Build access")
                        && !text.contains("watched processes")
                        && !text.contains("unrestricted build run"),
                    "unexpected refusal for {mode:?}/{write_access:?}: {text}"
                );
            }
        }
    }
    assert!(failures.is_empty(), "sudo bypassed fences: {failures:?}");
}

#[tokio::test]
async fn watched_process_rechecks_modes_after_owner_approval() {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    use crate::provider::{AgentExecutionMode, AgentPermissionLevel, ProviderWriteAccessMode};
    let mut failures = Vec::new();
    for (mode, write_access) in [
        (
            AgentExecutionMode::Plan,
            ProviderWriteAccessMode::Unrestricted,
        ),
        (
            AgentExecutionMode::Build,
            ProviderWriteAccessMode::WorkspaceLiveSyncManaged,
        ),
        (
            AgentExecutionMode::Build,
            ProviderWriteAccessMode::WorkspaceLiveSyncTracked,
        ),
    ] {
        let f = super::tests::fixture_with_run_profile(None, true, "claude", "claude");
        let turn = running(&f);
        // A native TUI can change its mode after launch: it asks even at Full access.
        let mut native = serde_json::to_value(&f.run).unwrap();
        native["client_interface"] = serde_json::json!("native_tui");
        f.app
            .lock()
            .await
            .providers_mut()
            .insert_run_for_test(serde_json::from_value(native).unwrap());
        f.state.owned.sudo_turns.lock().unwrap().clear();
        f.state
            .owned
            .provider_store
            .update_run_execution_config(
                f.run.id(),
                AgentExecutionMode::Build,
                AgentPermissionLevel::Yolo,
            )
            .unwrap();
        let Outcome::Task(task) = f
            .state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: turn.owner_user_id.clone(),
                room: turn.session_id.clone(),
                agent: turn.agent_id.clone(),
                prompt: turn.prompt_id.clone().unwrap(),
                run: Some(f.run.id().into()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap()
        else {
            panic!("task missing")
        };
        let request = serde_json::json!({"work_id":task.task_id, "origin_prompt_id":turn.prompt_id,
            "label":"mode changes while command approval is open", "argv":["/bin/true"]});
        let (result, ()) = tokio::join!(
            f.router.dispatch_authenticated_runtime_tool_call(
                "sudo-fixture-bearer",
                "chariox.events.process",
                request
            ),
            async {
                let interaction = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    loop {
                        if let Some(interaction) = f
                            .state
                            .owned
                            .session_snapshot(&turn.session_id)
                            .unwrap()
                            .active_interactions()
                            .iter()
                            .find(|interaction| interaction.id().starts_with("watched-process-"))
                            .cloned()
                        {
                            break interaction;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                })
                .await
                .expect("native watched command must ask for owner approval");
                let mut snapshot = serde_json::to_value(&f.run).unwrap();
                snapshot["write_access_mode"] = serde_json::to_value(write_access).unwrap();
                snapshot["client_interface"] = serde_json::json!("native_tui");
                f.app
                    .lock()
                    .await
                    .providers_mut()
                    .insert_run_for_test(serde_json::from_value(snapshot).unwrap());
                f.state
                    .owned
                    .provider_store
                    .update_run_execution_config(f.run.id(), mode, AgentPermissionLevel::Yolo)
                    .unwrap();
                f.state
                    .resolve_runtime_interaction(
                        &turn.session_id,
                        interaction.id(),
                        "allow_once",
                        None,
                    )
                    .await
                    .unwrap();
            }
        );
        f.state.owned.agent_wakes.processes.shutdown();
        match result {
            Ok(_) => failures.push(format!("{mode:?}/{write_access:?}")),
            Err(error) => {
                let text = error.to_string();
                assert!(
                    text.contains("This Room cannot run this command")
                        && text.contains("Build access")
                        && !text.contains("watched processes")
                        && !text.contains("unrestricted build run"),
                    "unexpected refusal for {mode:?}/{write_access:?}: {text}"
                );
            }
        }
    }
    assert!(
        failures.is_empty(),
        "stale approval bypassed current run fences: {failures:?}"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod vault_watched_process_tests {
    use super::super::tests::{fixture_with_options, running, Fixture};
    use super::super::vault_tests::unlock;
    use crate::config::{VaultUseBinding, VaultUseTarget, VaultValueKind};
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    use crate::local::{
        KernelConnectionClass, LocalDaemonRequest, LocalDaemonResponse, OwnerVaultRequest,
        OwnerVaultResult, VaultPassphrase,
    };
    use crate::provider::{AgentExecutionMode, AgentPermissionLevel};
    use serde_json::json;

    const GH_SECRET: &str = "ghp_Row607WatchedSecretToken918273";
    const STDIN_SECRET: &str = "stdin-Row607WatchedSecretPass445566";
    const ORIGIN: &str = "https://api.github.com";

    fn watch_fixture() -> Fixture {
        let f = fixture_with_options(None, true);
        f.state
            .owned
            .provider_store
            .update_run_execution_config(
                f.run.id(),
                AgentExecutionMode::Build,
                AgentPermissionLevel::Yolo,
            )
            .unwrap();
        f
    }

    async fn owner_create(
        f: &Fixture,
        name: &str,
        kind: &str,
        target: VaultUseTarget,
        value: &str,
    ) -> String {
        let request = LocalDaemonRequest::OwnerVault(OwnerVaultRequest::Create {
            name: name.into(),
            kind: kind.into(),
            use_binding: VaultUseBinding {
                target,
                value_kind: VaultValueKind::Secret,
                extra_targets: Vec::new(),
            },
            value: VaultPassphrase::new(value),
        });
        let mut command = crate::runtime::command::KernelCommand::from_local_request(
            "row607-owner",
            None,
            None,
            &request,
        );
        command.caller.connection_class = Some(KernelConnectionClass::Terminal);
        let LocalDaemonResponse::OwnerVault {
            result: OwnerVaultResult::Saved { id },
        } = f.router.dispatch(command, request).await.unwrap()
        else {
            panic!("owner vault create failed");
        };
        id
    }

    fn begin_task(
        f: &Fixture,
    ) -> (
        crate::durable_state::agent_lifecycle::AgentTaskExecution,
        String,
    ) {
        let turn = running(f);
        let prompt = turn.prompt_id.clone().unwrap();
        let Outcome::Task(task) = f
            .state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: turn.owner_user_id.clone(),
                room: turn.session_id.clone(),
                agent: turn.agent_id.clone(),
                prompt: prompt.clone(),
                run: Some(f.run.id().into()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap()
        else {
            panic!("task missing")
        };
        (task, prompt)
    }

    async fn wait_for_wake_exit(
        f: &Fixture,
        wake_id: &str,
    ) -> crate::durable_state::agent_lifecycle::AgentWake {
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                if let Some(wake) = f
                    .state
                    .owned
                    .durable_state_store
                    .agent_wake(wake_id)
                    .unwrap()
                {
                    if wake.state == "exited" {
                        break wake;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("watched process should exit and settle its wake")
    }

    #[tokio::test]
    async fn watched_process_with_vault_env_and_stdin_fires_wakes_and_masks_output() {
        crate::test_support::isolated_env_test!();
        let f = watch_fixture();
        unlock(&f);
        let (task, prompt) = begin_task(&f);
        let env_id = owner_create(
            &f,
            "GitHub CI token",
            "Command secret",
            VaultUseTarget::CommandEnvironment {
                name: "GH_TOKEN".into(),
                origin: ORIGIN.into(),
            },
            GH_SECRET,
        )
        .await;
        let stdin_id = owner_create(
            &f,
            "GitHub CI stdin",
            "Command secret",
            VaultUseTarget::CommandStdin {
                origin: ORIGIN.into(),
            },
            STDIN_SECRET,
        )
        .await;
        let ws = f.run.working_directory().unwrap().to_path_buf();
        let script = "IFS= read -r s; \
             printf '%s' \"$GH_TOKEN\" > seen-env.txt; \
             printf '%s' \"$s\" > seen-stdin.txt; \
             printf 'env=%s\\n' \"$GH_TOKEN\"; \
             printf 'stdin=%s\\n' \"$s\" >&2; \
             printf 'ci-run-finished env=%s\\n' \"$GH_TOKEN\"";
        let reply = f
            .router
            .dispatch_authenticated_runtime_tool_call(
                "sudo-fixture-bearer",
                "chariox.events.process",
                json!({
                    "work_id": task.task_id,
                    "origin_prompt_id": prompt,
                    "label": "watch private CI run",
                    "argv": ["/bin/sh", "-c", script],
                    "match_text": "ci-run-finished",
                    "origin": ORIGIN,
                    "env": {"GH_TOKEN": "GitHub CI token"},
                    "stdin": stdin_id,
                }),
            )
            .await
            .unwrap();
        let wake_id = reply.payload["wake_id"].as_str().unwrap().to_owned();
        let wake = wait_for_wake_exit(&f, &wake_id).await;
        assert_eq!(wake.exit_code, Some(0), "command must exit cleanly");
        assert_eq!(
            std::fs::read_to_string(ws.join("seen-env.txt")).unwrap(),
            GH_SECRET,
            "child must receive real GH_TOKEN value"
        );
        assert_eq!(
            std::fs::read_to_string(ws.join("seen-stdin.txt")).unwrap(),
            STDIN_SECRET,
            "child must receive real stdin value"
        );
        assert!(wake.matched_at_ms.is_some(), "match_text wake must fire");

        let env_mask = format!("[vault:{env_id}]");
        let stdin_mask = format!("[vault:{stdin_id}]");
        let wake_json = serde_json::to_string(&wake).unwrap();
        assert!(!wake_json.contains(GH_SECRET) && !wake_json.contains(STDIN_SECRET));
        assert_eq!(
            wake.detail["vault"],
            json!({"origin": ORIGIN, "env": [["GH_TOKEN", env_id]], "stdin": stdin_id})
        );

        let inbox = f
            .state
            .owned
            .durable_state_store
            .agent_inbox(&task.room_id, &task.agent_id, 0)
            .unwrap();
        let inbox_json = serde_json::to_string(&inbox).unwrap();
        assert!(!inbox_json.contains(GH_SECRET) && !inbox_json.contains(STDIN_SECRET));
        assert!(
            inbox_json.contains(&env_mask),
            "expected env mask in inbox: {inbox_json}"
        );
        assert!(
            inbox_json.contains(&stdin_mask),
            "expected stdin mask in inbox: {inbox_json}"
        );

        let session_json =
            serde_json::to_string(&f.state.owned.session_snapshot(&task.room_id).unwrap()).unwrap();
        assert!(!session_json.contains(GH_SECRET) && !session_json.contains(STDIN_SECRET));

        let secret_svc = f.state.home_runtime_secret_service().unwrap();
        for id in [&env_id, &stdin_id] {
            let events = secret_svc.vault_activity(id).unwrap();
            assert!(
                events.iter().any(|row| row.event.contains("Used at")),
                "Vault Activity missing use record for {id}: {events:?}"
            );
            assert!(!events
                .iter()
                .any(|row| row.event.contains(GH_SECRET) || row.event.contains(STDIN_SECRET)));
        }
        f.state.owned.agent_wakes.processes.shutdown();
        f.state.shutdown_cleanup().await.unwrap();
    }

    #[tokio::test]
    async fn watched_process_vault_validation_binding_and_dedupe() {
        crate::test_support::isolated_env_test!();
        let f = watch_fixture();
        unlock(&f);
        let (task, prompt) = begin_task(&f);
        let env_id = owner_create(
            &f,
            "Token A",
            "Command secret",
            VaultUseTarget::CommandEnvironment {
                name: "GH_TOKEN".into(),
                origin: ORIGIN.into(),
            },
            GH_SECRET,
        )
        .await;
        let other_id = owner_create(
            &f,
            "Token B",
            "Command secret",
            VaultUseTarget::CommandEnvironment {
                name: "GH_TOKEN".into(),
                origin: ORIGIN.into(),
            },
            "ghp_Row607OtherSecretToken123456",
        )
        .await;
        let password_id = owner_create(
            &f,
            "Site pass",
            "Password",
            VaultUseTarget::site(ORIGIN).unwrap(),
            "browser-only-secret",
        )
        .await;

        let call_process = |extra: serde_json::Value| {
            let mut body = json!({
                "work_id": task.task_id,
                "origin_prompt_id": prompt,
                "label": "vault check",
            });
            for (k, v) in extra.as_object().unwrap() {
                body[k] = v.clone();
            }
            f.router.dispatch_authenticated_runtime_tool_call(
                "sudo-fixture-bearer",
                "chariox.events.process",
                body,
            )
        };

        // pid + Vault args refused
        let err =
            call_process(json!({"pid": 99999, "origin": ORIGIN, "env": {"GH_TOKEN": env_id}}))
                .await
                .unwrap_err()
                .to_string();
        assert!(err.contains("require argv, not pid"), "{err}");

        // env without origin refused
        let err = call_process(json!({"argv": ["/bin/true"], "env": {"GH_TOKEN": env_id}}))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("origin is required"), "{err}");

        // origin without env/stdin refused
        let err = call_process(json!({"argv": ["/bin/true"], "origin": ORIGIN}))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("at least one credential"), "{err}");

        // wrong origin refused
        let err = call_process(json!({
            "argv": ["/bin/true"],
            "origin": "https://other.example",
            "env": {"GH_TOKEN": env_id}
        }))
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("different use"), "{err}");

        // wrong env var name refused
        let err = call_process(json!({
            "argv": ["/bin/true"],
            "origin": ORIGIN,
            "env": {"OTHER_TOKEN": env_id}
        }))
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("different use"), "{err}");

        // Password kind refused for command env
        let err = call_process(json!({
            "argv": ["/bin/true"],
            "origin": ORIGIN,
            "env": {"GH_TOKEN": password_id}
        }))
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("Command secret"), "{err}");

        // Dedupe matches same Vault handles (id or unique description), but not a different handle
        let first = call_process(json!({
            "label": "sleep watch",
            "argv": ["/bin/sleep", "30"],
            "origin": ORIGIN,
            "env": {"GH_TOKEN": "Token A"}
        }))
        .await
        .unwrap();
        let dup = call_process(json!({
            "label": "sleep watch",
            "argv": ["/bin/sleep", "30"],
            "origin": ORIGIN,
            "env": {"GH_TOKEN": env_id}
        }))
        .await
        .unwrap();
        assert_eq!(dup.payload["already_watching"], json!(true));
        assert_eq!(dup.payload["wake_id"], first.payload["wake_id"]);

        let distinct = call_process(json!({
            "label": "sleep watch",
            "argv": ["/bin/sleep", "30"],
            "origin": ORIGIN,
            "env": {"GH_TOKEN": other_id}
        }))
        .await
        .unwrap();
        assert!(distinct.payload.get("already_watching").is_none());
        assert_ne!(distinct.payload["wake_id"], first.payload["wake_id"]);

        // Hot-reload handover must hold zero secret bytes and flag vault_output_withheld
        let transfers = f.state.owned.agent_wakes.processes.hand_over();
        assert_eq!(transfers.len(), 2);
        for transfer in &transfers {
            let handover_json = serde_json::to_string(&transfer.handover).unwrap();
            assert!(!handover_json.contains(GH_SECRET));
            assert!(!handover_json.contains("ghp_Row607OtherSecretToken123456"));
            assert!(
                handover_json.contains("\"vault_output_withheld\":true"),
                "{handover_json}"
            );
        }
        drop(transfers);

        f.state.owned.agent_wakes.processes.shutdown();
        f.state.shutdown_cleanup().await.unwrap();
    }

    #[tokio::test]
    async fn watched_process_with_locked_vault_waits_for_owner_unlock_and_resumes() {
        crate::test_support::isolated_env_test!();
        let f = watch_fixture();
        unlock(&f);
        let (task, prompt) = begin_task(&f);
        let env_id = owner_create(
            &f,
            "Locked CI token",
            "Command secret",
            VaultUseTarget::CommandEnvironment {
                name: "GH_TOKEN".into(),
                origin: ORIGIN.into(),
            },
            GH_SECRET,
        )
        .await;
        // Lock the Vault so events.process must request an owner unlock card and resume.
        crate::secret::lock_chariox_encrypted_vault(super::super::vault_tests::vault_path(&f))
            .unwrap();
        let call = f.router.dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox.events.process",
            json!({
                "work_id": task.task_id,
                "origin_prompt_id": prompt,
                "label": "unlock resume watch",
                "argv": ["/bin/sh", "-c", "printf 'resumed=%s\\n' \"$GH_TOKEN\""],
                "origin": ORIGIN,
                "env": {"GH_TOKEN": env_id},
            }),
        );
        let (reply, ()) = tokio::join!(call, async {
            let _card = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    if let Some(interaction) = f
                        .state
                        .owned
                        .session_snapshot(&task.room_id)
                        .unwrap()
                        .active_interactions()
                        .iter()
                        .find(|card| card.id().starts_with("vault-unlock-"))
                        .cloned()
                    {
                        break interaction;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("locked Vault must raise a vault-unlock card");
            let request = LocalDaemonRequest::UnlockCredentialVault(
                crate::local::UnlockCredentialVaultRequest {
                    passphrase: VaultPassphrase::new(super::super::tests::PASSKEY),
                    duration: crate::local::VaultUnlockDuration::Minutes { minutes: 15 },
                    surface: crate::local::VaultUnlockSurface::VaultWindow,
                },
            );
            let mut command = crate::runtime::command::KernelCommand::from_local_request(
                "row607-unlock",
                None,
                None,
                &request,
            );
            command.caller.connection_class = Some(KernelConnectionClass::Terminal);
            f.router.dispatch(command, request).await.unwrap();
        });
        let reply = reply.expect("watched process should resume after owner unlocks Vault");
        let wake_id = reply.payload["wake_id"].as_str().unwrap().to_owned();
        let wake = wait_for_wake_exit(&f, &wake_id).await;
        assert_eq!(wake.exit_code, Some(0));
        let inbox = f
            .state
            .owned
            .durable_state_store
            .agent_inbox(&task.room_id, &task.agent_id, 0)
            .unwrap();
        let inbox_json = serde_json::to_string(&inbox).unwrap();
        assert!(!inbox_json.contains(GH_SECRET));
        assert!(
            inbox_json.contains(&format!("resumed=[vault:{env_id}]")),
            "{inbox_json}"
        );
        f.state.owned.agent_wakes.processes.shutdown();
        f.state.shutdown_cleanup().await.unwrap();
    }
}

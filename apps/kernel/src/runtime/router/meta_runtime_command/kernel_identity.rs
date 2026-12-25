use super::*;

impl CommandRouter {
    pub(super) async fn kernel_identity_command(
        &self,
        provider_run: Option<&crate::provider::RuntimeProviderRun>,
        session: &crate::session::RuntimeSession,
        caller: &crate::agent::AgentInstance,
        command: &str,
        tokens: &[String],
    ) -> Option<RuntimeToolResult> {
        if tokens.first().is_none_or(|word| word != "kernel") {
            return None;
        }
        let failure = |message| {
            result::meta_command_failure_result(
                command,
                crate::runtime::room_tool_admission::denied(message),
            )
        };
        let account_request = match tokens {
            [_, verb] if verb == "list-account" => {
                Some(crate::local::AccountKernelsRequest::List {})
            }
            [_, verb, target_id] if verb == "unlink" => {
                Some(crate::local::AccountKernelsRequest::Unlink {
                    target_id: target_id.clone(),
                })
            }
            [_, verb, target_id] if verb == "undo-unlink" => {
                Some(crate::local::AccountKernelsRequest::UndoUnlink {
                    target_id: target_id.clone(),
                })
            }
            _ => None,
        };
        if let Some(account_request) = account_request {
            if self.runtime_state.drives_as_room_guest(session, caller) {
                return Some(failure(
                    "Use an agent with the owner's kernel access to manage linked kernels",
                ));
            }
            let request = LocalDaemonRequest::CloudAccountKernels(account_request);
            let command_context = request::meta_kernel_command(provider_run, caller, &request);
            return Some(
                match Box::pin(self.dispatch(command_context, request)).await {
                    Ok(response) => result::meta_command_success_result(
                        command,
                        &response,
                        session,
                        caller,
                        self.runtime_state.room_agent_tools_enabled(),
                    ),
                    Err(error) => result::meta_command_failure_result(command, error),
                },
            );
        }
        let listing = match tokens {
            [_, verb] if verb == "status" => false,
            [_, verb] if verb == "list-local" => true,
            _ => return Some(failure("use kernel status, kernel list-local, kernel list-account, kernel unlink <target-id>, or kernel undo-unlink <target-id>")),
        };
        if provider_run.is_none() {
            return Some(failure(
                "run this command from an agent on its Room's kernel",
            ));
        }
        if !self
            .runtime_state
            .acts_for_kernel_owner(session.owner_user_id())
            || self.runtime_state.drives_as_room_guest(session, caller)
        {
            return Some(failure(
                "only an agent acting for the kernel owner can read this status",
            ));
        }
        let relay = self.transport_relay_status_snapshot().await;
        let current = self.kernel_identity(&relay);
        let response = if listing {
            match crate::runtime_transport::machine_kernel_presence::list_response(current) {
                Ok(response) => response,
                Err(error) => {
                    return Some(result::meta_command_failure_result(
                        command,
                        result::meta_command_error(format!(
                            "could not read local kernel presence: {error}"
                        )),
                    ));
                }
            }
        } else {
            let mut response = current.response();
            if let Some(object) = response.as_object_mut() {
                object.insert(
                    "cpu".into(),
                    serde_json::to_value(crate::runtime::cpu_attribution::snapshot())
                        .expect("cpu attribution snapshot should serialize"),
                );
            }
            response
        };
        Some(RuntimeToolResult {
            ok: true,
            payload: serde_json::json!({"command": command, "response": response}),
        })
    }
}

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
mod tests {
    use crate::local::test_support::LocalRouterTestHarness;
    use crate::local::{LocalDaemonRequest, LocalDaemonResponse};

    #[test]
    fn kernel_status_command_exposes_cpu_attribution_for_owner_agent() {
        let mut config = crate::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let harness = LocalRouterTestHarness::with_config(config);
        let LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } = harness
            .dispatch(LocalDaemonRequest::CreateSession(
                harness.fixture_session_request("kernel-status-cpu"),
            ))
            .expect("create session should succeed")
        else {
            panic!("expected SessionCreated");
        };
        harness.launch_workflow_test_provider(session.id(), agent.id());
        let auth = harness.with_app(|app| {
            app.providers()
                .get_run_for_agent(session.id(), agent.id())
                .expect("provider run should exist")
                .runtime_mcp_auth_token()
                .expect("provider run should carry runtime mcp auth token")
                .to_string()
        });

        harness.pump_transport_runtime();

        let result = harness
            .dispatch_runtime_tool(
                &auth,
                "chariox.room.run_command",
                serde_json::json!({"command": "kernel status"}),
            )
            .expect("kernel status command should succeed");
        assert!(
            result.ok,
            "expected ok kernel status result, got {result:?}"
        );

        let cpu = result.payload["response"]
            .get("cpu")
            .and_then(serde_json::Value::as_object)
            .expect("kernel status response must include cpu attribution");
        let subsystems = cpu
            .get("subsystems")
            .and_then(serde_json::Value::as_array)
            .expect("kernel status cpu must include subsystems");
        let names: Vec<&str> = subsystems
            .iter()
            .filter_map(|entry| entry.get("name").and_then(serde_json::Value::as_str))
            .collect();
        assert_eq!(
            names,
            vec![
                "provider_runs",
                "mcp",
                "history",
                "relay",
                "pollers",
                "durable",
                "other",
            ],
            "kernel status cpu must report all expected subsystems"
        );
        let nonzero = subsystems.iter().any(|entry| {
            entry
                .get("cpu_us")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
                > 0
                || entry
                    .get("cpu_ms")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0)
                    > 0
        });
        assert!(
            nonzero,
            "expected non-zero CPU attribution counter after kernel work: {subsystems:?}"
        );
    }
}

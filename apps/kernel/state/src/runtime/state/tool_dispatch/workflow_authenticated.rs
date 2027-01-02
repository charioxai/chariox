use super::*;

impl KernelRuntimeState {
    pub async fn dispatch_authenticated_workflow_runtime_tool_call(
        &self,
        provider_runs: &[crate::provider::RuntimeProviderRun],
        canonical_tool_name: &str,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let owned = &self.owned;
        let requested_delivery_token = match canonical_tool_name {
            crate::transport::runtime_tools::ACK_WORKFLOW_TURN_TOOL => {
                serde_json::from_value::<crate::transport::runtime_tools::AckWorkflowTurnArgs>(
                    arguments.clone(),
                )
                .ok()
                .map(|args| args.delivery_token)
            }
            crate::transport::runtime_tools::VALIDATE_WORKFLOW_HANDOFF_TOOL => {
                serde_json::from_value::<crate::transport::runtime_tools::ValidateWorkflowHandoffArgs>(
                    arguments.clone(),
                )
                .ok()
                .and_then(|args| args.delivery_token)
            }
            crate::transport::runtime_tools::VALIDATE_AND_SUBMIT_WORKFLOW_RUN_OUTPUT_TOOL
            | crate::transport::runtime_tools::VALIDATE_AND_SUBMIT_INTERMEDIATE_WORKFLOW_RUN_OUTPUT_TOOL => {
                serde_json::from_value::<
                    crate::transport::runtime_tools::ValidateAndSubmitWorkflowRunOutputArgs,
                >(arguments.clone())
                .ok()
                .and_then(|args| args.delivery_token)
            }
            crate::transport::runtime_tools::READ_WORKFLOW_TURN_CONTEXT_TOOL => {
                serde_json::from_value::<
                    crate::transport::runtime_tools::ReadWorkflowTurnContextArgs,
                >(arguments.clone())
                .ok()
                .and_then(|args| args.delivery_token)
            }
            crate::transport::runtime_tools::AGENT_APP_ACTION_TOOL => serde_json::from_value::<
                crate::transport::runtime_tools::AgentAppActionArgs,
            >(arguments.clone())
            .ok()
            .and_then(|args| args.delivery_token),
            _ => None,
        };
        let session_id = provider_runs[0].session_id().to_string();
        let candidate_agent_ids = provider_runs
            .iter()
            .filter_map(|run| run.agent_instance_id().map(str::to_string))
            .collect::<Vec<_>>();
        match owned.resolve_owned_authenticated_workflow_turn(
            &session_id,
            &candidate_agent_ids,
            requested_delivery_token.as_deref(),
        ) {
            Ok((workflow_run_ref, workflow_node_run_id)) => {
                let context = owned.workflow_tool_context(
                    session_id,
                    workflow_run_ref,
                    workflow_node_run_id,
                    requested_delivery_token,
                )?;
                let owned_for_tool = owned.clone();
                let tool_name = canonical_tool_name.to_string();
                let (result, dispatches) = tokio::task::spawn_blocking(move || {
                    owned_for_tool
                        .dispatch_workflow_runtime_tool_call(tool_name, arguments, context)
                })
                .await
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "workflow_runtime_tool_join",
                    message: format!("workflow runtime tool task failed: {error}"),
                })??;
                self.spawn_workflow_prompt_dispatches(dispatches);
                Ok(result)
            }
            Err(local_error) => {
                let provider_run_ids = provider_runs
                    .iter()
                    .map(|run| run.id().to_string())
                    .collect::<Vec<_>>();
                let leased_workflow_context = self
                    .with_app_side_effect(|app| {
                        let runtime = crate::app::RemoteLeaseRuntime::new(app);
                        provider_run_ids.iter().find_map(|provider_run_id| {
                            runtime.leased_workflow_turn_context_for_provider_run(provider_run_id)
                        })
                    })
                    .await;
                let Some(context) = leased_workflow_context else {
                    return Err(local_error);
                };
                let config = self.owned.config_projection.snapshot();
                let response = self
                    .owned
                    .relay_peer_client
                    .send_peer_request(
                        crate::transport::relay_ports::PeerRelayRoute::TemporaryOnly,
                        &config,
                        ClientTarget {
                            daemon_id: Some(context.home_kernel_id.clone()),
                            daemon_alias: None,
                        },
                        RelayPeerRequest::ForwardWorkflowRuntimeTool {
                            context: context.clone(),
                            tool_name: canonical_tool_name.to_string(),
                            arguments: arguments.clone(),
                        },
                        crate::transport::relay_ports::PeerRequestTimeout::ConfigDefault,
                        None,
                    )
                    .await?;
                match response {
                    RelayPeerResponse::WorkflowRuntimeToolHandled { result } => {
                        if leased_workflow_tool_result_should_complete_turn(
                            canonical_tool_name,
                            &result,
                        ) {
                            self.with_app_side_effect(|app| {
                                let mut runtime = crate::app::RemoteLeaseRuntime::new(app);
                                for provider_run_id in &provider_run_ids {
                                    if runtime
                                        .leased_workflow_turn_context_for_provider_run(
                                            provider_run_id,
                                        )
                                        .is_some()
                                    {
                                        let _ = runtime
                                            .complete_leased_workflow_prompt_for_provider_run(
                                                provider_run_id,
                                            )?;
                                        break;
                                    }
                                }
                                Ok(())
                            })
                            .await?;
                        }
                        Ok(result)
                    }
                    other => Err(DaemonError::LocalTransport {
                        operation: "forward leased workflow runtime tool",
                        message: format!("unexpected forwarded workflow tool response: {other:?}"),
                    }),
                }
            }
        }
    }
}

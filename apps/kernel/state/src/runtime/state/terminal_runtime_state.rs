use base64::Engine;

use super::*;

impl KernelRuntimeState {
    pub async fn resize_terminal(
        &self,
        session_id: &str,
        provider_run_id: Option<&str>,
        cols: u16,
        rows: u16,
    ) -> Result<(), DaemonError> {
        self.authorize_current_external_command()?;
        match self.owned.resize_terminal(session_id, provider_run_id)? {
            super::session::ProviderTerminalResizeTarget::None => Ok(()),
            super::session::ProviderTerminalResizeTarget::Local { provider_run_id } => {
                self.with_authorized_app_side_effect(|app| {
                    app.pty_mut().resize(&provider_run_id, cols, rows)
                })
                .await
            }
            super::session::ProviderTerminalResizeTarget::Remote {
                remote_execution,
                worker_provider_run_id,
            } => {
                let mut relay_config = self.owned.config_projection.snapshot();
                if let (Some(relay_url), Some(relay_token)) = (
                    remote_execution.relay_url.clone(),
                    remote_execution.relay_token.clone(),
                ) {
                    relay_config.apply_remote_relay_override(relay_url, relay_token);
                }
                let authorize = || self.authorize_current_external_command();
                let response = self
                    .owned
                    .relay_peer_client
                    .send_peer_request(
                        crate::transport::relay_ports::PeerRelayRoute::TemporaryOnly,
                        &relay_config,
                        ClientTarget {
                            daemon_id: Some(remote_execution.worker_kernel_id),
                            daemon_alias: None,
                        },
                        RelayPeerRequest::ResizeLeasedProviderTerminal {
                            leased_agent_id: remote_execution.leased_agent_id,
                            provider_run_id: worker_provider_run_id.clone(),
                            cols,
                            rows,
                        },
                        crate::transport::relay_ports::PeerRequestTimeout::ConfigDefault,
                        Some(&authorize),
                    )
                    .await?;
                match response {
                    RelayPeerResponse::LeasedProviderTerminalResized {
                        provider_run_id,
                        cols: resized_cols,
                        rows: resized_rows,
                    } if provider_run_id == worker_provider_run_id
                        && resized_cols == cols
                        && resized_rows == rows =>
                    {
                        Ok(())
                    }
                    other => Err(DaemonError::LocalTransport {
                        operation: "resize remote provider terminal",
                        message: format!("unexpected remote terminal resize response: {other:?}"),
                    }),
                }
            }
        }
    }

    pub async fn send_terminal_input(
        &self,
        session_id: &str,
        attachment_id: &str,
        provider_run_id: Option<&str>,
        data_base64: &str,
    ) -> Result<usize, DaemonError> {
        self.authorize_current_external_command()?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data_base64)
            .map_err(|error| DaemonError::LocalTransport {
                operation: "send terminal input",
                message: format!("data_base64 is not valid base64: {error}"),
            })?;
        let byte_count = bytes.len();
        let session_id = session_id.to_string();
        let attachment_id = attachment_id.to_string();
        let provider_run_id = match provider_run_id {
            Some(provider_run_id) => provider_run_id.to_string(),
            None => self
                .owned
                .session_store
                .get_session(&session_id)?
                .active_provider_run_id()
                .ok_or_else(|| DaemonError::NoActiveProviderRun {
                    session_id: session_id.clone(),
                })?
                .to_string(),
        };
        let is_guest_attachment = self
            .owned
            .attachment_store
            .get_attachment(&attachment_id)
            .ok()
            .is_some_and(|att| !self.acts_for_kernel_owner(att.owner_user_id()));
        if is_guest_attachment {
            let target_agent_id = self
                .owned
                .provider_store
                .get_run(&provider_run_id)
                .ok()
                .and_then(|run| run.agent_instance_id().map(str::to_string))
                .or_else(|| {
                    self.owned
                        .provider_run_projection
                        .get(&provider_run_id)
                        .and_then(|run| run.agent_instance_id().map(str::to_string))
                });
            if let Some(agent_id) = target_agent_id {
                let _ = self.note_someone_writes(
                    &session_id,
                    &agent_id,
                    Ok((crate::session::PromptWriter::Guest, None)),
                );
                self.owned
                    .provider_store
                    .write()
                    .set_agent_took_guest_words_since_owner_turn(&session_id, &agent_id, true);
            }
        }
        if self.owned.provider_store.get_run(&provider_run_id).is_err() {
            if let Some(projected_run) = self
                .owned
                .provider_run_projection
                .get(&provider_run_id)
                .filter(|run| run.session_id() == session_id)
            {
                if let Some(agent_id) = projected_run.agent_instance_id() {
                    let agent = self.owned.agent_store.get_agent(agent_id)?;
                    if let Some(remote_execution) = agent.remote_execution().cloned() {
                        let worker_provider_run_id = remote_execution
                            .active_worker_provider_run_id
                            .clone()
                            .or_else(|| {
                                crate::provider::worker_provider_run_id_from_projected_leased_id(
                                    &remote_execution.leased_agent_id,
                                    &provider_run_id,
                                )
                            })
                            .unwrap_or_else(|| provider_run_id.clone());
                        self.owned
                            .ensure_attachment_in_session(&session_id, &attachment_id)?;
                        let mut relay_config = self.owned.config_projection.snapshot();
                        if let (Some(relay_url), Some(relay_token)) = (
                            remote_execution.relay_url.clone(),
                            remote_execution.relay_token.clone(),
                        ) {
                            relay_config.apply_remote_relay_override(relay_url, relay_token);
                        }
                        let authorize = || self.authorize_current_external_command();
                        let response = self
                            .owned
                            .relay_peer_client
                            .send_peer_request(
                                crate::transport::relay_ports::PeerRelayRoute::TemporaryOnly,
                                &relay_config,
                                ClientTarget {
                                    daemon_id: Some(remote_execution.worker_kernel_id.clone()),
                                    daemon_alias: None,
                                },
                                RelayPeerRequest::SendLeasedNativeProviderInput {
                                    leased_agent_id: remote_execution.leased_agent_id,
                                    provider_run_id: worker_provider_run_id,
                                    attachment_id: attachment_id.clone(),
                                    data_base64: data_base64.to_string(),
                                    for_a_guest: is_guest_attachment,
                                },
                                crate::transport::relay_ports::PeerRequestTimeout::ConfigDefault,
                                Some(&authorize),
                            )
                            .await?;
                        return match response {
                            RelayPeerResponse::LeasedNativeProviderInputSent { byte_count } => {
                                Ok(byte_count)
                            }
                            other => Err(DaemonError::LocalTransport {
                                operation: "send leased native provider input",
                                message: format!(
                                    "unexpected remote native provider input response: {other:?}"
                                ),
                            }),
                        };
                    }
                }
            }
        }
        self.with_authorized_app_side_effect(move |app| {
            app.send_terminal_input(&session_id, &attachment_id, Some(&provider_run_id), &bytes)
        })
        .await?;
        Ok(byte_count)
    }

    pub async fn ensure_attachment_in_session(
        &self,
        session_id: &str,
        attachment_id: &str,
    ) -> Result<(), DaemonError> {
        let _ = self
            .owned
            .ensure_attachment_in_session(session_id, attachment_id)?;
        Ok(())
    }

    pub async fn drain_notice_records(
        &self,
        session_id: &str,
        attachment_id: &str,
    ) -> Vec<crate::terminal::RuntimeNoticeRecord> {
        self.publish_credential_copy_notices(session_id).await;
        self.owned
            .terminal_stream
            .drain_notice_records(session_id, attachment_id)
    }

    pub fn append_native_provider_output(
        &self,
        request: crate::local::AppendNativeProviderOutputRequest,
    ) -> Result<Vec<crate::terminal::TerminalOutputRecord>, DaemonError> {
        self.append_native_provider_output_batch(
            crate::local::AppendNativeProviderOutputBatchRequest {
                session_id: request.session_id,
                attachment_id: request.attachment_id,
                outputs: vec![crate::local::AppendNativeProviderOutputBatchItem {
                    provider_run_id: request.provider_run_id,
                    kind: request.kind,
                    merge_key: request.merge_key,
                    text: request.text,
                }],
            },
        )
    }

    pub fn append_native_provider_output_batch(
        &self,
        request: crate::local::AppendNativeProviderOutputBatchRequest,
    ) -> Result<Vec<crate::terminal::TerminalOutputRecord>, DaemonError> {
        self.owned
            .ensure_attachment_in_session(&request.session_id, &request.attachment_id)?;
        if request.outputs.is_empty() {
            return Ok(Vec::new());
        }
        let mut terminal_outputs = Vec::with_capacity(request.outputs.len());
        let mut provider_run_agent_cache =
            std::collections::BTreeMap::<String, Option<String>>::new();
        for mut output in request.outputs {
            if output.kind == crate::terminal::TerminalOutputKind::ProviderTerminal {
                return Err(DaemonError::LocalTransport {
                    operation: "append native provider output",
                    message: "provider_terminal is kernel-owned transient transport state"
                        .to_string(),
                });
            }
            let agent_id = match provider_run_agent_cache.get(&output.provider_run_id) {
                Some(agent_id) => agent_id.clone(),
                None => {
                    let provider_run =
                        self.owned.provider_store.get_run(&output.provider_run_id)?;
                    if provider_run.session_id() != request.session_id {
                        return Err(DaemonError::ProviderRunNotInSession {
                            session_id: request.session_id,
                            provider_run_id: output.provider_run_id,
                        });
                    }
                    let agent_id = provider_run.agent_instance_id().map(str::to_string);
                    provider_run_agent_cache
                        .insert(output.provider_run_id.clone(), agent_id.clone());
                    agent_id
                }
            };
            let prompt = agent_id.as_deref().and_then(|agent_id| {
                let session = self
                    .owned
                    .session_store
                    .get_session(&request.session_id)
                    .ok()?;
                self.owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, agent_id)
            });
            let Some(kept) = call_room::room_keeps(
                &self.owned.calls,
                &request.session_id,
                agent_id.as_deref(),
                prompt.as_ref(),
                &output.kind,
                output.text.as_bytes(),
            ) else {
                continue;
            };
            output.text = String::from_utf8_lossy(&kept).into_owned();
            let prompt_metadata = self.owned.active_prompt_transcript_metadata_for_agent(
                &request.session_id,
                agent_id.as_deref(),
            );
            let history_entry = (output.kind != crate::terminal::TerminalOutputKind::PromptEcho
                && output.kind != crate::terminal::TerminalOutputKind::ProviderTerminal)
                .then(|| {
                    crate::history::SessionHistoryEntry::provider_output(
                        &request.session_id,
                        &output.provider_run_id,
                        agent_id.as_deref(),
                        output.kind.clone(),
                        output.merge_key.clone(),
                        output.text.clone(),
                    )
                    .with_prompt_origin(prompt_metadata.prompt_origin)
                    .with_source_attachment_id(prompt_metadata.source_attachment_id.clone())
                });
            terminal_outputs.push((
                super::prompt_transcript_owned_state::TerminalOutputBatchAppend {
                    provider_run_id: output.provider_run_id,
                    agent_id,
                    kind: output.kind,
                    merge_key: output.merge_key,
                    sequence: None,
                    prompt: None,
                    bytes: output.text.into_bytes(),
                },
                history_entry,
            ));
        }
        Ok(self
            .owned
            .append_history_and_fan_out(&request.session_id, None, terminal_outputs))
    }
}

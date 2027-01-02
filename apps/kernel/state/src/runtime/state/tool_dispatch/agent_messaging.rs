use super::*;
use crate::runtime::state::agent_lifecycle_runtime::{
    batch_message_tool_result, batch_recipient_failure, batch_recipient_idempotency_key,
    batch_recipient_success, parse_send_target_mode, sender_turn_refusal, SendTargetMode,
};
use sha2::{Digest, Sha256};

impl KernelRuntimeState {
    /// `agent status <agent-ref>` through `chariox.room.run_command`: reads the same projected
    /// room snapshot and builds the exact same reply as `chariox.get_session_agent`.
    pub fn get_session_agent_for_room_command(
        &self,
        session_id: &str,
        requester: &crate::agent::AgentInstance,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let snapshot = self
            .owned
            .session_snapshot_without_projection_update(session_id)?;
        Ok(self.handle_get_session_agent_runtime_tool(&snapshot, requester, arguments))
    }

    pub fn handle_get_session_agent_runtime_tool(
        &self,
        session: &crate::session::RuntimeSession,
        requester: &crate::agent::AgentInstance,
        arguments: serde_json::Value,
    ) -> crate::transport::runtime_tools::RuntimeToolResult {
        let args = match serde_json::from_value::<
            crate::transport::runtime_tools::GetSessionAgentArgs,
        >(arguments)
        {
            Ok(args) => args,
            Err(error) => {
                return agent_message_failure(format!(
                    "invalid get-session-agent arguments: {error}"
                ));
            }
        };
        let agents = self.session_agents(session.id());
        let activity = self.agent_activity_for_session(session);
        let agent = match resolve_session_agent(&agents, &args.agent) {
            Ok(agent) => agent,
            Err(message) => return agent_message_failure(message),
        };
        match self.session_agent_description(session, requester, agent, activity.get(agent.id())) {
            Ok(mut description) => {
                if agent.id() == requester.id()
                    || (agent.parent_agent_id() == Some(requester.id())
                        && agent.owner_user_id() == requester.owner_user_id())
                {
                    let jobs = self
                        .session_jobs(session.id())
                        .into_iter()
                        .filter(|job| job.agent_id == agent.id())
                        .collect::<Vec<_>>();
                    let budget = JOB_PAGE_BYTES.saturating_sub(description.to_string().len());
                    let page = match newest_jobs_page(jobs, args.before.as_deref(), budget) {
                        Ok(page) => page,
                        Err(message) => return agent_message_failure(message),
                    };
                    description["jobs"] = serde_json::json!(page.jobs);
                    if let Some(older) = page.older_jobs {
                        description["older_jobs"] = older.into();
                    }
                }
                crate::transport::runtime_tools::RuntimeToolResult {
                    ok: true,
                    payload: serde_json::json!({
                        "session_id": session.id(),
                        "agent": description,
                    }),
                }
            }
            Err(error) => agent_message_failure(error.to_string()),
        }
    }

    pub fn session_agent_description(
        &self,
        session: &crate::session::RuntimeSession,
        requester: &crate::agent::AgentInstance,
        agent: &crate::agent::AgentInstance,
        activity: Option<&crate::runtime::projection::AgentRuntimeActivity>,
    ) -> Result<serde_json::Value, DaemonError> {
        let deadline = self
            .owned
            .durable_state_store
            .agent_deadline(session.id(), agent.id())?;
        let (state, failure) = self.agent_inspection_status(agent, activity, deadline.as_ref())?;
        let effective = self.owned.agent_store.effective_execution_config(
            session,
            agent,
            &self.owned.session_store,
        );
        let mut description =
            session_agent_description(session, requester, agent, effective, activity, state);
        // A restart drops the live turn cache. Prefer the recorded settlement in both cases.
        if let Some(reason) = failure.as_ref().and_then(|failure| failure.reason()) {
            description["failure_reason"] = reason.into();
        } else if let Some(reason) = description.get_mut("failure_reason") {
            if let Some(text) = reason.as_str() {
                *reason = self
                    .owned
                    .room_secret_observations
                    .scrub_text_or_withhold(session.id(), text)
                    .into();
            }
        }
        description["failure"] = serde_json::json!(failure);
        Ok(description)
    }

    /// A room command's message: the tool's own path, on behalf of the provider run that ran it.
    pub async fn send_agent_message_for_provider_run(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.with_room_provider_origin(provider_run.agent_instance_id(), Some(provider_run.id()))
            .handle_send_agent_message_runtime_tool(session, sender, arguments)
            .await
    }

    pub async fn handle_promote_agent_message_runtime_tool(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let args =
            serde_json::from_value::<crate::transport::runtime_tools::PromoteAgentMessageArgs>(
                arguments,
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "runtime_tool.promote_agent_message",
                message: format!("invalid promote-agent-message arguments: {error}"),
            })?;
        let message_id = args.message_id.clone();
        let result = self.promote_agent_message(session, sender, args).await;
        self.project_agent_message_result(session.id(), sender.id(), result, || {
            self.deadline_target_for_promote_message(&message_id)
        })
    }

    /// A room command's promotion: the tool's own path, on behalf of the provider run that ran it.
    pub async fn promote_agent_message_for_provider_run(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.with_room_provider_origin(provider_run.agent_instance_id(), Some(provider_run.id()))
            .handle_promote_agent_message_runtime_tool(session, sender, arguments)
            .await
    }

    /// The message tool's own path for a state that already acts as the sender's turn
    /// (`with_worker_caller_origin`), whether that turn runs here or on a leased worker.
    pub async fn send_agent_message_as_caller(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.handle_send_agent_message_runtime_tool(session, sender, arguments)
            .await
    }

    pub async fn handle_send_agent_message_runtime_tool(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let target_kernel = arguments
            .get("kernel")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let target_room = arguments
            .get("room")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let target_agent = arguments
            .get("agent")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let result = self.send_agent_message(session, sender, arguments).await;
        self.project_agent_message_result(session.id(), sender.id(), result, || {
            self.deadline_target_for_send_message(
                session,
                sender,
                target_kernel.as_deref(),
                target_room.as_deref(),
                target_agent.as_deref(),
            )
        })
    }

    fn deadline_target_for_send_message(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        target_kernel: Option<&str>,
        target_room: Option<&str>,
        target_agent: Option<&str>,
    ) -> (Option<String>, Option<u64>) {
        let Some(agent_ref) = target_agent else {
            return (None, None);
        };
        if target_kernel.is_some() {
            let name = agent_ref.trim().trim_start_matches('@');
            return ((!name.is_empty()).then(|| name.to_owned()), None);
        }
        let target = self
            .resolve_message_target(session, sender, target_room, agent_ref)
            .ok()
            .or_else(|| {
                let agents = self.session_agents(session.id());
                resolve_session_agent(&agents, agent_ref).ok().cloned()
            });
        let Some(target) = target else {
            return (None, None);
        };
        self.deadline_target_summary(&target)
    }

    fn deadline_target_for_promote_message(
        &self,
        message_id: &str,
    ) -> (Option<String>, Option<u64>) {
        if let Some(peer) = message_id.strip_prefix("peer:") {
            let name = peer
                .split(':')
                .nth(2)
                .map(|agent| agent.trim().trim_start_matches('@'))
                .filter(|agent| !agent.is_empty())
                .map(str::to_owned);
            return (name, None);
        }
        let Some(sequence) = message_id.trim().parse::<u64>().ok() else {
            return (None, None);
        };
        let Ok(Some((event, _))) = self.owned.durable_state_store.agent_inbox_event(sequence)
        else {
            return (None, None);
        };
        let Ok(target) = self.owned.agent_store.get_agent(&event.agent_id) else {
            return (None, None);
        };
        self.deadline_target_summary(&target)
    }

    fn deadline_target_summary(
        &self,
        target: &crate::agent::AgentInstance,
    ) -> (Option<String>, Option<u64>) {
        let name = target
            .alias()
            .map(str::trim)
            .filter(|alias| !alias.is_empty())
            .unwrap_or_else(|| target.agent_ref())
            .to_owned();
        let deadline_ms = self
            .owned
            .durable_state_store
            .agent_deadline(target.session_id(), target.id())
            .ok()
            .flatten()
            .map(|deadline| deadline.deadline_ms);
        (Some(name), deadline_ms)
    }

    fn project_agent_message_result(
        &self,
        room: &str,
        sender: &str,
        result: Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError>,
        resolve_deadline_target: impl FnOnce() -> (Option<String>, Option<u64>),
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        match result {
            Err(error) if crate::error::is_agent_deadline_refusal(&error) => {
                let mut agent_message = error.to_string();
                // A sub-agent whose parent ended is told who hears it now.
                if let Ok(sender) = self.owned.agent_store.get_agent(sender) {
                    if self.parent_limit_ended(&sender) {
                        agent_message = format!("{agent_message} {}", self.receiver_line(&sender));
                    }
                }
                let (target_name, deadline_ms) = resolve_deadline_target();
                let person_notice = crate::error::agent_deadline_person_notice(
                    target_name.as_deref(),
                    deadline_ms,
                    &error,
                );
                // The sender's turn continues with no deadline card of its own, so emit Error
                // for Row 2950's error-only visibility rule with one short person sentence while
                // keeping the exact agent instruction in the tool result.
                let mut notice = crate::history::SessionHistoryEntry::notice(
                    room,
                    None,
                    Some(sender),
                    &person_notice,
                )
                .with_notice_kind(crate::history::RuntimeNoticeKind::Error);
                notice.notice_reason =
                    Some(crate::history::SessionHistoryNoticeReason::AgentDeadlineReached);
                self.owned.record_notice_entry(
                    notice,
                    self.owned
                        .attachment_store
                        .list_session_attachment_ids(room),
                );
                Ok(crate::transport::runtime_tools::RuntimeToolResult {
                    ok: false,
                    payload: serde_json::json!({
                        "code": crate::error::AGENT_DEADLINE_REACHED,
                        "error": agent_message,
                    }),
                })
            }
            result => result,
        }
    }

    async fn send_agent_message(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        arguments: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let args = serde_json::from_value::<crate::transport::runtime_tools::SendAgentMessageArgs>(
            arguments,
        )
        .map_err(|error| DaemonError::LocalTransport {
            operation: "runtime_tool.send_agent_message",
            message: format!("invalid send-agent-message arguments: {error}"),
        })?;
        if let Err(error) = crate::runtime::agent_actor::prompt_attachment_materialization::validate_inline_prompt_attachments(&args.attachments) {
            return Ok(agent_message_failure(error));
        }
        let durable = self.owned.config_projection.snapshot().room_agent_tools;
        if args.kernel.is_none()
            && (args.agent.is_some() || args.agents.is_some())
            && parse_send_target_mode(&args).is_ok()
        {
            let room = if durable {
                self.require_message_authority(session, sender)?;
                self.resolve_message_scope_room(session, sender, args.room.as_deref())?
            } else {
                session.id().to_owned()
            };
            // Both paths check the sender's active turn again after the wait.
            let names = args.agents.as_deref().unwrap_or(args.agent.as_slice());
            self.wait_for_placements(&room, names.iter().map(String::as_str))
                .await;
        }
        if durable {
            return self.send_durable_agent_message(session, sender, args).await;
        }
        if args
            .room
            .as_deref()
            .is_some_and(|room| room != session.id())
        {
            return Ok(agent_message_failure(
                "messages to another room need Room agent tools",
            ));
        }
        let target_mode = match parse_send_target_mode(&args) {
            Ok(mode) => mode,
            Err(error) => return Ok(agent_message_failure(error.to_string())),
        };
        let message = args.message.trim();
        if message.is_empty() && args.attachments.is_empty() {
            return Ok(agent_message_failure(
                "message or at least one attachment must be provided",
            ));
        }
        let idempotency_key = args
            .idempotency_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty());
        if args.idempotency_key.is_some() && idempotency_key.is_none() {
            return Ok(agent_message_failure(
                "idempotency_key must not be empty when provided",
            ));
        }
        // Provider-run credentials outlive individual turns. A tool call that
        // arrives after its sender has settled must not start another agent.
        let Some(sender_prompt_id) =
            self.running_agent_message_sender_prompt(session.id(), sender.id())?
        else {
            return Ok(agent_message_failure(sender_turn_refusal(None)));
        };
        if args.origin_prompt_id != sender_prompt_id {
            return Ok(agent_message_failure(sender_turn_refusal(Some(
                &sender_prompt_id,
            ))));
        }
        match target_mode {
            SendTargetMode::Single(agent_ref) => {
                let agents = self.session_agents(session.id());
                let target = match resolve_session_agent(&agents, &agent_ref) {
                    Ok(target) => target,
                    Err(message) => return Ok(agent_message_failure(message)),
                };
                if target.archived() {
                    return Ok(agent_message_failure("agent is unavailable in this room"));
                }
                if target.id() == sender.id() {
                    return Ok(agent_message_failure(
                        "send_agent_message requires a different target agent",
                    ));
                }
                self.send_legacy_agent_message_to_target(
                    session,
                    sender,
                    &sender_prompt_id,
                    target,
                    message,
                    &args.attachments,
                    idempotency_key,
                )
                .await
            }
            SendTargetMode::NamedList(refs) => {
                let agents = self.session_agents(session.id());
                let mut seen_agents = std::collections::HashSet::new();
                let mut seen_unresolved = std::collections::HashSet::new();
                let mut recipients = Vec::new();
                let mut delivered_count = 0usize;
                let mut failed_count = 0usize;
                for raw_ref in &refs {
                    let trimmed = raw_ref.trim();
                    if trimmed.is_empty() {
                        failed_count += 1;
                        recipients.push(batch_recipient_failure(
                            None,
                            Some(raw_ref),
                            &DaemonError::LocalTransport {
                                operation: "runtime_tool.send_agent_message",
                                message: "agent reference must not be empty".into(),
                            },
                        ));
                        continue;
                    }
                    let target = match resolve_session_agent(&agents, trimmed) {
                        Ok(target) => target,
                        Err(err_msg) => {
                            let normalized = trimmed.trim_start_matches('@').to_ascii_lowercase();
                            if !seen_unresolved.insert(normalized) {
                                continue;
                            }
                            failed_count += 1;
                            recipients.push(batch_recipient_failure(
                                None,
                                Some(raw_ref),
                                &DaemonError::LocalTransport {
                                    operation: "runtime_tool.send_agent_message",
                                    message: err_msg,
                                },
                            ));
                            continue;
                        }
                    };
                    if !seen_agents.insert(target.id().to_owned()) {
                        continue;
                    }
                    if target.archived() {
                        failed_count += 1;
                        recipients.push(batch_recipient_failure(
                            Some(target),
                            Some(raw_ref),
                            &DaemonError::LocalTransport {
                                operation: "runtime_tool.send_agent_message",
                                message: "agent is unavailable in this room".into(),
                            },
                        ));
                        continue;
                    }
                    if target.id() == sender.id() {
                        failed_count += 1;
                        recipients.push(batch_recipient_failure(
                            Some(target),
                            Some(raw_ref),
                            &DaemonError::LocalTransport {
                                operation: "runtime_tool.send_agent_message",
                                message: "send_agent_message requires a different target agent"
                                    .into(),
                            },
                        ));
                        continue;
                    }
                    let per_target_key =
                        batch_recipient_idempotency_key(idempotency_key, target.id());
                    match self
                        .send_legacy_agent_message_to_target(
                            session,
                            sender,
                            &sender_prompt_id,
                            target,
                            message,
                            &args.attachments,
                            per_target_key.as_deref(),
                        )
                        .await
                    {
                        Ok(res) if res.ok => {
                            delivered_count += 1;
                            recipients.push(batch_recipient_success(
                                target,
                                Some(raw_ref),
                                res.payload,
                            ));
                        }
                        Ok(res) => {
                            failed_count += 1;
                            let err = DaemonError::LocalTransport {
                                operation: "runtime_tool.send_agent_message",
                                message: res.payload["error"]
                                    .as_str()
                                    .unwrap_or("message send failed")
                                    .to_owned(),
                            };
                            recipients.push(batch_recipient_failure(
                                Some(target),
                                Some(raw_ref),
                                &err,
                            ));
                        }
                        Err(error) => {
                            failed_count += 1;
                            recipients.push(batch_recipient_failure(
                                Some(target),
                                Some(raw_ref),
                                &error,
                            ));
                        }
                    }
                }
                Ok(batch_message_tool_result(
                    None,
                    args.urgent,
                    args.reply_requested,
                    recipients,
                    delivered_count,
                    failed_count,
                ))
            }
            SendTargetMode::Scope(scope) => {
                let targets = match self.resolve_scoped_message_targets(
                    session,
                    sender,
                    scope,
                    args.room.as_deref(),
                ) {
                    Ok(targets) => targets,
                    Err(error) => return Ok(agent_message_failure(error.to_string())),
                };
                let mut recipients = Vec::with_capacity(targets.len());
                let mut delivered_count = 0usize;
                let mut failed_count = 0usize;
                for target in &targets {
                    let per_target_key =
                        batch_recipient_idempotency_key(idempotency_key, target.id());
                    match self
                        .send_legacy_agent_message_to_target(
                            session,
                            sender,
                            &sender_prompt_id,
                            target,
                            message,
                            &args.attachments,
                            per_target_key.as_deref(),
                        )
                        .await
                    {
                        Ok(res) if res.ok => {
                            delivered_count += 1;
                            recipients.push(batch_recipient_success(target, None, res.payload));
                        }
                        Ok(res) => {
                            failed_count += 1;
                            let err = DaemonError::LocalTransport {
                                operation: "runtime_tool.send_agent_message",
                                message: res.payload["error"]
                                    .as_str()
                                    .unwrap_or("message send failed")
                                    .to_owned(),
                            };
                            recipients.push(batch_recipient_failure(Some(target), None, &err));
                        }
                        Err(error) => {
                            failed_count += 1;
                            recipients.push(batch_recipient_failure(Some(target), None, &error));
                        }
                    }
                }
                Ok(batch_message_tool_result(
                    Some(scope),
                    args.urgent,
                    args.reply_requested,
                    recipients,
                    delivered_count,
                    failed_count,
                ))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_legacy_agent_message_to_target(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        sender_prompt_id: &str,
        target: &crate::agent::AgentInstance,
        message: &str,
        attachments: &[crate::session::PromptAttachment],
        idempotency_key: Option<&str>,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.owned
            .ensure_agent_before_deadline(session.id(), target.id())?;
        let durable_identity = idempotency_key.map(|key| {
            let operation_id = format!(
                "agent-message:{}:{}:{:x}",
                sender.id(),
                sender_prompt_id,
                Sha256::digest(key.as_bytes())
            );
            let fingerprint = serde_json::to_vec(&serde_json::json!({
                "target_agent_id": target.id(),
                "message": message,
                "attachments": attachments,
            }))
            .map(|payload| format!("sha256:{:x}", Sha256::digest(payload)))
            .unwrap_or_default();
            (operation_id, fingerprint)
        });
        let mut idempotency_store =
            if let Some((operation_id, fingerprint)) = durable_identity.as_ref() {
                let store = self.owned.agent_message_idempotency.lock().await;
                if let Some(existing) = store.entries.get(operation_id) {
                    if existing.fingerprint == *fingerprint {
                        return Ok(existing.result.clone());
                    }
                    return Ok(agent_message_failure(
                        "idempotency_key was already used for a different agent message",
                    ));
                }
                Some(store)
            } else {
                None
            };

        let sender_label = sender
            .alias()
            .map(str::trim)
            .filter(|alias| !alias.is_empty())
            .unwrap_or_else(|| sender.agent_ref());
        let target_label = target
            .alias()
            .map(str::trim)
            .filter(|alias| !alias.is_empty())
            .unwrap_or_else(|| target.agent_ref());
        let source_attachment_id = self.ensure_agent_message_attachment(session.id(), sender)?;
        let prompt_id = durable_identity
            .as_ref()
            .map(|(operation_id, _)| operation_id.clone())
            .unwrap_or_else(|| self.owned.session_store.reserve_prompt_id());
        let visible_prompt = if message.is_empty() {
            format!("agent {sender_label} message:")
        } else {
            format!("agent {sender_label} message:\n\n{message}")
        };
        let attachment_count = attachments.len();
        let source_identity = serde_json::json!({
            "agent_id": sender.id(),
            "agent_alias": sender_label,
        });
        let hidden_context = crate::prompt_assembly::render_configured_prompt(
            "runtime/agent-message-context",
            crate::prompt_assembly::bundled_agent_message_context_template(),
            &[("SOURCE_IDENTITY", &source_identity.to_string())],
        );
        let materialized_attachments =
            crate::runtime::agent_actor::prompt_attachment_materialization::materialize_inline_prompt_attachments(
                session.id(),
                target.id(),
                attachments.to_vec(),
            )?;
        let mut prompt = crate::session::PromptQueueItem::new(
            prompt_id.clone(),
            source_attachment_id,
            target.id(),
            visible_prompt,
            crate::session::PromptStatus::Queued,
        )
        .with_hidden_system_context(hidden_context)
        .with_attachments(materialized_attachments);
        if let Some((operation_id, fingerprint)) = durable_identity.as_ref() {
            prompt = prompt.with_durable_operation(operation_id, fingerprint);
        }
        let from_a_guests_agent = self.sends_for_a_guest(session, sender);
        let comes_into_the_turn = || {
            let guest = crate::session::PromptWriter::Guest;
            from_a_guests_agent
                .then(|| self.note_someone_writes(session.id(), target.id(), Ok((guest, None))))
                .flatten()
        };
        if from_a_guests_agent {
            let guest = crate::session::PromptWriter::Guest;
            prompt.mark_written_by(guest, crate::session::unix_epoch_ms());
        }
        let prepared = self.prepare_local_active_prompt_steer_dispatch(session.id(), &prompt)?;
        let active = prepared
            .as_ref()
            .and_then(|dispatch| dispatch.target_active_prompt_id.as_deref());
        let defer = !self.bind_phone_message(sender_prompt_id, &prompt_id, active)?;
        let told = if defer {
            &prompt_id
        } else {
            active.unwrap_or(&prompt_id)
        };
        self.owned
            .device
            .spoken_turns()
            .hand_on(sender_prompt_id, told);
        if let Some(dispatch) = prepared.filter(|_| !defer) {
            let _permit = self
                .provider_runtime_lanes
                .acquire(&dispatch.provider_run_id)
                .await;
            if let Some(refusal) =
                self.stale_agent_message_sender(session.id(), sender.id(), sender_prompt_id)?
            {
                return Ok(agent_message_failure(refusal));
            }
            let wrote = comes_into_the_turn();
            let sent = self.enqueue_prompt_dispatch(&dispatch).await;
            self.note_how_it_ended(
                session.id(),
                target.id(),
                wrote,
                sent.as_ref().map(|()| true),
            );
            sent?;
            let mut sequence = None;
            if let Some(active_prompt_id) = dispatch.target_active_prompt_id.as_deref() {
                match self.owned.append_steering_prompt_history(
                    &dispatch.session_id,
                    &dispatch.provider_run_id,
                    active_prompt_id,
                    &dispatch.source_attachment_id,
                    &dispatch.agent_id,
                    &dispatch.prompt_id,
                    &dispatch.prompt,
                    &dispatch.attachments,
                    crate::session::PromptOrigin::Chariox,
                ) {
                    Ok(appended) => sequence = Some(appended),
                    Err(error) => {
                        tracing::warn!(
                            session_id = %dispatch.session_id,
                            prompt_id = %dispatch.prompt_id,
                            error = %error,
                            "delivered agent message could not be recorded in prompt history"
                        );
                        self.owned.record_internal_notice(
                        &dispatch.session_id,
                        Some(&dispatch.provider_run_id),
                        self.owned
                            .attachment_store
                            .list_session_attachment_ids(&dispatch.session_id),
                        "Agent message reached the provider, but its prompt history could not be recorded.",
                    );
                    }
                }
            }
            self.owned.echo_steering_prompt_to_other_attachments(
                &dispatch.session_id,
                &dispatch.provider_run_id,
                &dispatch.agent_id,
                &dispatch.prompt_id,
                &dispatch.source_attachment_id,
                &dispatch.source_attachment_id,
                &dispatch.prompt,
                &dispatch.attachments,
                dispatch.prompt_origin,
                sequence,
            );
            let result = crate::transport::runtime_tools::RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({
                    "status": "steered",
                    "prompt_id": prompt_id,
                    "source_agent_id": sender.id(),
                    "source_agent_alias": sender_label,
                    "target_agent_id": target.id(),
                    "target_agent_alias": target_label,
                    "attachment_count": attachment_count,
                    "provider_run_id": dispatch.provider_run_id.clone(),
                }),
            };
            if let (Some(store), Some((operation_id, fingerprint))) =
                (idempotency_store.as_mut(), durable_identity)
            {
                store.record(operation_id, fingerprint, result.clone());
            }
            return Ok(result);
        }
        if let Some(refusal) =
            self.stale_agent_message_sender(session.id(), sender.id(), sender_prompt_id)?
        {
            return Ok(agent_message_failure(refusal));
        }
        let wrote = target
            .remote_execution()
            .and_then(|_| comes_into_the_turn());
        let steered = self
            .steer_remote_agent_message(session.id(), &prompt, None, false)
            .await;
        let arrived = steered.as_ref().map(Option::is_some);
        self.note_how_it_ended(session.id(), target.id(), wrote, arrived);
        if let Some(provider_run_id) = steered? {
            let result = crate::transport::runtime_tools::RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({
                    "status": "steered",
                    "prompt_id": prompt_id,
                    "source_agent_id": sender.id(),
                    "source_agent_alias": sender_label,
                    "target_agent_id": target.id(),
                    "target_agent_alias": target_label,
                    "attachment_count": attachment_count,
                    "provider_run_id": provider_run_id,
                }),
            };
            if let (Some(store), Some((operation_id, fingerprint))) =
                (idempotency_store.as_mut(), durable_identity)
            {
                store.record(operation_id, fingerprint, result.clone());
            }
            return Ok(result);
        }
        if let Some(refusal) =
            self.stale_agent_message_sender(session.id(), sender.id(), sender_prompt_id)?
        {
            return Ok(agent_message_failure(refusal));
        }
        let mut submission = crate::app::KernelPreparedPromptSubmission {
            session_id: session.id().to_string(),
            prompt,
            force_queue: false,
            refresh_projection: true,
        };
        if defer {
            submission
                .prepare_task_prompt_identity(|| self.owned.session_store.reserve_prompt_id())?;
        }
        let mut submission = self
            .submit_prepared_prompt_with_queue_policy(submission, defer)
            .await?;
        if let (crate::session::PromptSubmissionOutcome::Started { prompt }, Some(dispatch)) =
            (&submission.outcome, submission.dispatch.as_ref())
        {
            self.start_active_turn_with_trace_id(
                &dispatch.session_id,
                &dispatch.agent_id,
                prompt.id(),
                &dispatch.provider_run_id,
                "agent-message",
            );
        }
        let status = match submission.outcome {
            crate::session::PromptSubmissionOutcome::Started { .. } => "started",
            crate::session::PromptSubmissionOutcome::Queued { .. } => "queued",
        };
        let provider_run_id = submission
            .dispatch
            .as_ref()
            .map(|dispatch| dispatch.provider_run_id.clone());
        let result = crate::transport::runtime_tools::RuntimeToolResult {
            ok: true,
            payload: serde_json::json!({
                "status": status,
                "prompt_id": prompt_id,
                "source_agent_id": sender.id(),
                "source_agent_alias": sender_label,
                "target_agent_id": target.id(),
                "target_agent_alias": target_label,
                "attachment_count": attachment_count,
                "provider_run_id": provider_run_id,
            }),
        };
        if let (Some(store), Some((operation_id, fingerprint))) =
            (idempotency_store.as_mut(), durable_identity)
        {
            store.record(operation_id, fingerprint, result.clone());
        }
        if let Some(dispatch) = submission.dispatch.take() {
            self.spawn_prompt_dispatch(dispatch, self.provider_runtime_lanes.clone());
        }
        if let Some(dispatch) = submission.remote_dispatch.take() {
            self.spawn_remote_prompt_dispatch(dispatch);
        }
        Ok(result)
    }

    pub fn ensure_agent_message_attachment(
        &self,
        session_id: &str,
        sender: &crate::agent::AgentInstance,
    ) -> Result<String, DaemonError> {
        let client_id = format!("agent:{}:messages", sender.id());
        if let Some(attachment) = self
            .owned
            .attachment_store
            .list_client_attachments(&client_id)
            .into_iter()
            .find(|attachment| attachment.session_id() == session_id)
        {
            return Ok(attachment.id().to_string());
        }
        let attachment = self
            .owned
            .attach(crate::attachment::AttachRequest::for_user(
                session_id,
                client_id,
                crate::attachment::ClientCapabilityLevel::AutomationOnly,
                sender.owner_user_id(),
            ))?;
        Ok(attachment.id().to_string())
    }

    pub fn running_agent_message_sender_prompt(
        &self,
        session_id: &str,
        sender_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        Ok(self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, sender_id)
            .filter(|prompt| prompt.status() == crate::session::PromptStatus::Running)
            .map(|prompt| prompt.id().to_string()))
    }

    /// The refusal of a send whose sender turn `prompt_id` no longer runs, naming the turn that
    /// runs now, if any; `None` while `prompt_id` still runs.
    fn stale_agent_message_sender(
        &self,
        session_id: &str,
        sender_id: &str,
        prompt_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        let running = self.running_agent_message_sender_prompt(session_id, sender_id)?;
        Ok(
            (running.as_deref() != Some(prompt_id))
                .then(|| sender_turn_refusal(running.as_deref())),
        )
    }

    pub fn agent_message_sender_prompt_is_running(
        &self,
        session_id: &str,
        sender_id: &str,
        prompt_id: &str,
    ) -> Result<bool, DaemonError> {
        Ok(self
            .running_agent_message_sender_prompt(session_id, sender_id)?
            .is_some_and(|active_id| active_id == prompt_id))
    }
}

pub fn resolve_session_agent<'a>(
    agents: &'a [crate::agent::AgentInstance],
    reference: &str,
) -> Result<&'a crate::agent::AgentInstance, String> {
    let reference = reference.trim().trim_start_matches('@');
    if reference.is_empty() {
        return Err("agent must be a unique alias, agent ref, or agent id".to_string());
    }
    let mut matches = agents.iter().filter(|agent| {
        agent.id() == reference
            || agent.agent_ref() == reference
            || agent
                .alias()
                .is_some_and(|alias| alias.trim().eq_ignore_ascii_case(reference))
    });
    let target = matches.next().ok_or_else(|| {
        let mut available = agents
            .iter()
            .map(agent_message_target_label)
            .collect::<Vec<_>>();
        available.sort();
        format!(
            "agent `{reference}` does not exist in this session; available agents: {}",
            available.join(", ")
        )
    })?;
    if matches.next().is_some() {
        return Err(format!("ambiguous room agent reference `{reference}`"));
    }
    Ok(target)
}

pub fn session_agent_description(
    session: &crate::session::RuntimeSession,
    requester: &crate::agent::AgentInstance,
    agent: &crate::agent::AgentInstance,
    effective: crate::session::EffectiveAgentExecutionConfig,
    activity: Option<&crate::runtime::projection::AgentRuntimeActivity>,
    state: &str,
) -> serde_json::Value {
    let location = agent.remote_execution().map_or_else(
        || serde_json::json!({ "kind": "local" }),
        |remote| {
            serde_json::json!({
                "kind": "remote",
                "kernel_id": remote.worker_kernel_id,
                "machine_id": remote.worker_machine_id,
            })
        },
    );
    let extension_names = |kind| {
        agent
            .extension_grants()
            .iter()
            .filter(|grant| grant.kind == kind)
            .map(|grant| grant.name.clone())
            .collect::<Vec<_>>()
    };
    let mut description = serde_json::json!({
        "id": agent.id(),
        "agent_ref": agent.agent_ref(),
        "alias": agent.alias(),
        "address": agent_message_target_label(agent),
        "is_self": agent.id() == requester.id(),
        "is_focused": session.focused_agent_id() == Some(agent.id()),
        "provider": agent.provider(),
        "model": agent.model(),
        "effort": agent.effort(),
        "account_profile": agent.provider_account_profile(),
        "usage_limit_stop": agent.usage_limit_stop(),
        "execution_mode": effective.mode.as_str(),
        "permission_level": effective.permission_level.as_str(),
        "operating_mode": match agent.operating_mode() {
            crate::agent::AgentOperatingMode::Regular => "regular",
            crate::agent::AgentOperatingMode::Meta => "meta",
        },
        "state": state,
        "is_processing": activity.map_or_else(|| agent.is_processing(), |activity| activity.busy),
        "has_active_prompt": session.active_prompt_for_agent(agent.id()).is_some(),
        "queued_prompt_count": session
            .queued_prompts_for_agent(agent.id())
            .map_or(0, std::collections::VecDeque::len),
        // What it waits on and since when, and when it last wrote: a quiet
        // agent is never an unexplained one.
        "liveness": activity.map(|activity| &activity.liveness),
        "parent_agent_id": agent.parent_agent_id(),
        "parent_room_id": agent.parent_room_id(),
        "visible_in_freeform": agent.visible_in_freeform(),
        "location": location,
        "extensions": {
            "mcps": extension_names(crate::extension::ExtensionKind::Mcp),
            "scripts": extension_names(crate::extension::ExtensionKind::Script),
            "connectors": extension_names(crate::extension::ExtensionKind::Connector),
        },
    });
    if let Some(failure) = activity
        .filter(|activity| activity.status == crate::runtime::projection::AgentRuntimeStatus::Error)
        .and_then(|activity| activity.last_completed_turn.as_ref())
        .and_then(|turn| turn.outcome.as_ref())
        .filter(|outcome| outcome.is_error() && !outcome.reason.is_empty())
    {
        description["failure_reason"] = serde_json::json!(failure.reason);
    }
    description
}

fn agent_message_failure(
    message: impl Into<String>,
) -> crate::transport::runtime_tools::RuntimeToolResult {
    crate::transport::runtime_tools::RuntimeToolResult {
        ok: false,
        payload: serde_json::json!({ "error": message.into() }),
    }
}

fn agent_message_target_label(agent: &crate::agent::AgentInstance) -> String {
    agent
        .alias()
        .map(str::trim)
        .filter(|alias| !alias.is_empty())
        .map(|alias| format!("@{alias}"))
        .unwrap_or_else(|| agent.agent_ref().to_string())
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    #[test]
    fn security_f6_messages_reject_restored_reference_collisions() {
        let agent = |id: &str, alias: &str| {
            crate::agent::AgentInstance::new(
                id,
                format!("ref-{id}"),
                "room",
                Some(alias.into()),
                "codex",
                None,
                None,
                None,
                crate::agent::GridPosition::new(0, 0, 1, 1),
            )
        };
        // Legacy snapshots may already contain an alias that is another ID.
        let mut agents = vec![agent("agent-1", "agent-2"), agent("agent-2", "peer")];
        for _ in 0..2 {
            assert!(resolve_session_agent(&agents, "agent-2")
                .unwrap_err()
                .contains("ambiguous"));
            assert_eq!(
                resolve_session_agent(&agents, "@PEER").unwrap().id(),
                "agent-2"
            );
            agents.reverse();
        }
    }
}

/// A tool result is cut at 64 KiB (`mcp_server::tool_content`). The job list keeps the whole
/// status inside it, with room for its `older_jobs` line.
const JOB_PAGE_BYTES: usize = 64 * 1024 - 512;

/// One page of an agent's jobs, newest first.
struct JobPage {
    jobs: Vec<crate::local::JobView>,
    /// How many older jobs were left out, and the job id that lists them.
    older_jobs: Option<String>,
}

/// Row 684: the newest jobs that fit `budget` bytes, starting after `before` (a job id of the
/// list), so the current job comes first and a long history never hides it.
fn newest_jobs_page(
    mut jobs: Vec<crate::local::JobView>,
    before: Option<&str>,
    budget: usize,
) -> Result<JobPage, String> {
    // The job store lists jobs in no fixed order and start times can tie, so the job id breaks
    // ties: each read pages the same order and `before` resumes exactly after its job.
    jobs.sort_by(|a, b| (b.started_at_ms, &b.job_id).cmp(&(a.started_at_ms, &a.job_id)));
    if let Some(before) = before {
        let Some(at) = jobs.iter().position(|job| job.job_id == before) else {
            return Err(format!(
                "no job `{before}` of this agent: pass the job id an older_jobs line names"
            ));
        };
        jobs.drain(..=at);
    }
    let mut used = 2;
    let mut shown = 0;
    for job in &jobs {
        let size = serde_json::to_string(job).map_or(usize::MAX, |text| text.len() + 1);
        if used + size > budget {
            break;
        }
        used += size;
        shown += 1;
    }
    let omitted = jobs.len() - shown;
    jobs.truncate(shown);
    let older_jobs = (omitted > 0).then(|| match jobs.last() {
        Some(oldest) => format!(
            "{omitted} older jobs not shown; pass before: \"{}\" to list them",
            oldest.job_id
        ),
        None => format!("{omitted} older jobs not shown: one job alone exceeds this result"),
    });
    Ok(JobPage { jobs, older_jobs })
}

#[cfg(test)]
mod job_page_tests {
    fn job(n: u64) -> crate::local::JobView {
        serde_json::from_value(serde_json::json!({
            "job_id": format!("job-{n:04}"),
            "agent_id": "child",
            "command": format!("build step {n} {}", "x".repeat(400)),
            "state": if n == 999 { "running" } else { "finished" },
            "placement": "local",
            "started_at_ms": 1_000 + n,
            "machine_label": null, "address": null, "class_id": null, "rate_per_minute": null,
            "estimate_micros": null, "deleted": false, "result": null, "read_error": null,
        }))
        .unwrap()
    }

    // Row 684: a child whose job history passes the result bound still shows its current job
    // first, says how many older jobs were left out, and pages back to its first job.
    #[test]
    fn a_long_history_shows_the_current_job_first_and_pages_back_to_the_first() {
        let jobs: Vec<_> = (0..1_000).map(job).collect();
        let first = super::newest_jobs_page(jobs.clone(), None, super::JOB_PAGE_BYTES).unwrap();
        assert_eq!(first.jobs[0].job_id, "job-0999");
        assert_eq!(first.jobs[0].state, "running");
        assert!(serde_json::to_string(&first.jobs).unwrap().len() <= super::JOB_PAGE_BYTES);
        let line = first.older_jobs.clone().expect("older jobs are left out");
        let oldest = &first.jobs.last().unwrap().job_id;
        assert_eq!(
            line,
            format!(
                "{} older jobs not shown; pass before: \"{oldest}\" to list them",
                1_000 - first.jobs.len()
            )
        );

        let mut seen = first.jobs.len();
        let mut page = first;
        while let Some(line) = page.older_jobs.clone() {
            let before = line.split('"').nth(1).unwrap().to_owned();
            page = super::newest_jobs_page(jobs.clone(), Some(&before), super::JOB_PAGE_BYTES)
                .unwrap();
            assert!(
                page.jobs[0].started_at_ms
                    < jobs
                        .iter()
                        .find(|job| job.job_id == before)
                        .unwrap()
                        .started_at_ms
            );
            seen += page.jobs.len();
        }
        assert_eq!(seen, 1_000, "every job is listed exactly once");
        assert_eq!(page.jobs.last().unwrap().job_id, "job-0000");
        assert!(super::newest_jobs_page(jobs, Some("job-nope"), 100).is_err());
    }

    // Jobs can share a start time (unreadable summaries all read as zero) and the job store
    // lists them in no fixed order, so each read may hand the tied rows over differently.
    #[test]
    fn tied_start_times_across_a_page_boundary_list_every_job_once_in_any_source_order() {
        let tied = |n: u64| {
            let mut job = job(n);
            job.started_at_ms = 5_000;
            job
        };
        let jobs: Vec<_> = (0..300).map(tied).collect();
        let mut reversed = jobs.clone();
        reversed.reverse();
        let first = super::newest_jobs_page(jobs.clone(), None, super::JOB_PAGE_BYTES).unwrap();
        assert!(
            first.jobs.len() < 300,
            "the tied rows straddle a page boundary"
        );
        let mut listed: Vec<_> = first.jobs.iter().map(|job| job.job_id.clone()).collect();
        let mut page = first;
        let mut sources = [reversed, jobs].into_iter().cycle();
        while let Some(line) = page.older_jobs.clone() {
            let before = line.split('"').nth(1).unwrap().to_owned();
            let source = sources.next().unwrap();
            page = super::newest_jobs_page(source, Some(&before), super::JOB_PAGE_BYTES).unwrap();
            listed.extend(page.jobs.iter().map(|job| job.job_id.clone()));
        }
        let mut unique = listed.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), listed.len(), "no job is listed twice");
        assert_eq!(listed.len(), 300, "every job is listed");
    }
}

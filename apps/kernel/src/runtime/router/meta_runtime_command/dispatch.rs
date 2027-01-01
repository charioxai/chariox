// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::agent_tree::PEER_LIFETIME;
use super::request::*;
use super::result::*;
use super::spawn_args::*;
use super::summary::summarize_spawned_agent;
use super::*;

impl CommandRouter {
    pub(in crate::runtime::router) async fn dispatch_meta_run_command(
        &self,
        auth_token: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        self.runtime_state.authorize_current_external_command()?;
        let result = self
            .dispatch_meta_run_command_inner(auth_token, arguments)
            .await?;
        // MP-08 / MP-11: every result, including prompt delegation, is released
        // only to the retained caller that still owns the admitted provider run.
        self.runtime_state.authorize_current_external_command()?;
        Ok(result)
    }

    async fn dispatch_meta_run_command_inner(
        &self,
        auth_token: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let (provider_run, mut session, metaagent) = self
            .runtime_state
            .metaagent_context_for_auth_token(auth_token)?;
        let args = serde_json::from_value::<MetaRunCommandArgs>(arguments).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "runtime_tool_meta.run_command",
                message: format!("invalid tool arguments: {error}"),
            }
        })?;
        // A completion check runs no room command, whatever its family.
        if let Err(error) = self
            .runtime_state
            .refuse_during_completion_check(session.id(), metaagent.id())
        {
            let result = meta_command_failure_result(&args.command, error);
            self.audit_meta_run_command(
                Some(provider_run.id()),
                &session,
                &metaagent,
                &args.command,
                "denied",
                result.payload.clone(),
            )
            .await;
            return Ok(result);
        }
        let tokens = match crate::runtime::state::service_parity_tools::service_command_tokens(
            &args.command,
        )
        .or_else(|| crate::runtime::state::vault_command::vault_uses_command_tokens(&args.command))
        .map(Ok)
        .unwrap_or_else(|| {
            crate::runtime::metaagent_command_registry::tokenize_command(&args.command)
        }) {
            Ok(tokens) => tokens,
            Err(error) => {
                let result =
                    meta_command_failure_result(&args.command, meta_command_error(error.message()));
                self.audit_meta_run_command(
                    Some(provider_run.id()),
                    &session,
                    &metaagent,
                    &args.command,
                    "invalid",
                    result.payload.clone(),
                )
                .await;
                return Ok(result);
            }
        };
        match crate::runtime::metaagent_command_registry::execution_policy(&tokens) {
            crate::runtime::metaagent_command_registry::MetaCommandExecutionPolicy::Routed => {}
            crate::runtime::metaagent_command_registry::MetaCommandExecutionPolicy::Denied {
                message,
            } => {
                let result =
                    meta_command_failure_result(&args.command, meta_command_error(message));
                self.audit_meta_run_command(
                    Some(provider_run.id()),
                    &session,
                    &metaagent,
                    &args.command,
                    "denied",
                    result.payload.clone(),
                )
                .await;
                return Ok(result);
            }
            crate::runtime::metaagent_command_registry::MetaCommandExecutionPolicy::NotRouted {
                message,
            } => {
                let result =
                    meta_command_failure_result(&args.command, meta_command_error(message));
                self.audit_meta_run_command(
                    Some(provider_run.id()),
                    &session,
                    &metaagent,
                    &args.command,
                    "not_routed",
                    result.payload.clone(),
                )
                .await;
                return Ok(result);
            }
        }
        if self.runtime_state.room_agent_tools_enabled() {
            if let Err(error) = crate::runtime::room_tool_admission::command(&tokens) {
                return Ok(meta_command_failure_result(&args.command, error));
            }
        }
        if !self.runtime_state.room_agent_tools_enabled()
            && meta_command_requires_task_plan(&tokens)
            && metaagent_active_task_plan_is_empty(&session, &metaagent)
        {
            let result =
                meta_command_failure_result(&args.command, meta_task_plan_required_error());
            self.audit_meta_run_command(
                Some(provider_run.id()),
                &session,
                &metaagent,
                &args.command,
                "denied",
                result.payload.clone(),
            )
            .await;
            return Ok(result);
        }
        if let Some(vault_uses) =
            crate::runtime::state::vault_command::vault_uses_command(&args.command)
        {
            let held = self
                .runtime_state
                .hold_until_unlocked(session.id(), metaagent.id())
                .await;
            let result = match held.and(vault_uses) {
                Ok(arguments) => self
                    .runtime_state
                    .vault_uses_for_provider_run(&provider_run, arguments)
                    .await
                    .unwrap_or_else(|error| meta_command_failure_result(&args.command, error)),
                Err(error) => meta_command_failure_result(&args.command, error),
            };
            self.audit_service_command(
                Some(provider_run.id()),
                &session,
                &metaagent,
                &args.command,
                &result,
            )
            .await;
            return Ok(result);
        }
        if let Some(service) =
            crate::runtime::state::service_parity_tools::service_command(&args.command)
        {
            let result = self
                .run_service_command(provider_run.id(), &args.command, service)
                .await;
            self.audit_service_command(
                Some(provider_run.id()),
                &session,
                &metaagent,
                &args.command,
                &result,
            )
            .await;
            return Ok(result);
        }
        if tokens
            .first()
            .is_some_and(|first| first.eq_ignore_ascii_case("goal"))
        {
            let result = self
                .dispatch_meta_goal_command(&session, &metaagent, &args.command, &tokens)
                .await;
            self.audit_meta_run_command(
                Some(provider_run.id()),
                &session,
                &metaagent,
                &args.command,
                if result.ok { "succeeded" } else { "failed" },
                result.payload.clone(),
            )
            .await;
            return Ok(result);
        }
        if let Some(parsed) = crate::transport::runtime_tools::location::command_request(&tokens) {
            let mut result = match parsed {
                Ok(args) => {
                    self.dispatch_owner_kernel_request(provider_run.id(), args)
                        .await
                }
                Err(e) => Err(e),
            }
            .unwrap_or_else(|e| meta_command_failure_result(&args.command, e));
            crate::transport::runtime_tools::location::decimal_degrees(&mut result.payload);
            // Audit the action, never a fix or a route.
            self.audit_meta_run_command(
                Some(provider_run.id()),
                &session,
                &metaagent,
                &args.command,
                if result.ok { "succeeded" } else { "failed" },
                serde_json::Value::Null,
            )
            .await;
            return Ok(result);
        }
        if let Some(parsed) = crate::transport::runtime_tools::camera::command_request(&tokens) {
            let result = match parsed {
                Ok(request_args) => match self
                    .dispatch_owner_kernel_request(provider_run.id(), request_args)
                    .await
                {
                    Ok(result) => result,
                    Err(error) => meta_command_failure_result(&args.command, error),
                },
                Err(error) => meta_command_failure_result(&args.command, error),
            };
            self.audit_meta_run_command(
                Some(provider_run.id()),
                &session,
                &metaagent,
                &args.command,
                if result.ok { "succeeded" } else { "failed" },
                result.payload.clone(),
            )
            .await;
            return Ok(result);
        }
        if let Some(ui) = crate::runtime::state::ui_command(&args.command, &tokens) {
            let result = self
                .run_ui_command(session.id(), metaagent.id(), &args.command, ui)
                .await;
            self.audit_service_command(
                Some(provider_run.id()),
                &session,
                &metaagent,
                &args.command,
                &result,
            )
            .await;
            return Ok(result);
        }
        if tokens.first().map(String::as_str) == Some("prompt") {
            let result = self
                .dispatch_meta_prompt_command(&session, &metaagent, &args.command, &tokens[1..])
                .await?;
            self.audit_meta_run_command(
                Some(provider_run.id()),
                &session,
                &metaagent,
                &args.command,
                if result.ok { "succeeded" } else { "failed" },
                result.payload.clone(),
            )
            .await;
            return Ok(result);
        }
        if tokens.first().map(String::as_str) == Some("agent")
            && tokens.get(1).map(String::as_str) == Some("spawn")
        {
            let result = Box::pin(self.dispatch_meta_agent_spawn_command(
                Some(&provider_run),
                &session,
                &metaagent,
                &args.command,
                &tokens[2..],
            ))
            .await?;
            self.audit_meta_run_command(
                Some(provider_run.id()),
                &session,
                &metaagent,
                &args.command,
                if result.ok { "succeeded" } else { "failed" },
                result.payload.clone(),
            )
            .await;
            return Ok(result);
        }
        if let Some(result) = self
            .dispatch_meta_agent_tree_command(
                Some(&provider_run),
                &session,
                &metaagent,
                &args.command,
                &tokens,
            )
            .await?
        {
            self.audit_meta_run_command(
                Some(provider_run.id()),
                &session,
                &metaagent,
                &args.command,
                if result.ok { "succeeded" } else { "failed" },
                result.payload.clone(),
            )
            .await;
            return Ok(result);
        }
        if let Some(parsed) =
            crate::transport::runtime_tools::phone_surfaces::command_request(&tokens)
        {
            let result = match parsed {
                Ok(request_args) => match self
                    .dispatch_owner_kernel_request(provider_run.id(), request_args)
                    .await
                {
                    Ok(result) => result,
                    Err(error) => meta_command_failure_result(&args.command, error),
                },
                Err(error) => meta_command_failure_result(&args.command, error),
            };
            let audit_payload =
                crate::transport::runtime_tools::phone_surfaces::audit_payload(&tokens, &result);
            self.audit_meta_run_command(
                Some(provider_run.id()),
                &session,
                &metaagent,
                &args.command,
                if result.ok { "succeeded" } else { "failed" },
                audit_payload,
            )
            .await;
            return Ok(result);
        }
        let request = match self
            .unlocked_command_request(&session, &metaagent, &tokens)
            .await
        {
            Ok(request) => request,
            Err(error) => {
                let result = meta_command_failure_result(&args.command, error);
                self.audit_meta_run_command(
                    Some(provider_run.id()),
                    &session,
                    &metaagent,
                    &args.command,
                    "failed",
                    result.payload.clone(),
                )
                .await;
                return Ok(result);
            }
        };
        let command = meta_kernel_command(Some(&provider_run), &metaagent, &request);
        let app_grant = match &request {
            LocalDaemonRequest::GrantAgentExtension(grant) if grant.kind == ExtensionKind::App => {
                Some(grant.clone())
            }
            _ => None,
        };
        let dispatched = match app_grant {
            Some(grant) => match self
                .runtime_state
                .authorize_agent_app_binding(
                    session.id(),
                    metaagent.id(),
                    &grant.agent_ref,
                    &grant.name,
                )
                .await
            {
                // Room mode refuses non-terminal App grants at the router, so
                // the approved permit binds here through the same grant path.
                Ok(crate::runtime::state::AppBindingApproval::Approved(permit))
                    if self.runtime_state.room_agent_tools_enabled() =>
                {
                    self.runtime_state
                        .grant_agent_app(
                            &grant.agent_ref,
                            crate::extension::ExtensionGrant::app(&grant.name),
                            metaagent.owner_user_id(),
                            Some(*permit),
                        )
                        .await
                        .map(|agent| LocalDaemonResponse::AgentExtensionGranted { agent })
                }
                Ok(crate::runtime::state::AppBindingApproval::Approved(_)) => {
                    self.dispatch(command, request).await
                }
                Ok(crate::runtime::state::AppBindingApproval::Denied) => {
                    Err(meta_command_error("App binding was not approved"))
                }
                Ok(crate::runtime::state::AppBindingApproval::TimedOut) => {
                    Err(meta_command_error("App binding approval timed out"))
                }
                Err(error) => Err(error),
            },
            None => self.dispatch(command, request).await,
        };
        let response = match dispatched {
            Ok(response) => response,
            Err(error) => {
                let result = meta_command_failure_result(&args.command, &error);
                self.audit_meta_run_command(
                    Some(provider_run.id()),
                    &session,
                    &metaagent,
                    &args.command,
                    "failed",
                    result.payload.clone(),
                )
                .await;
                // MP-08/MP-11: keep the refusal typed for the MCP/client code
                // projection after recording the normal failed-command audit.
                if matches!(error, DaemonError::UserDomainRefused { .. }) {
                    return Err(error);
                }
                return Ok(result);
            }
        };
        if matches!(response, LocalDaemonResponse::AgentsListed { .. }) {
            self.runtime_state.project_prompt_state(&mut session);
        }
        let result = meta_command_success_result(
            &args.command,
            &response,
            &session,
            &metaagent,
            self.runtime_state.room_agent_tools_enabled(),
        );
        self.audit_meta_run_command(
            Some(provider_run.id()),
            &session,
            &metaagent,
            &args.command,
            "succeeded",
            result.payload.clone(),
        )
        .await;
        Ok(result)
    }

    pub(in crate::runtime::router) async fn dispatch_forwarded_meta_run_command(
        &self,
        context: crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let (mut session, metaagent) = self
            .runtime_state
            .session_agent_snapshot(&context.home_session_id, &context.home_agent_id)?;
        let Some(remote) = metaagent.remote_execution() else {
            return Err(meta_command_error(format!(
                "home agent `{}` is not remote-backed",
                context.home_agent_id
            )));
        };
        if (!metaagent.is_metaagent() && !self.runtime_state.room_agent_tools_enabled())
            || metaagent.session_id() != context.home_session_id
            || remote.leased_agent_id != context.leased_agent_id
            || remote.worker_kernel_id != context.worker_kernel_id
        {
            return Err(meta_command_error(
                "forwarded metaagent context does not match a home remote metaagent",
            ));
        }
        let args = serde_json::from_value::<MetaRunCommandArgs>(arguments).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "runtime_tool_meta.run_command",
                message: format!("invalid tool arguments: {error}"),
            }
        })?;
        // A completion check runs no room command, whatever its family.
        if let Err(error) = self
            .runtime_state
            .refuse_during_completion_check(session.id(), metaagent.id())
        {
            let result = meta_command_failure_result(&args.command, error);
            self.audit_meta_run_command(
                None,
                &session,
                &metaagent,
                &args.command,
                "denied",
                result.payload.clone(),
            )
            .await;
            return Ok(result);
        }
        let tokens = match crate::runtime::state::service_parity_tools::service_command_tokens(
            &args.command,
        )
        .or_else(|| crate::runtime::state::vault_command::vault_uses_command_tokens(&args.command))
        .map(Ok)
        .unwrap_or_else(|| {
            crate::runtime::metaagent_command_registry::tokenize_command(&args.command)
        }) {
            Ok(tokens) => tokens,
            Err(error) => {
                let result =
                    meta_command_failure_result(&args.command, meta_command_error(error.message()));
                self.audit_meta_run_command(
                    None,
                    &session,
                    &metaagent,
                    &args.command,
                    "invalid",
                    result.payload.clone(),
                )
                .await;
                return Ok(result);
            }
        };
        match crate::runtime::metaagent_command_registry::execution_policy(&tokens) {
            crate::runtime::metaagent_command_registry::MetaCommandExecutionPolicy::Routed => {}
            crate::runtime::metaagent_command_registry::MetaCommandExecutionPolicy::Denied {
                message,
            } => {
                let result =
                    meta_command_failure_result(&args.command, meta_command_error(message));
                self.audit_meta_run_command(
                    None,
                    &session,
                    &metaagent,
                    &args.command,
                    "denied",
                    result.payload.clone(),
                )
                .await;
                return Ok(result);
            }
            crate::runtime::metaagent_command_registry::MetaCommandExecutionPolicy::NotRouted {
                message,
            } => {
                let result =
                    meta_command_failure_result(&args.command, meta_command_error(message));
                self.audit_meta_run_command(
                    None,
                    &session,
                    &metaagent,
                    &args.command,
                    "not_routed",
                    result.payload.clone(),
                )
                .await;
                return Ok(result);
            }
        }
        if self.runtime_state.room_agent_tools_enabled() {
            if let Err(error) = crate::runtime::room_tool_admission::command(&tokens) {
                return Ok(meta_command_failure_result(&args.command, error));
            }
        }
        if !self.runtime_state.room_agent_tools_enabled()
            && meta_command_requires_task_plan(&tokens)
            && metaagent_active_task_plan_is_empty(&session, &metaagent)
        {
            let result =
                meta_command_failure_result(&args.command, meta_task_plan_required_error());
            self.audit_meta_run_command(
                None,
                &session,
                &metaagent,
                &args.command,
                "denied",
                result.payload.clone(),
            )
            .await;
            return Ok(result);
        }
        if let Some(vault_uses) =
            crate::runtime::state::vault_command::vault_uses_command(&args.command)
        {
            let result = match vault_uses {
                Ok(arguments) => {
                    let home = crate::transport::relay_peer::RemoteExtensionInvocationContext {
                        home_kernel_id: context.home_kernel_id.clone(),
                        home_session_id: context.home_session_id.clone(),
                        home_agent_id: context.home_agent_id.clone(),
                        leased_agent_id: context.leased_agent_id.clone(),
                        worker_provider_run_id: context.worker_provider_run_id.clone(),
                        worker_kernel_id: Some(context.worker_kernel_id.clone()),
                        worker_machine_id: Some(context.worker_machine_id.clone()),
                    };
                    self.runtime_state
                        .dispatch_forwarded_home_vault_tool_call(
                            home,
                            crate::runtime::state::vault_command::VAULT_USES.to_string(),
                            arguments,
                        )
                        .await
                        .unwrap_or_else(|error| meta_command_failure_result(&args.command, error))
                }
                Err(error) => meta_command_failure_result(&args.command, error),
            };
            self.audit_service_command(None, &session, &metaagent, &args.command, &result)
                .await;
            return Ok(result);
        }
        if let Some(service) =
            crate::runtime::state::service_parity_tools::service_command(&args.command)
        {
            let result = if self.runtime_state.forwarded_peer_is_owners_kernel() {
                let run = crate::provider::projected_leased_provider_run_id(
                    &context.leased_agent_id,
                    &context.worker_provider_run_id,
                );
                self.run_service_command(&run, &args.command, service).await
            } else {
                meta_command_failure_result(
                    &args.command,
                    crate::runtime::kernel_access::error(
                        "only the owner's own workers run service commands on the home kernel",
                    ),
                )
            };
            self.audit_service_command(None, &session, &metaagent, &args.command, &result)
                .await;
            return Ok(result);
        }
        if tokens
            .first()
            .is_some_and(|first| first.eq_ignore_ascii_case("goal"))
        {
            let result = self
                .dispatch_meta_goal_command(&session, &metaagent, &args.command, &tokens)
                .await;
            self.audit_meta_run_command(
                None,
                &session,
                &metaagent,
                &args.command,
                if result.ok { "succeeded" } else { "failed" },
                result.payload.clone(),
            )
            .await;
            return Ok(result);
        }
        if let Some(parsed) = crate::transport::runtime_tools::camera::command_request(&tokens) {
            let result = if self.runtime_state.forwarded_peer_is_owners_kernel() {
                let run = crate::provider::projected_leased_provider_run_id(
                    &context.leased_agent_id,
                    &context.worker_provider_run_id,
                );
                match parsed {
                    Ok(request_args) => {
                        match self.dispatch_owner_kernel_request(&run, request_args).await {
                            Ok(result) => result,
                            Err(error) => meta_command_failure_result(&args.command, error),
                        }
                    }
                    Err(error) => meta_command_failure_result(&args.command, error),
                }
            } else {
                meta_command_failure_result(
                    &args.command,
                    crate::runtime::kernel_access::error(
                        "only the owner's own workers run camera commands on the home kernel",
                    ),
                )
            };
            self.audit_meta_run_command(
                None,
                &session,
                &metaagent,
                &args.command,
                if result.ok { "succeeded" } else { "failed" },
                result.payload.clone(),
            )
            .await;
            return Ok(result);
        }
        if let Some(ui) = crate::runtime::state::ui_command(&args.command, &tokens) {
            let result = if self.runtime_state.forwarded_peer_is_owners_kernel() {
                self.run_ui_command(session.id(), metaagent.id(), &args.command, ui)
                    .await
            } else {
                meta_command_failure_result(
                    &args.command,
                    crate::runtime::kernel_access::error(
                        "only the owner's own workers run UI commands on the home kernel",
                    ),
                )
            };
            self.audit_service_command(None, &session, &metaagent, &args.command, &result)
                .await;
            return Ok(result);
        }
        if tokens.first().map(String::as_str) == Some("prompt") {
            let result = self
                .dispatch_meta_prompt_command(&session, &metaagent, &args.command, &tokens[1..])
                .await?;
            self.audit_meta_run_command(
                None,
                &session,
                &metaagent,
                &args.command,
                if result.ok { "succeeded" } else { "failed" },
                result.payload.clone(),
            )
            .await;
            return Ok(result);
        }
        if tokens.first().map(String::as_str) == Some("agent")
            && tokens.get(1).map(String::as_str) == Some("spawn")
        {
            let result = Box::pin(self.dispatch_meta_agent_spawn_command(
                None,
                &session,
                &metaagent,
                &args.command,
                &tokens[2..],
            ))
            .await?;
            self.audit_meta_run_command(
                None,
                &session,
                &metaagent,
                &args.command,
                if result.ok { "succeeded" } else { "failed" },
                result.payload.clone(),
            )
            .await;
            return Ok(result);
        }
        if let Some(result) = self
            .dispatch_meta_agent_tree_command(None, &session, &metaagent, &args.command, &tokens)
            .await?
        {
            self.audit_meta_run_command(
                None,
                &session,
                &metaagent,
                &args.command,
                if result.ok { "succeeded" } else { "failed" },
                result.payload.clone(),
            )
            .await;
            return Ok(result);
        }
        if let Some(parsed) =
            crate::transport::runtime_tools::phone_surfaces::command_request(&tokens)
        {
            let result = match parsed {
                Ok(request_args) => match self
                    .dispatch_forwarded_kernel_request(&context, request_args)
                    .await
                {
                    Ok(result) => result,
                    Err(error) => meta_command_failure_result(&args.command, error),
                },
                Err(error) => meta_command_failure_result(&args.command, error),
            };
            let audit_payload =
                crate::transport::runtime_tools::phone_surfaces::audit_payload(&tokens, &result);
            self.audit_meta_run_command(
                None,
                &session,
                &metaagent,
                &args.command,
                if result.ok { "succeeded" } else { "failed" },
                audit_payload,
            )
            .await;
            return Ok(result);
        }
        let request = match self
            .meta_command_request(&session, &metaagent, &tokens)
            .await
        {
            Ok(request) => request,
            Err(error) => {
                let result = meta_command_failure_result(&args.command, error);
                self.audit_meta_run_command(
                    None,
                    &session,
                    &metaagent,
                    &args.command,
                    "failed",
                    result.payload.clone(),
                )
                .await;
                return Ok(result);
            }
        };
        let command = meta_kernel_command(None, &metaagent, &request);
        let response = match self.dispatch(command, request).await {
            Ok(response) => response,
            Err(error) => {
                let result = meta_command_failure_result(&args.command, error);
                self.audit_meta_run_command(
                    None,
                    &session,
                    &metaagent,
                    &args.command,
                    "failed",
                    result.payload.clone(),
                )
                .await;
                return Ok(result);
            }
        };
        if matches!(response, LocalDaemonResponse::AgentsListed { .. }) {
            self.runtime_state.project_prompt_state(&mut session);
        }
        let result = meta_command_success_result(
            &args.command,
            &response,
            &session,
            &metaagent,
            self.runtime_state.room_agent_tools_enabled(),
        );
        self.audit_meta_run_command(
            None,
            &session,
            &metaagent,
            &args.command,
            "succeeded",
            result.payload.clone(),
        )
        .await;
        Ok(result)
    }

    async fn audit_meta_run_command(
        &self,
        provider_run_id: Option<&str>,
        session: &crate::session::RuntimeSession,
        metaagent: &crate::agent::AgentInstance,
        command: &str,
        status: &str,
        result: serde_json::Value,
    ) {
        let timestamp_ms = crate::session::unix_epoch_ms();
        let causation_id = provider_run_id.unwrap_or_else(|| metaagent.id());
        let correlation_id = format!("metaagent:{}:command:{timestamp_ms}", metaagent.id());
        let display_command = redacted_meta_command_for_payload(command);
        if let Err(error) = self.runtime_state.append_metaagent_command_audit_event(
            metaagent.id(),
            serde_json::json!({
                "session_id": session.id(),
                "user_id": metaagent.owner_user_id(),
                "metaagent_id": metaagent.id(),
                "provider_run_id": provider_run_id,
                "command": display_command,
                "status": status,
                "result": result,
                "causation_id": causation_id,
                "correlation_id": correlation_id,
                "timestamp_ms": timestamp_ms,
            }),
        ) {
            crate::logging::warn_with_fields(
                "metaagent.audit",
                "failed to persist metaagent command audit",
                serde_json::json!({
                    "session_id": session.id(),
                    "metaagent_id": metaagent.id(),
                    "command": display_command,
                    "status": status,
                    "error": error.to_string(),
                }),
            );
        }
    }

    async fn dispatch_meta_prompt_command(
        &self,
        session: &crate::session::RuntimeSession,
        metaagent: &crate::agent::AgentInstance,
        command: &str,
        args: &[String],
    ) -> Result<RuntimeToolResult, DaemonError> {
        if args.len() < 2 {
            return Ok(meta_command_failure_result(
                command,
                meta_command_error("usage: prompt <owned-agent-ref> <prompt text>"),
            ));
        }
        let target = match self
            .resolve_owned_regular_agent(session.id(), metaagent, &args[0])
            .await
        {
            Ok(target) => target,
            Err(error) => return Ok(meta_command_failure_result(command, error)),
        };
        if let Err(error) = self
            .runtime_state
            .authorize_agent_control(metaagent, &target)
        {
            return Ok(meta_command_failure_result(command, error));
        }
        if let Some(flag) = args[1..]
            .iter()
            .find(|arg| matches!(arg.as_str(), "--wait" | "--show-reply" | "--show-summary"))
        {
            return Ok(meta_command_failure_result(
                command,
                meta_command_error(format!(
                    "Meta-mode prompt delegation does not support blocking reply flags (`{flag}`); use events and turn_overview"
                )),
            ));
        }
        let prompt = args[1..].join(" ");
        let attachment_id = match self
            .ensure_metaagent_command_attachment(session.id(), metaagent)
            .await
        {
            Ok(attachment_id) => attachment_id,
            Err(error) => return Ok(meta_command_failure_result(command, error)),
        };
        let mut result = match self
            .runtime_state
            .submit_metaagent_command_prompt(
                session.id(),
                metaagent,
                &attachment_id,
                target.id(),
                prompt,
            )
            .await
        {
            Ok(result) => result,
            Err(error) => return Ok(meta_command_failure_result(command, error)),
        };
        if let Some(payload) = result.payload.as_object_mut() {
            payload.insert(
                "command".to_string(),
                serde_json::Value::String(command.to_string()),
            );
            payload.insert(
                "target_agent_id".to_string(),
                serde_json::Value::String(target.id().to_string()),
            );
            payload.insert(
                "target_agent_ref".to_string(),
                serde_json::Value::String(target.agent_ref().to_string()),
            );
        }
        Ok(result)
    }

    pub(super) async fn dispatch_meta_agent_spawn_command(
        &self,
        provider_run: Option<&crate::provider::RuntimeProviderRun>,
        session: &crate::session::RuntimeSession,
        metaagent: &crate::agent::AgentInstance,
        command: &str,
        args: &[String],
    ) -> Result<RuntimeToolResult, DaemonError> {
        let mut spawn = match parse_meta_agent_spawn_args(args, session) {
            Ok(spawn) => spawn,
            Err(error) => return Ok(meta_command_failure_result(command, error)),
        };
        // `--room` with `--kernel` names a room on that kernel; this kernel's own name keeps the
        // spawn here. Without `--room` another kernel's reference stays: a sub-agent runs there.
        if let Some(room) = spawn.room.clone() {
            if let Some(kernel) = spawn.kernel_ref.take() {
                match self.runtime_state.resolve_peer_kernel(&kernel).await {
                    Ok(Some(kernel)) => {
                        if spawn.deadline.is_some() {
                            return Ok(meta_command_failure_result(
                                command,
                                meta_command_error(
                                    "only the owner sets a deadline on a peer of another kernel",
                                ),
                            ));
                        }
                        return Ok(self
                            .spawn_peer_on_kernel(metaagent, command, &kernel, room, spawn)
                            .await);
                    }
                    Ok(None) => {}
                    Err(error) => return Ok(meta_command_failure_result(command, error)),
                }
            }
        }

        // A guest of this room reaches no other room: every one reads as missing.
        if spawn
            .room
            .as_deref()
            .is_some_and(|room| room != session.id())
            && self.runtime_state.drives_as_room_guest(session, metaagent)
        {
            return Ok(meta_command_failure_result(
                command,
                crate::runtime::room_tool_admission::denied("the room for the peer does not exist"),
            ));
        }

        if let Some(reference) = spawn.slice_ref.as_deref() {
            match self.runtime_state.resolve_spawn_slice(
                reference,
                metaagent.id(),
                metaagent.owner_user_id(),
            ) {
                Ok(slice) => spawn.slice_ref = Some(slice.id),
                Err(error) => return Ok(meta_command_failure_result(command, error)),
            }
        }

        let target_room = match spawn.room.as_deref() {
            Some(room) => match self.runtime_state.resolve_session_ref_id(room, None).await {
                Ok(room) => Some(room),
                Err(error) => return Ok(meta_command_failure_result(command, error)),
            },
            None => None,
        };
        // A spawn in the caller's own room is a sub-agent, so `--room` never names that room.
        if target_room.as_deref() == Some(session.id()) {
            return Ok(meta_command_failure_result(
                command,
                meta_command_error(
                    "usage: agent spawn --room names another room of yours (see `room list`); to create an agent in this room omit --room, it becomes your sub-agent",
                ),
            ));
        }
        if target_room.is_some() && spawn.no_follow {
            return Ok(meta_command_failure_result(
                command,
                meta_command_error("your sub-agent reports to you automatically; omit --no-follow"),
            ));
        }

        let mut created_slice = None;
        if let Some(slice_create) = spawn.slice_create.take() {
            // The slice runs on this machine; refuse a named other machine before anything is set up.
            if let Err(error) = self.runtime_state.refuse_unhostable_slice_worker(
                spawn.kernel_ref.as_deref(),
                &crate::slice::SliceBackendKind::LocalDocker,
            ) {
                return Ok(meta_command_failure_result(command, error));
            }
            let worktree_id = spawn
                .worktree_id
                .clone()
                .or_else(|| metaagent.worktree_id().map(str::to_string))
                .unwrap_or_else(|| session.worktree_id().to_string());
            let development = match self
                .runtime_state
                .slice_development_selection_for_session(session, &worktree_id)
            {
                Ok(development) => development,
                // The refusal names the directory and the next step; show it without the wrapper.
                Err(DaemonError::ManagedContext {
                    operation, message, ..
                }) => {
                    return Ok(meta_command_failure_result(
                        command,
                        DaemonError::LocalTransport { operation, message },
                    ))
                }
                Err(error) => return Ok(meta_command_failure_result(command, error)),
            };
            let create_request = LocalDaemonRequest::CreateSlice(CreateSliceRequest {
                source_slice_ref: None,
                name: metaagent_spawn_slice_name(spawn.alias.as_deref()),
                backend: crate::slice::SliceBackendKind::LocalDocker,
                os: "linux".to_string(),
                display_mode: slice_create.display_mode,
                display_backend: Default::default(),
                workspace_id: Some(session.workspace_id().to_string()),
                worktree_id: Some(worktree_id.clone()),
                workspace_mount: Some(worktree_id.clone()),
                development: Some(development),
                worker_kernel_ref: spawn.kernel_ref.clone(),
                display_url: None,
                provider_auth: Vec::new(),
                from_saved_state: None,
                base: None,
            });
            let create_response = match Box::pin(self.dispatch(
                meta_kernel_command(provider_run, metaagent, &create_request),
                create_request,
            ))
            .await
            {
                Ok(response) => response,
                Err(error) => return Ok(meta_command_failure_result(command, error)),
            };
            let slice = match create_response {
                LocalDaemonResponse::SliceCreated { slice } => slice,
                other => {
                    return Ok(meta_command_failure_result(
                        command,
                        meta_command_error(format!("unexpected slice create response: {other:?}")),
                    ));
                }
            };
            let start_request = LocalDaemonRequest::StartSlice(SliceRefRequest {
                slice_ref: slice.id.clone(),
                interactive: false,
            });
            let start_response = match Box::pin(self.dispatch(
                meta_kernel_command(provider_run, metaagent, &start_request),
                start_request,
            ))
            .await
            {
                Ok(response) => response,
                Err(error) => {
                    self.runtime_state.cleanup_unused_agent_slice(&slice).await;
                    return Ok(meta_command_failure_result(command, error));
                }
            };
            let slice = match start_response {
                LocalDaemonResponse::SliceStarted { slice } => slice,
                other => {
                    return Ok(meta_command_failure_result(
                        command,
                        meta_command_error(format!("unexpected slice start response: {other:?}")),
                    ));
                }
            };
            spawn.slice_ref = Some(slice.id.clone());
            spawn.kernel_ref = None;
            created_slice = Some(slice);
        }

        // A reference to this kernel creates a local child: only another kernel decides the folder.
        let kernel_ref = if spawn.slice_ref.is_some() {
            None
        } else {
            match self.runtime_state.settle_kernel_ref(spawn.kernel_ref).await {
                Ok(kernel_ref) => kernel_ref,
                Err(error) => return Ok(meta_command_failure_result(command, error)),
            }
        };
        let same_provider = spawns_same_provider(spawn.provider.as_deref(), metaagent);
        let same_model = same_provider
            && spawn
                .model
                .as_deref()
                .is_none_or(|model| Some(model) == metaagent.model());
        let spawn_provider = spawn
            .provider
            .unwrap_or_else(|| metaagent.provider().to_string());
        let spawn_account_profile = spawn.account_profile.or_else(|| {
            same_provider
                .then(|| metaagent.account_profile().map(str::to_string))
                .flatten()
        });
        let model_named = spawn.model.is_some();
        let spawn_model = spawn.model.or_else(|| {
            same_provider
                .then(|| metaagent.model().map(str::to_string))
                .flatten()
        });
        let spawn_service_tier = same_provider
            .then(|| metaagent.service_tier().map(str::to_string))
            .flatten();
        let spawn_owner_user_id = target_room
            .as_deref()
            .filter(|room| *room != session.id())
            .map(|room| {
                self.runtime_state
                    .owner_identity_in(room, metaagent.owner_user_id())
            })
            .unwrap_or_else(|| metaagent.owner_user_id().to_string());
        let spawn_effort = if let Some(explicit) = spawn.effort {
            Some(explicit)
        } else if same_provider && metaagent.effort().is_some() {
            if kernel_ref.is_none() && spawn.slice_ref.is_none() {
                match self
                    .runtime_state
                    .resolve_new_agent_selection(
                        &spawn_owner_user_id,
                        &spawn_provider,
                        spawn_account_profile.as_deref(),
                        spawn_model.clone(),
                        if model_named {
                            crate::runtime::state::ModelSource::Named
                        } else {
                            crate::runtime::state::ModelSource::Kept
                        },
                        metaagent.effort().map(str::to_string),
                        crate::runtime::state::ModelSource::Inherited,
                        spawn_service_tier.clone(),
                        crate::runtime::state::ModelSource::Inherited,
                    )
                    .await
                {
                    Ok((_, resolved_effort, _)) => resolved_effort,
                    Err(error) => {
                        if let Some(slice) = &created_slice {
                            self.runtime_state.cleanup_unused_agent_slice(slice).await;
                        }
                        return Ok(meta_command_failure_result(command, error));
                    }
                }
            } else {
                same_model
                    .then(|| metaagent.effort().map(str::to_string))
                    .flatten()
            }
        } else {
            None
        };
        let request = LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
            instructions: spawn.instructions,
            initial_task: spawn.initial_task,
            peer_spawn: None,
            max_context_tokens: spawn.max_context_tokens,
            no_subscribe: false,
            session_id: target_room
                .clone()
                .unwrap_or_else(|| session.id().to_string()),
            alias: spawn.alias,
            provider: Some(spawn_provider),
            // The account profile is the caller's choice, not an authority limit.
            account_profile: spawn_account_profile,
            model: spawn_model,
            effort: spawn_effort,
            service_tier: spawn_service_tier,
            // Omitted, the child takes the parent's effective limit where it is created.
            execution_mode: None,
            permission_level: spawn.permission_level,
            // The parent's folder is a path on this machine: a child on another kernel that
            // names no folder starts where that kernel starts its agents.
            worktree_id: spawn.worktree_id.or_else(|| {
                (target_room.is_none() && kernel_ref.is_none())
                    .then(|| metaagent.worktree_id().map(str::to_string))
                    .flatten()
            }),
            kernel_ref,
            slice_ref: spawn.slice_ref,
            worktree_placement: spawn.worktree_placement,
            metaagent: false,
        });
        let mut spawn_command = meta_kernel_command(provider_run, metaagent, &request);
        spawn_command.idempotency_key = spawn.command_id.clone();
        // Use the owner's identity as the destination Room knows it.
        if let Some(room) = target_room.as_deref().filter(|room| *room != session.id()) {
            spawn_command.caller.user_id = Some(
                self.runtime_state
                    .owner_identity_in(room, metaagent.owner_user_id()),
            );
        }
        let response = match Box::pin(self.dispatch(spawn_command, request)).await {
            Ok(response) => response,
            Err(error) => {
                if let Some(slice) = &created_slice {
                    self.runtime_state.cleanup_unused_agent_slice(slice).await;
                }
                return Ok(meta_command_failure_result(command, error));
            }
        };
        if let (Some(after), LocalDaemonResponse::AgentSpawned { agent, .. }) =
            (spawn.deadline, &response)
        {
            if let Err(error) = self
                .arm_child_deadline(provider_run, metaagent, agent, after)
                .await
            {
                return Ok(meta_command_failure_result(command, error));
            }
        }
        let mut result = meta_command_success_result(
            command,
            &response,
            session,
            metaagent,
            self.runtime_state.room_agent_tools_enabled(),
        );
        if let LocalDaemonResponse::AgentSpawned { agent, .. } = &response {
            // Read after the deadline was armed above, so the answer states it.
            let facts = match self.runtime_state.spawned_agent_facts(agent).await {
                Ok(facts) => facts,
                Err(error) => return Ok(meta_command_failure_result(command, error)),
            };
            result.payload["response"]["agent"] = summarize_spawned_agent(agent, &facts);
        }
        if let Some(slice) = created_slice {
            if let Some(payload) = result.payload.as_object_mut() {
                payload.insert("created_slice".to_string(), serde_json::json!(slice));
            }
        }
        Ok(result)
    }

    /// `agent spawn --room <room> --kernel <kernel>`: an ordinary agent in a room on another
    /// kernel of the owner, with the same defaults and the same follow a peer on this kernel
    /// gets, unless the caller says --no-follow.
    async fn spawn_peer_on_kernel(
        &self,
        metaagent: &crate::agent::AgentInstance,
        command: &str,
        kernel: &str,
        room: String,
        spawn: MetaAgentSpawnArgs,
    ) -> RuntimeToolResult {
        let same_provider = spawns_same_provider(spawn.provider.as_deref(), metaagent);
        let same_model = same_provider
            && spawn
                .model
                .as_deref()
                .is_none_or(|model| Some(model) == metaagent.model());
        let inherited =
            |value: Option<&str>| same_provider.then(|| value.map(str::to_string)).flatten();
        let request = crate::runtime::state::peer_agent_outbound::RoomPeerSpawn {
            room,
            provider: spawn
                .provider
                .unwrap_or_else(|| metaagent.provider().to_string()),
            account_profile: spawn
                .account_profile
                .or_else(|| inherited(metaagent.account_profile())),
            model: spawn.model.or_else(|| inherited(metaagent.model())),
            effort: spawn.effort.or_else(|| {
                same_model
                    .then(|| metaagent.effort().map(str::to_string))
                    .flatten()
            }),
            alias: spawn.alias,
            prompt: spawn.initial_task,
            permission_level: spawn
                .permission_level
                .or(metaagent.permission_level_override()),
            command_id: spawn.command_id,
            follow: !spawn.no_follow,
        };
        match self
            .runtime_state
            .spawn_room_peer(metaagent, kernel, request)
            .await
        {
            Ok(spawned) => RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({
                    "command": command,
                    "response": {"spawned": {"kernel": spawned.agent.kernel_id, "room": spawned.agent.room_id, "agent": spawned.agent.agent_id, "alias": spawned.alias, "duplicate": spawned.duplicate}},
                    "follow_registration_id": spawned.follow_registration_id,
                    "lifetime": PEER_LIFETIME,
                }),
            },
            Err(error) => meta_command_failure_result(command, error),
        }
    }

    /// Rows 1139–1141: a `files`, `notifications` or `machines` command, run as the agent's own
    /// service request; a refusal is the command's failed result.
    async fn run_service_command(
        &self,
        run_id: &str,
        command: &str,
        service: Result<(&'static str, serde_json::Value), DaemonError>,
    ) -> RuntimeToolResult {
        let outcome = match service {
            Ok((family, arguments)) => {
                self.dispatch_service_parity_tool(run_id, family, arguments)
                    .await
            }
            Err(error) => Err(error),
        };
        outcome.unwrap_or_else(|error| meta_command_failure_result(command, error))
    }

    /// A service command's audit names the command and its outcome, not its result: an inbox or
    /// process listing an agent repeats would otherwise grow durable state without bound.
    async fn audit_service_command(
        &self,
        provider_run_id: Option<&str>,
        session: &crate::session::RuntimeSession,
        metaagent: &crate::agent::AgentInstance,
        command: &str,
        result: &RuntimeToolResult,
    ) {
        let summary = match result.payload.get("error") {
            Some(error) if !result.ok => serde_json::json!({ "ok": false, "error": error }),
            _ => serde_json::json!({ "ok": result.ok }),
        };
        self.audit_meta_run_command(
            provider_run_id,
            session,
            metaagent,
            command,
            if result.ok { "succeeded" } else { "failed" },
            summary,
        )
        .await;
    }

    /// Rows 883/908: `ui changes` and `ui batch`, run as the agent's own UI tool calls without
    /// adding catalog entries.
    async fn run_ui_command(
        &self,
        session_id: &str,
        agent_id: &str,
        command: &str,
        ui: Result<(&'static str, serde_json::Value), DaemonError>,
    ) -> RuntimeToolResult {
        let outcome = match ui {
            Ok((tool, arguments)) => {
                if crate::runtime::state::locked_turn::tool_waits(tool) {
                    if let Err(error) = self
                        .runtime_state
                        .hold_until_unlocked(session_id, agent_id)
                        .await
                    {
                        return meta_command_failure_result(command, error);
                    }
                }
                self.runtime_state
                    .ui_room_command(session_id, agent_id, tool, arguments)
                    .await
            }
            Err(error) => Err(error),
        };
        outcome.unwrap_or_else(|error| meta_command_failure_result(command, error))
    }

    /// `trigger notification <source> [prompt]`, `trigger add schedule …` and `trigger remove <id>`:
    /// an agent acts on its own triggers only, so the request never carries an agent argument.
    async fn meta_trigger_request(
        &self,
        session: &crate::session::RuntimeSession,
        actor: &crate::agent::AgentInstance,
        args: &[String],
    ) -> Result<LocalDaemonRequest, DaemonError> {
        if args
            .iter()
            .any(|arg| arg == "--agent" || arg.starts_with("--agent="))
        {
            return Err(meta_command_error(
                "an agent subscribes only itself; the command takes no agent argument",
            ));
        }
        match args.first().map(String::as_str) {
            Some("notification") => {
                let (source, prompt) = self
                    .runtime_state
                    .choose_notification_source(
                        session.owner_user_id(),
                        actor.owner_user_id(),
                        session.id(),
                        &args[1..],
                    )
                    .await?;
                Ok(LocalDaemonRequest::CreateAgentTrigger(
                    crate::local::CreateAgentTriggerRequest {
                        session_id: session.id().to_string(),
                        agent_id: actor.id().to_string(),
                        source: crate::local::AgentTriggerSourceRequest::Notification {
                            source,
                            options: Vec::new(),
                            once: false,
                        },
                        busy_policy: None,
                        prompt,
                    },
                ))
            }
            Some("add") if args.get(1).map(String::as_str) == Some("schedule") => {
                let (source, prompt) = super::own_schedule::own_schedule(&args[2..])?;
                Ok(LocalDaemonRequest::CreateAgentTrigger(
                    crate::local::CreateAgentTriggerRequest {
                        session_id: session.id().to_string(),
                        agent_id: actor.id().to_string(),
                        source,
                        busy_policy: None,
                        prompt,
                    },
                ))
            }
            Some("remove") => {
                let [_, trigger_id] = args else {
                    return Err(meta_command_error("usage: trigger remove <trigger-id>"));
                };
                if !session
                    .agent_triggers()
                    .iter()
                    .any(|t| t.id() == trigger_id && t.agent_id() == actor.id())
                {
                    return Err(meta_command_error("an agent removes only its own triggers"));
                }
                Ok(LocalDaemonRequest::DeleteAgentTrigger(
                    crate::local::DeleteAgentTriggerRequest {
                        session_id: session.id().to_string(),
                        trigger_id: trigger_id.clone(),
                    },
                ))
            }
            _ => Err(meta_command_error(
                "usage: trigger notification <source> [prompt] | trigger add schedule (--every <N>m | --cron '<expr>' [--timezone <zone>]) [--prompt <text>] | trigger list | trigger remove <trigger-id>",
            )),
        }
    }

    /// The request a room command stands for, once the phone lets a spoken turn do it.
    async fn unlocked_command_request(
        &self,
        session: &crate::session::RuntimeSession,
        metaagent: &crate::agent::AgentInstance,
        tokens: &[String],
    ) -> Result<LocalDaemonRequest, DaemonError> {
        let request = self
            .meta_command_request(session, metaagent, tokens)
            .await?;
        self.runtime_state
            .hold_request_until_unlocked(session.id(), metaagent.id(), &request)
            .await?;
        Ok(request)
    }

    async fn meta_command_request(
        &self,
        session: &crate::session::RuntimeSession,
        metaagent: &crate::agent::AgentInstance,
        tokens: &[String],
    ) -> Result<LocalDaemonRequest, DaemonError> {
        let Some(command) = tokens.first().map(String::as_str) else {
            return Err(meta_command_error("empty Meta-mode command"));
        };
        match command {
            "provider" => {
                if self.runtime_state.drives_as_room_guest(session, metaagent)
                    || !self.runtime_state.acts_for_kernel_owner(metaagent.owner_user_id()) {
                    return Err(crate::runtime::room_tool_admission::denied("Use an agent with the owner's kernel access to manage provider accounts"));
                }
                super::provider_accounts::account_copy_request(tokens)
            },
            "agent" => {
                let agents = self.runtime_state.session_agents(session.id());
                meta_agent_request(
                    session,
                    metaagent,
                    &tokens[1..],
                    &agents,
                    self.runtime_state.room_agent_tools_enabled(),
                )
            }
            "workflow" => {
                let agents = self.runtime_state.session_agents(session.id());
                meta_workflow_request(
                    session,
                    metaagent,
                    &tokens[1..],
                    &agents,
                    self.runtime_state.room_agent_tools_enabled(),
                )
            }
            "room" | "session" if self.runtime_state.room_agent_tools_enabled() => {
                super::room_lifecycle::meta_room_request(session, tokens)
            }
            "room" | "session" => Err(meta_command_error(
                "agents in Meta mode stay in their session; Room agents create and delete Rooms with `room create` and `room delete`",
            )),
            "slice" => meta_slice_request(&tokens[1..]),
            "environment" => meta_environment_request(session, &tokens[1..], |from| {
                self.runtime_state
                    .environment_source(from)
                    .map(|(kernel_id, _)| kernel_id)
            }),
            "trigger" => {
                self.meta_trigger_request(session, metaagent, &tokens[1..])
                    .await
            }
            "mcp" => {
                let agents = self.runtime_state.session_agents(session.id());
                meta_extension_request(
                    session,
                    metaagent,
                    ExtensionKind::Mcp,
                    "mcp",
                    &tokens[1..],
                    &agents,
                )
            }
            "skills" => super::request::meta_skills_request(session, metaagent, &tokens[1..]),
            "extension" | "extensions"
                if matches!(tokens.get(1).map(String::as_str), Some("grant" | "revoke"))
                    && tokens.get(2).map(String::as_str) == Some("app") =>
            {
                let agents = self.runtime_state.session_agents(session.id());
                let request = meta_app_binding_request(
                    session,
                    metaagent,
                    &tokens[1..],
                    &agents,
                    self.runtime_state.room_agent_tools_enabled(),
                )?;
                Ok(request)
            }
            "extension" | "extensions" => meta_extension_import_request(session, &tokens[1..]),
            "credential" | "credentials" => {
                meta_credential_request(session, metaagent, &tokens[1..])
            }
            other => Err(meta_command_error(format!(
                "`{other}` is registered but not implemented by the Meta-mode command router"
            ))),
        }
    }

    pub(super) async fn ensure_metaagent_command_attachment(
        &self,
        session_id: &str,
        metaagent: &crate::agent::AgentInstance,
    ) -> Result<String, DaemonError> {
        let client_id = metaagent_command_client_id(metaagent.id());
        if let Some(attachment) = self
            .runtime_state
            .client_attachment_for_session(&client_id, session_id)
        {
            return Ok(attachment.id().to_string());
        }
        let request = LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
            session_id: session_id.to_string(),
            client_id,
            capability_level: ClientCapabilityLevel::AutomationOnly,
        });
        let command = meta_kernel_command_without_request(metaagent, &request);
        match self.dispatch(command, request).await? {
            LocalDaemonResponse::SessionAttached { attachment } => Ok(attachment.id().to_string()),
            other => Err(DaemonError::LocalTransport {
                operation: "runtime_tool_meta.run_command",
                message: format!("unexpected attachment response: {other:?}"),
            }),
        }
    }

    pub(super) async fn resolve_owned_regular_agent(
        &self,
        session_id: &str,
        metaagent: &crate::agent::AgentInstance,
        reference: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agents = self.runtime_state.session_agents(session_id);
        if self.runtime_state.room_agent_tools_enabled() {
            return crate::runtime::room_tool_admission::resolve_agent(
                &agents,
                metaagent.session_id(),
                reference,
            )
            .cloned();
        }
        let owned_agents = agents
            .into_iter()
            .filter(|agent| {
                !agent.is_metaagent() && agent.parent_agent_id() == Some(metaagent.id())
            })
            .collect::<Vec<_>>();
        owned_agents
            .iter()
            .find(|agent| {
                agent.id() == reference
                    || agent.agent_ref() == reference
                    || agent.alias() == Some(reference)
            })
            .cloned()
            .ok_or_else(|| {
                meta_command_error(owned_regular_agent_error_message(reference, &owned_agents))
            })
    }
}

//! MP-08/MP-10/MP-11: HTTP is another input to the kernel's trigger dispatcher.
use super::agent_trigger_runtime_state::AgentTriggerFiring;
use super::*;
use crate::local::{AgentTriggerInvocation, LocalDaemonResponse};

impl KernelRuntimeState {
    pub async fn create_http_agent_trigger(
        &self,
        request: crate::local::CreateAgentTriggerRequest,
        caller: &str,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let agent = self.owned.ensure_agent_prompt_access(
            &request.agent_id,
            caller,
            "create agent trigger",
        )?;
        if agent.session_id() != request.session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: request.session_id,
                agent_id: request.agent_id,
            });
        }
        let crate::local::AgentTriggerSourceRequest::Http {
            route,
            methods,
            parser,
            mode,
            sync_timeout_ms,
            poll_ms,
            input_schema,
        } = request.source
        else {
            return Err(http_error("only an HTTP source creates an HTTP trigger"));
        };
        let options = crate::session::AgentHttpOptions::from_request(
            crate::session::AgentHttpOptionsRequest {
                route,
                methods,
                parser,
                mode,
                sync_timeout_ms,
                poll_ms,
                input_schema,
            },
        )
        .map_err(|message| DaemonError::LocalTransport {
            operation: "agent trigger create",
            message,
        })?;
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .map_err(|e| http_error(format!("cannot reserve a loopback port: {e}")))?;
        let port = listener
            .local_addr()
            .map_err(|e| http_error(e.to_string()))?
            .port();
        let port = std::num::NonZeroU16::new(port)
            .ok_or_else(|| http_error("cannot reserve a valid loopback port"))?;
        drop(listener);
        let (trigger, session) = self.owned.change_trigger(
            &request.session_id,
            "agent_trigger_created",
            |sessions| {
                sessions.create_agent_http_trigger(
                    &request.session_id,
                    &request.agent_id,
                    caller,
                    port,
                    options,
                    request
                        .busy_policy
                        .unwrap_or(crate::session::AgentTriggerBusyPolicy::Queue),
                    request.prompt,
                )
            },
        )?;
        if let Err(error) = self
            .start_agent_trigger_gateway(&request.session_id, &trigger)
            .await
        {
            self.owned.change_trigger(
                &request.session_id,
                "agent_trigger_gateway_failed",
                |sessions| sessions.delete_agent_trigger(&request.session_id, trigger.id()),
            )?;
            return Err(error);
        }
        Ok(LocalDaemonResponse::AgentTriggerCreated { trigger, session })
    }

    pub async fn invoke_agent_trigger(
        &self,
        request: crate::local::InvokeAgentTriggerRequest,
        caller: &str,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.ensure_agent_trigger_access(
            &request.session_id,
            &request.trigger_id,
            caller,
            "invoke agent trigger",
        )?;
        let response = |invocation| LocalDaemonResponse::AgentTriggerInvoked { invocation };
        let from_page = request.visitor.is_some();
        let mut payload = serde_json::json!({ "input": request.input });
        if let Some(http) = request.http {
            payload["http"] = serde_json::json!({
                "body_base64": http.body_base64,
                "content_type": http.content_type,
            });
        }
        if !http_invocation_payload_fits(&payload) {
            return Ok(response(AgentTriggerInvocation::PayloadTooLarge));
        }
        let session = self.owned.session_store.get_session(&request.session_id)?;
        let trigger = session
            .agent_triggers()
            .iter()
            .find(|t| t.id() == request.trigger_id)
            .ok_or_else(|| http_error("the HTTP trigger no longer exists"))?;
        let Some(options) = trigger.http_options() else {
            return Err(http_error("only HTTP triggers accept an HTTP invocation"));
        };
        if !trigger.enabled() {
            return Ok(response(AgentTriggerInvocation::Disabled));
        }
        if let Err(message) = options.check_input(&payload["input"]) {
            return Ok(response(AgentTriggerInvocation::InvalidInput { message }));
        }
        if !self.trigger_agent_online(&request.session_id, trigger.agent_id()) {
            return Ok(response(AgentTriggerInvocation::Offline));
        }
        let store = &self.owned.durable_state_store;
        let known = match request.visitor {
            Some(value) => store
                .trigger_visitor(&request.session_id, &request.trigger_id, &value)?
                .map(|visitor| (value, visitor)),
            None => None,
        };
        // A program is a visitor of its own for each request: it reads that answer only.
        let (value, visitor) = match known {
            Some(known) => known,
            None => store.new_trigger_visitor(&request.session_id, &request.trigger_id)?,
        };
        let answerer = if from_page {
            use super::agent_trigger_visitor_agents::VisitorAnswerer;
            match self
                .agent_for_visitor(&request.session_id, trigger, &visitor)
                .await?
            {
                VisitorAnswerer::Own(agent) => agent,
                VisitorAnswerer::Refused(_) => {
                    return Ok(response(AgentTriggerInvocation::VisitorsRefused))
                }
                VisitorAnswerer::Busy => return Ok(response(AgentTriggerInvocation::Busy)),
            }
        } else {
            trigger.agent_id().to_string()
        };
        let (active, queued) = self
            .owned
            .prompt_state_owner
            .state_parts(&session, &answerer);
        if active
            .iter()
            .chain(queued.iter())
            .filter(|p| p.agent_trigger_id() == Some(trigger.id()))
            .count()
            >= 10
        {
            return Ok(response(AgentTriggerInvocation::Busy));
        }
        let Some(mut dispatch) = self.owned.session_store.write().claim_input_agent_trigger(
            &request.session_id,
            &request.trigger_id,
            crate::session::TriggerInputKind::Http,
            payload,
        )?
        else {
            return Ok(response(AgentTriggerInvocation::Busy));
        };
        dispatch.agent_id = answerer;
        dispatch.sender =
            Some(crate::durable_state::trigger_visitors::VisitorSender { visitor, from_page });
        let now = crate::session::unix_epoch_ms();
        let result = self.fire_agent_trigger(&dispatch).await;
        let reason = if result.is_err() {
            "agent_trigger_refused"
        } else {
            "agent_trigger_invoked"
        };
        let settled = self
            .owned
            .change_trigger(&request.session_id, reason, |sessions| {
                let invocation = match result {
                    Ok(AgentTriggerFiring::Fired {
                        prompt_id,
                        outcome,
                        steer_refusal,
                    }) => {
                        sessions.mark_agent_trigger_fired(
                            &request.session_id,
                            &request.trigger_id,
                            now,
                            outcome,
                            steer_refusal,
                        )?;
                        Ok(AgentTriggerInvocation::Accepted {
                            prompt_id,
                            outcome,
                            visitor: value,
                        })
                    }
                    Ok(AgentTriggerFiring::Settled { prompt_id }) => {
                        Ok(AgentTriggerInvocation::Accepted {
                            prompt_id,
                            outcome: crate::session::AgentTriggerOutcome::Steered,
                            visitor: value,
                        })
                    }
                    Ok(
                        AgentTriggerFiring::Skipped
                        | AgentTriggerFiring::Coalesced
                        | AgentTriggerFiring::Deferred
                        | AgentTriggerFiring::AgentGone,
                    ) => {
                        sessions.mark_agent_trigger_failed(
                            &request.session_id,
                            &request.trigger_id,
                            now,
                            "agent offline or trigger changed".into(),
                        )?;
                        Ok(AgentTriggerInvocation::Offline)
                    }
                    Err(error) => {
                        sessions.mark_agent_trigger_failed(
                            &request.session_id,
                            &request.trigger_id,
                            now,
                            error.to_string(),
                        )?;
                        Err(error)
                    }
                };
                Ok(invocation)
            });
        let (invocation, _) = match settled {
            Ok(value) => value,
            Err(error) => {
                self.owned
                    .session_store
                    .write()
                    .release_agent_trigger_claim(
                        &request.session_id,
                        &request.trigger_id,
                        dispatch.claim_generation,
                        now,
                    );
                return Err(error);
            }
        };
        Ok(response(invocation?))
    }
}

impl KernelRuntimeState {
    /// The route, methods, parser and response of a trigger, read by its gateways.
    pub fn read_agent_trigger_http_options(
        &self,
        request: crate::local::ReadAgentTriggerHttpOptionsRequest,
        caller: &str,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.ensure_agent_trigger_access(
            &request.session_id,
            &request.trigger_id,
            caller,
            "read agent trigger options",
        )?;
        let session = self.owned.session_store.get_session(&request.session_id)?;
        let trigger = session
            .agent_triggers()
            .iter()
            .find(|t| t.id() == request.trigger_id)
            .ok_or_else(|| http_error("the HTTP trigger no longer exists"))?;
        let options = trigger
            .http_options()
            .cloned()
            .ok_or_else(|| http_error("only an HTTP trigger has HTTP options"))?;
        Ok(LocalDaemonResponse::AgentTriggerHttpOptionsRead {
            enabled: trigger.enabled(),
            options,
        })
    }
}

// The HTTP byte-preservation copy has its own decoded-body budget; it must not
// reduce the application payload budget that existing callers already had.
pub fn http_invocation_payload_fits(payload: &serde_json::Value) -> bool {
    use base64::Engine;
    let Some(http) = payload.get("http") else {
        return payload.to_string().len() <= 65_536;
    };
    let Some(fields) = http.as_object() else {
        return false;
    };
    if fields.len() != 2 {
        return false;
    }
    let Some(encoded) = http.get("body_base64").and_then(serde_json::Value::as_str) else {
        return false;
    };
    let Some(content_type) = http.get("content_type").and_then(serde_json::Value::as_str) else {
        return false;
    };
    if encoded.len() > 87_384 || content_type.is_empty() || content_type.len() > 1_024 {
        return false;
    }
    if !base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .is_ok_and(|body| body.len() <= 65_536)
    {
        return false;
    }
    let mut application = payload.clone();
    application
        .as_object_mut()
        .expect("HTTP metadata belongs to an object")
        .remove("http");
    application.to_string().len() <= 65_536
}

pub fn http_error(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "agent HTTP trigger",
        message: message.into(),
    }
}

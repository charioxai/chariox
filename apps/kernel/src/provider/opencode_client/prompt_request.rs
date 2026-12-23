//! OpenCode prompt request body construction.

use serde_json::json;

use crate::error::DaemonError;
use crate::provider::AgentExecutionMode;
use crate::session::PromptAttachment;

use super::OpenCodeClient;

impl OpenCodeClient {
    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing submit_prompt operation signature and explicit context arguments"
    )]
    pub fn submit_prompt(
        &self,
        session_id: &str,
        message_id: &str,
        prompt: &str,
        attachments: &[PromptAttachment],
        hidden_system_context: Option<&str>,
        model: Option<&str>,
        variant: Option<&str>,
        execution_mode: AgentExecutionMode,
        disable_native_writes: bool,
        allow_native_bash: bool,
        steering: bool,
    ) -> Result<(), DaemonError> {
        let selected_model = self.validated_model(model)?;
        let parsed_model = parse_model(selected_model.as_deref()).map_err(|model| {
            self.protocol_error(
                "opencode_prompt_model",
                format!(
                    "OpenCode model `{model}` must be provider-qualified as `<provider>/<model>`"
                ),
            )
        })?;
        if self.is_version_2() {
            return self.v2_submit_prompt(
                session_id,
                message_id,
                prompt,
                attachments,
                hidden_system_context,
                parsed_model,
                variant,
                execution_mode,
                steering,
            );
        }
        let mut parts = Vec::new();
        if !prompt.is_empty() {
            parts.push(json!({
                "type": "text",
                "text": prompt,
            }));
        }
        for attachment in attachments {
            parts.push(json!({
                "type": "file",
                "mime": attachment.mime(),
                "url": attachment.url(),
                "filename": attachment.filename(),
            }));
        }
        let mut body = json!({
            "messageID": message_id,
            "parts": parts,
            "agent": opencode_agent_for_execution_mode(execution_mode),
        });
        if let Some(system) = hidden_system_context
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            body["system"] = json!(system);
        }
        if let Some((provider_id, model_id)) = parsed_model {
            body["model"] = json!({
                "providerID": provider_id,
                "modelID": model_id,
            });
        }
        if let Some(variant) = variant.map(str::trim).filter(|value| !value.is_empty()) {
            body["variant"] = json!(variant);
        }
        if disable_native_writes {
            let mut tools = serde_json::Map::from_iter([
                ("edit".to_string(), json!(false)),
                ("write".to_string(), json!(false)),
                ("apply_patch".to_string(), json!(false)),
                ("multiedit".to_string(), json!(false)),
                ("task".to_string(), json!(false)),
            ]);
            tools.insert("bash".to_string(), json!(allow_native_bash));
            body["tools"] = serde_json::Value::Object(tools);
        }

        self.send_prompt_request(
            &format!("/session/{session_id}/prompt_async"),
            &body,
            steering,
        )
    }
}

pub(super) fn opencode_agent_for_execution_mode(
    execution_mode: AgentExecutionMode,
) -> &'static str {
    match execution_mode {
        AgentExecutionMode::Build => "build",
        AgentExecutionMode::Plan => "plan",
    }
}

pub(super) fn parse_model(model: Option<&str>) -> Result<Option<(&str, &str)>, &str> {
    let Some(value) = model.map(str::trim) else {
        return Ok(None);
    };
    if value.is_empty() || value == "default" {
        return Ok(None);
    }
    let (provider_id, model_id) = value.split_once('/').ok_or(value)?;
    if provider_id.is_empty() || model_id.is_empty() {
        return Err(value);
    }
    Ok(Some((provider_id, model_id)))
}

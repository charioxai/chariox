//! OpenCode prompt request body construction.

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
        steering: bool,
        attachment_root: Option<&std::path::Path>,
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
        self.v2_submit_prompt(
            session_id,
            message_id,
            prompt,
            attachments,
            hidden_system_context,
            parsed_model,
            variant,
            execution_mode,
            steering,
            attachment_root,
        )
    }
}

pub fn opencode_agent_for_execution_mode(execution_mode: AgentExecutionMode) -> &'static str {
    match execution_mode {
        AgentExecutionMode::Build => "build",
        AgentExecutionMode::Plan => "plan",
    }
}

pub fn parse_model(model: Option<&str>) -> Result<Option<(&str, &str)>, &str> {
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

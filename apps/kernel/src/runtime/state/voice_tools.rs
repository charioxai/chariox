//! Row 1248: an agent ends its live voice conversation with the person. Asking the person to talk needs its own card
//! type, which waits for Miguel's decision (agents/voiceui/PROPOSALS.md); until then an agent asks in words.
use super::*;
use crate::transport::runtime_tools::{RuntimeToolResult, RuntimeToolSpec};

pub(crate) const VOICE_END_CONVERSATION: &str = "chariox.voice.end_conversation";
const ALL: [&str; 1] = [VOICE_END_CONVERSATION];

fn canonical(name: &str) -> Option<&'static str> {
    let name = name.strip_prefix("mcp__chariox__").unwrap_or(name);
    ALL.into_iter()
        .find(|tool| name == *tool || name == tool.replace('.', "_"))
}

pub(crate) fn is_voice_tool(name: &str) -> bool {
    canonical(name).is_some()
}

fn refusal(code: &str, message: impl Into<String>) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "voice_conversation",
        code: code.to_owned(),
        message: message.into(),
        retryable: false,
    }
}

fn spec(name: &str, description: &str, schema: serde_json::Value) -> RuntimeToolSpec {
    RuntimeToolSpec {
        name: name.into(),
        description: description.into(),
        input_schema: schema,
    }
}

pub(super) fn voice_tool_specs() -> Vec<RuntimeToolSpec> {
    vec![
        spec(
            VOICE_END_CONVERSATION,
            "End your open voice conversation with the person. Returns ended, or none when no conversation with you is open.",
            serde_json::json!({"type":"object","properties":{},"additionalProperties":false}),
        ),
    ]
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

fn args<T: serde::de::DeserializeOwned>(arguments: serde_json::Value) -> Result<T, DaemonError> {
    serde_json::from_value(arguments).map_err(|error| {
        refusal(
            "voice_invalid_arguments",
            format!("Invalid arguments: {error}"),
        )
    })
}

impl KernelRuntimeState {
    /// The agent behind a runtime tool token, in a Room of the person.
    fn voice_agent(
        &self,
        token: &str,
    ) -> Result<(crate::session::RuntimeSession, String), DaemonError> {
        let runs = self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(token);
        let refused = || refusal("voice_no_agent", "Voice tools need one running Room agent.");
        let [run] = runs.as_slice() else {
            return Err(refused());
        };
        let agent_id = run.agent_instance_id().ok_or_else(refused)?.to_string();
        let session = self.owned.session_store.get_session(run.session_id())?;
        Ok((session, agent_id))
    }

    pub(super) async fn voice_tool(
        &self,
        token: &str,
        name: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let tool = canonical(name).expect("checked by is_voice_tool");
        let (session, agent_id) = self.voice_agent(token)?;
        let target = crate::local::VoiceConversationTarget {
            session_id: session.id().to_owned(),
            agent_id: agent_id.clone(),
        };
        let outcome = match tool {
            VOICE_END_CONVERSATION => {
                let _: NoArgs = args(arguments)?;
                let ended = self
                    .owned
                    .voice_conversations
                    .end_for_target(&target, "The agent ended the conversation.")
                    .await;
                if ended {
                    "ended"
                } else {
                    "none"
                }
            }
            _ => unreachable!("canonical names only"),
        };
        Ok(RuntimeToolResult {
            ok: true,
            payload: serde_json::json!({ "outcome": outcome }),
        })
    }
}

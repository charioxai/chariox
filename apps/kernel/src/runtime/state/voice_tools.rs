//! Row 1248: an agent starts and ends live voice conversations with the person, as the person does with Talk.
//! `talk` asks every client of the person with a card; the client where the person accepts starts the conversation
//! (it owns the microphone). `end_conversation` ends the agent's open conversation.
use super::*;
use crate::session::{
    RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle,
    RuntimeInteractionKind, RuntimeInteractionLevel,
};
use crate::transport::runtime_tools::{RuntimeToolResult, RuntimeToolSpec};

pub(crate) const VOICE_TALK: &str = "chariox.voice.talk";
pub(crate) const VOICE_END_CONVERSATION: &str = "chariox.voice.end_conversation";
const ALL: [&str; 2] = [VOICE_TALK, VOICE_END_CONVERSATION];
/// The card type clients show as "<agent> wants to talk" with Talk and Not now.
pub(crate) const VOICE_OFFER_CARD_TYPE: &str = "voice_conversation_offer";
pub(crate) const VOICE_OFFER_TALK: &str = "talk";
const VOICE_OFFER_SECONDS: u64 = 60;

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
            VOICE_TALK,
            "Ask the person to talk with you live by voice. Every device of theirs shows a card with your reason; when they accept, a voice conversation starts on that device: a live voice model speaks with them and passes each request to you as a normal prompt in this pane. Returns accepted, declined or no_answer (after 60 s).",
            serde_json::json!({"type":"object","required":["reason"],"properties":{"reason":{"type":"string","minLength":1,"description":"Why you want to talk, shown on the card"}},"additionalProperties":false}),
        ),
        spec(
            VOICE_END_CONVERSATION,
            "End your open voice conversation with the person. Returns ended, or none when no conversation with you is open.",
            serde_json::json!({"type":"object","properties":{},"additionalProperties":false}),
        ),
    ]
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TalkArgs {
    reason: String,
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
            VOICE_TALK => {
                let TalkArgs { reason } = args(arguments)?;
                self.offer_voice_conversation(&session, &target, reason.trim())
                    .await?
            }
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

    async fn offer_voice_conversation(
        &self,
        session: &crate::session::RuntimeSession,
        target: &crate::local::VoiceConversationTarget,
        reason: &str,
    ) -> Result<&'static str, DaemonError> {
        let agent_name = self
            .voice_agent_name(target)
            .unwrap_or_else(|| target.agent_id.clone());
        let interaction_id = format!("voice-offer-{}", uuid::Uuid::new_v4().simple());
        let interaction = RuntimeInteraction::new(
            interaction_id.clone(),
            target.agent_id.clone(),
            RuntimeInteractionKind::Choice,
            RuntimeInteractionLevel::Info,
            Some(format!("{agent_name} wants to talk")),
            reason.to_owned(),
            vec![
                RuntimeInteractionChoice::new(
                    VOICE_OFFER_TALK,
                    "Talk",
                    VOICE_OFFER_TALK,
                    Some(RuntimeInteractionChoiceStyle::Primary),
                ),
                RuntimeInteractionChoice::new("not_now", "Not now", "not_now", None),
            ],
            None,
            Some(VOICE_OFFER_SECONDS),
            None,
        );
        let answer = self
            .create_runtime_interaction(
                InteractionSurface::named(VOICE_OFFER_CARD_TYPE),
                session.id(),
                interaction,
            )
            .await?;
        let resolution =
            match tokio::time::timeout(std::time::Duration::from_secs(VOICE_OFFER_SECONDS), answer)
                .await
            {
                Ok(Ok(resolution)) => resolution,
                Ok(Err(_)) => return Ok("no_answer"),
                Err(_) => {
                    let _ = self
                        .timeout_runtime_interaction(session.id(), &interaction_id)
                        .await;
                    return Ok("no_answer");
                }
            };
        Ok(match resolution.explicit_choice() {
            Some(VOICE_OFFER_TALK) => {
                self.owned.voice_conversations.accept_offer(target);
                "accepted"
            }
            Some(_) => "declined",
            None => "no_answer",
        })
    }
}

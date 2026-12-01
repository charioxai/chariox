//! The registered Question card: an agent's own question, answered by the person's reply.
use super::{InteractionRequest, InteractionSurface};
use crate::session::{
    RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle,
    RuntimeInteractionCustomChoice,
};

impl InteractionRequest {
    /// The reply box: the agent sets its label and placeholder; with none it is a plain box.
    pub(in crate::runtime::state) fn question_reply(
        label: Option<String>,
        placeholder: Option<String>,
    ) -> RuntimeInteractionCustomChoice {
        RuntimeInteractionCustomChoice::new(
            "reply",
            label.unwrap_or_default(),
            placeholder,
            Some(1),
            None,
        )
        .with_description("Send your reply; the agent continues.")
    }

    /// The card holds one wait of the agent, so Cancel names that wait and nothing more.
    /// An interrupted wait shows in the pane, at the Critical level, instead of as a card.
    pub(in crate::runtime::state) fn question(
        id: &str,
        message: &str,
        agent_name: Option<&str>,
        (dismiss, cancel): (&str, &str),
        reply: RuntimeInteractionCustomChoice,
        interrupted: bool,
    ) -> Self {
        let choices = vec![
            RuntimeInteractionChoice::new(dismiss, "Dismiss", dismiss, None).with_description(
                "Hide this card from the Room. The agent keeps waiting and you can answer in the Inbox.",
            ),
            RuntimeInteractionChoice::new(
                cancel,
                agent_name.map_or_else(
                    || "Cancel wait".to_owned(),
                    |name| format!("Cancel {name}'s wait"),
                ),
                cancel,
                Some(RuntimeInteractionChoiceStyle::Danger),
            )
            .with_description(
                "End this wait and the work it kept open. Anything else the agent does continues.",
            ),
        ];
        let interaction =
            RuntimeInteraction::for_kernel_operation(id, id, "Question", message, choices)
                .without_timeout()
                .with_question_reply(reply);
        if interrupted {
            Self(
                InteractionSurface::PaneStatus,
                interaction.with_level(crate::session::RuntimeInteractionLevel::Critical),
            )
        } else {
            Self(InteractionSurface::named("Question"), interaction)
        }
    }
}

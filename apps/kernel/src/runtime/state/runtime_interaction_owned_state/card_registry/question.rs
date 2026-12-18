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
    pub(in crate::runtime::state) fn question(
        id: &str,
        message: &str,
        agent_name: Option<&str>,
        (dismiss, cancel): (&str, &str),
        reply: RuntimeInteractionCustomChoice,
    ) -> Self {
        let dismiss_choice = RuntimeInteractionChoice::new(dismiss, "Dismiss", dismiss, None);
        let dismiss_choice =
            match crate::session::runtime_card_copy("Question", "dismiss_description") {
                Some(description) => dismiss_choice.with_description(description),
                None => {
                    tracing::error!(
                        card_type = "Question",
                        key = "dismiss_description",
                        "card action description missing from registered copy"
                    );
                    dismiss_choice
                }
            };
        let choices = vec![
            dismiss_choice,
            RuntimeInteractionChoice::new(
                cancel,
                crate::session::question_cancel_label(agent_name),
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
        Self(InteractionSurface::named("Question"), interaction)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn question_dismiss_description_comes_from_registered_card_copy() {
        let expected = crate::session::runtime_card_copy("Question", "dismiss_description").expect(
            "Question dismiss_description must be registered in docs/runtime-card-types.json",
        );
        let card = InteractionRequest::question(
            "work-blocked-test",
            "Need direction",
            Some("worker"),
            ("dismiss", "stop"),
            InteractionRequest::question_reply(None, None),
        );
        let dismiss = card
            .1
            .choices()
            .iter()
            .find(|choice| choice.id() == "dismiss")
            .expect("dismiss choice");
        assert_eq!(dismiss.description(), Some(expected));
    }
}

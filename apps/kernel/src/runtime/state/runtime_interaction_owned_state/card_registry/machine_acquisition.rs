//! Preparation of the registered machine acquisition card from the admitted request's data.
use super::{InteractionRequest, InteractionSurface};
use crate::local::{AccountMachines, AccountSpend};
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle};

impl InteractionRequest {
    pub(in crate::runtime::state) fn machine_acquisition(
        id: &str,
        operation_id: &str,
        title: &str,
        mut description: String,
        account_machines: Option<AccountMachines>,
        account_spend: Option<&AccountSpend>,
        timeout_s: Option<u64>,
    ) -> Self {
        if let Some(machines) = account_machines {
            description.push_str(&format!(
                " The account has {} of {} {} in use.",
                machines.in_use,
                machines.allowed,
                if machines.allowed == 1 {
                    "machine"
                } else {
                    "machines"
                },
            ));
        }
        if let Some(spend) = account_spend {
            description.push_str(&format!(
                " {:.2} of {:.2} {} spent today.",
                spend.used_micros as f64 / 1_000_000.0,
                spend.allowed_micros as f64 / 1_000_000.0,
                spend.currency,
            ));
        }
        if let Some(timeout_s) = timeout_s {
            description.push_str(&format!(
                " It stops by itself after {} minutes.",
                timeout_s.saturating_add(59) / 60,
            ));
        }
        Self(
            InteractionSurface::named("machine_acquisition"),
            RuntimeInteraction::for_kernel_operation(
                id,
                operation_id,
                title,
                description,
                vec![
                    RuntimeInteractionChoice::new(
                        "approve",
                        "Approve",
                        "approve",
                        Some(RuntimeInteractionChoiceStyle::Primary),
                    ),
                    RuntimeInteractionChoice::new(
                        "deny",
                        "Deny",
                        "deny",
                        Some(RuntimeInteractionChoiceStyle::Danger),
                    ),
                ],
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registered_machine_card_owns_the_account_usage_and_stop_wording() {
        let spend = AccountSpend {
            used_micros: 500_000,
            allowed_micros: 1_000_000,
            currency: "EUR".into(),
        };
        let InteractionRequest(kind, interaction) = InteractionRequest::machine_acquisition(
            "acquire-attempt-1",
            "acquire",
            "Agent asks",
            "Acquire small?".into(),
            Some(AccountMachines {
                in_use: 1,
                allowed: 2,
            }),
            Some(&spend),
            Some(90),
        );
        assert_eq!(interaction.message(), "Acquire small? The account has 1 of 2 machines in use. 0.50 of 1.00 EUR spent today. It stops by itself after 2 minutes.");
        assert_eq!(interaction.kernel_operation_id(), Some("acquire"));
        assert!(interaction.agent_id().is_none());
        let interaction = kind.present(interaction);
        assert_eq!(interaction.card_type(), "machine_acquisition");
        assert_eq!(
            crate::session::runtime_card_class(interaction.card_type()),
            Some("person action or answer")
        );
        super::super::require_registered_type(&interaction).unwrap();
        assert_eq!(
            serde_json::to_value(&interaction).unwrap()["surface"],
            "card"
        );
        assert_eq!(
            interaction
                .choices()
                .iter()
                .map(|choice| choice.id())
                .collect::<Vec<_>>(),
            vec!["approve", "deny"]
        );
    }

    #[test]
    fn absent_usage_adds_no_words_and_singular_count_keeps_its_meaning() {
        let InteractionRequest(_, interaction) = InteractionRequest::machine_acquisition(
            "id-attempt-1",
            "id",
            "Title",
            "Acquire?".into(),
            None,
            None,
            None,
        );
        assert_eq!(interaction.message(), "Acquire?");
        let InteractionRequest(_, interaction) = InteractionRequest::machine_acquisition(
            "id-attempt-1",
            "id",
            "Title",
            "Acquire?".into(),
            Some(AccountMachines {
                in_use: 0,
                allowed: 1,
            }),
            None,
            None,
        );
        assert_eq!(
            interaction.message(),
            "Acquire? The account has 0 of 1 machine in use."
        );
    }
}

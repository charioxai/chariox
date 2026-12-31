//! MP-08/MP-11: native source confirmation gates credential-free owner copies.
use super::*;
use crate::managed_context::owner_managed::admission_error;
use crate::managed_context::package::{
    ManagedContextDevelopmentSelection, ManagedContextEventConnectionSelection,
    ManagedContextKernelSelection, ManagedContextPlanBinding,
};
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle};

impl KernelRuntimeState {
    pub async fn review_credential_free_owner_context(
        &self,
        plan: &ManagedContextPlanBinding,
        target: &str,
    ) -> Result<(), DaemonError> {
        // A Project's Environment holds names and text only, so there is nothing to confirm for it.
        let projects = matches!(
            plan.development,
            ManagedContextDevelopmentSelection::SourceProjects { .. }
        );
        if projects && plan.event_connections.is_none() {
            return Ok(());
        }
        // A kernel-only copy has no selected Project. Use an existing owner
        // session so the normal TUI/Web interaction projection remains the sole
        // approval path; never manufacture a provider run or approve unattended.
        let config = self.owned.config_projection.snapshot();
        let owner = config
            .cloud_relay
            .as_ref()
            .map(|profile| profile.user_id.as_str())
            .ok_or_else(|| admission_error("Source kernel has no enrolled owner"))?;
        let session = self
            .owned
            .session_store
            .list_sessions()
            .into_iter()
            .filter(|session| {
                [owner, crate::session::DEFAULT_LOCAL_USER_ID].contains(&session.owner_user_id())
            })
            .find_map(|session| {
                self.owned
                    .agent_store
                    .get_session_agents(session.id())
                    .into_iter()
                    .find(|agent| {
                        agent.remote_execution().is_none()
                            && !session
                                .active_interactions()
                                .iter()
                                .any(|interaction| interaction.agent_id() == Some(agent.id()))
                            && self
                                .owned
                                .prompt_state_owner
                                .active_prompt_for_agent(&session, agent.id())
                                .is_none()
                    })
                    .map(|_| session)
            })
            .ok_or_else(|| {
                admission_error(
                    "Open an idle source-kernel session to review kernel context, then retry",
                )
            })?;
        let id = format!("owner-context:{}", plan.context_id);
        let (title, message, approve) = match &plan.event_connections {
            ManagedContextEventConnectionSelection::None => (
                format!("Ready to copy kernel context to {target}"),
                "Copy kernel extensions, personal instructions and their packages. No Project or credentials are selected. Review the source content before continuing: automatic credential checks cannot identify every secret in free-form files.".to_string(),
                "Looks good, continue",
            ),
            ManagedContextEventConnectionSelection::Selected { connection_ids } => {
                let destination = self.copy_destination_name(target);
                let (title, what) = if let [id] = connection_ids.as_slice() {
                    let authority = crate::event_connection::event_connection_user_id(&config, owner);
                    let connection = self.event_connection_registry().get(&authority, id)?
                        .ok_or_else(|| admission_error("The selected connection is no longer available"))?;
                    let name = crate::event_connection::known_generator_name(&connection.generator_id);
                    ("Copy connection", format!("this {name} connection"))
                } else {
                    ("Copy connections", format!("these {} event connections", connection_ids.len()))
                };
                if plan.kernel_context == ManagedContextKernelSelection::Empty && !projects {
                    (title.to_string(), format!("Only {what} will be copied to {destination}."), "Copy")
                } else {
                    (format!("Copy to {destination}"), format!("Copy {what} along with the other selected items. Review the source content before continuing: automatic credential checks cannot identify every secret in free-form files."), "Looks good, continue")
                }
            }
        };
        let interaction = RuntimeInteraction::for_kernel_operation(
            &id,
            &id,
            title,
            message,
            vec![
                RuntimeInteractionChoice::new(
                    "continue",
                    approve,
                    "continue",
                    Some(RuntimeInteractionChoiceStyle::Primary),
                ),
                RuntimeInteractionChoice::new(
                    "cancel",
                    "Cancel",
                    "cancel",
                    Some(RuntimeInteractionChoiceStyle::Danger),
                ),
            ],
        )
        .with_timeout_sec(900);
        let receiver = self
            .create_kernel_operation_interaction(
                crate::runtime::state::InteractionSurface::named("owner_context"),
                session.id(),
                session.owner_user_id(),
                interaction,
            )
            .await?;
        match tokio::time::timeout(Duration::from_secs(900), receiver).await {
            Ok(Ok(resolution)) if resolution.explicit_choice() == Some("continue") => Ok(()),
            Ok(Ok(resolution)) if resolution.explicit_choice().is_some() => {
                Err(DaemonError::ManagedContext {
                    code: "managed_context_review_cancelled",
                    operation: "owner-managed context review",
                    message: "Owner-managed context review was cancelled".into(),
                    retryable: false,
                })
            }
            result => {
                if !matches!(result, Ok(Ok(_))) {
                    self.timeout_runtime_interaction(session.id(), &id).await?;
                }
                Err(DaemonError::ManagedContext {
                    code: "managed_context_review_timed_out",
                    operation: "owner-managed context review",
                    message: "Owner-managed context review timed out".into(),
                    retryable: false,
                })
            }
        }
    }

    fn copy_destination_name(&self, target: &str) -> String {
        let (machines, kernels) = self.owned.notification_inventory_projection.snapshot();
        let name = kernels
            .iter()
            .filter(|k| k.machine_id == target)
            .filter_map(|k| k.machine_alias.as_deref())
            .chain(
                machines
                    .iter()
                    .filter(|m| m.machine_id == target)
                    .flat_map(|m| {
                        [
                            m.machine_alias.as_deref(),
                            m.os_machine_name.as_deref(),
                            Some(m.display_name.as_str()),
                        ]
                        .into_iter()
                        .flatten()
                    }),
            )
            .map(str::trim)
            .find(|name| !name.is_empty() && !name.chars().any(char::is_control));
        name.unwrap_or(target).to_string()
    }
}

// MP-11: compulsory content review cannot be delegated, including through sudo.
pub fn is_owner_context_review(interaction: &RuntimeInteraction) -> bool {
    interaction.id().starts_with("owner-context:")
        || interaction
            .kernel_operation_id()
            .is_some_and(|id| id.starts_with("owner-context:"))
}

// MP-08/MP-11: owner-managed admission explicitly accepts this OS owner's
// pre-enrollment `local` content. Resolve only that alias for human copy reviews.
impl KernelRuntimeOwnedState {
    pub fn owner_context_review_owner(&self, owner: &str) -> String {
        if owner == crate::session::DEFAULT_LOCAL_USER_ID {
            if let Some(profile) = self.config_projection.snapshot().cloud_relay {
                if !profile.user_id.is_empty() {
                    return profile.user_id;
                }
            }
        }
        owner.to_owned()
    }
}

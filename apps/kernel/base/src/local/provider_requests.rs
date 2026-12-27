use crate::app::DaemonApp;
use crate::provider::OpenCodeProviderCatalog;
#[cfg(any(test, feature = "test-support"))]
use crate::provider::{LaunchProviderRequest, ProviderClientInterface};

#[cfg(any(test, feature = "test-support"))]
use super::api::LaunchProviderRunRequest;

mod blocking;
pub mod catalog;
mod remote_machines;

#[cfg(any(test, feature = "test-support"))]
pub use catalog::load_provider_catalog;
pub use catalog::{
    check_copied_opencode_login, load_provider_catalog_for, load_provider_catalog_stored,
    logout_provider_response, observe_provider_auth_status, opencode_console_key_accepted_by_zen,
    opencode_console_key_fingerprints, opencode_console_key_has_go_subscription,
    opencode_provider_api_key, prepare_opencode_model_cache, provider_auth_status_response,
    provider_command_catalogs_response, refresh_opencode_account_for_usage,
    refresh_provider_account_auth_with_config, refresh_provider_account_profile_after_login,
    refresh_provider_account_profile_explicitly, refresh_provider_account_profile_with_config,
    CatalogLoad, OpenCodeCopyCheck, PROVIDER_CATALOG_CACHE_TTL, PROVIDER_CATALOG_PICKER_FRESH_TTL,
};
pub use remote_machines::{
    forgotten_machine_name, record_for_machine_id, remote_machine_records,
    resolve_machine_for_registry, resolve_machine_id_for_registry,
    resolve_registered_or_raw_machine_ref, sort_remote_machines,
};

impl DaemonApp {
    pub fn cached_provider_catalog(&self) -> Option<OpenCodeProviderCatalog> {
        let executable_revision = crate::provider::provider_catalog_executables_revision(None);
        self.provider_catalog_cache
            .get_fresh_for_revision(PROVIDER_CATALOG_CACHE_TTL, &executable_revision)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn cache_provider_catalog(&mut self, catalog: OpenCodeProviderCatalog) {
        self.provider_catalog_cache.set(catalog.clone());
        self.update_provider_catalog_projection(catalog);
    }

    pub fn invalidate_provider_catalog_cache(&mut self) {
        self.provider_catalog_cache.clear();
        self.invalidate_provider_catalog_projection();
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn launch_provider_request_from_local(
    app: &DaemonApp,
    request: LaunchProviderRunRequest,
) -> LaunchProviderRequest {
    let adapter_key = crate::provider::adapter_key_for_provider(&request.adapter_key).to_string();
    let mut launch_request = LaunchProviderRequest::new(
        request.session_id.clone(),
        adapter_key,
        request.provider,
        request.account_profile,
        request.model,
    )
    .with_variant(request.variant);
    if let Some(endpoint) = request.structured_endpoint {
        launch_request = launch_request.with_structured_endpoint(endpoint);
    }
    if request.native_tui {
        launch_request = launch_request.with_client_interface(ProviderClientInterface::NativeTui);
    }
    if let Some(provider_session_id) = request.provider_session_id {
        let resume_state = crate::provider::ProviderResumeState::from_external_provider_session(
            &launch_request.adapter_key,
            provider_session_id,
        );
        if !resume_state.is_empty() {
            launch_request = launch_request.with_resume_state(resume_state);
        }
    }
    if let Some(binding) = request.native_checkpoint_binding {
        launch_request = launch_request.with_native_checkpoint_binding(binding);
    }
    let session = app.sessions().get_session(&request.session_id).ok();
    let focused_agent_id = session
        .as_ref()
        .and_then(|session| session.focused_agent_id().map(str::to_string));
    if let Some(agent_id) = request.agent_id.clone().or(focused_agent_id) {
        launch_request = if let Ok(agent) = app.agents().get_agent(&agent_id) {
            let effective_config = session.as_ref().map(|session| {
                crate::session::effective_agent_execution_config(session, Some(&agent))
            });
            let same_provider_family =
                crate::provider::canonical_provider_family(&launch_request.provider)
                    .unwrap_or(&launch_request.provider)
                    == crate::provider::canonical_provider_family(agent.provider())
                        .unwrap_or(agent.provider());
            let mut launch_request = launch_request
                .with_agent_id(agent_id)
                .with_owner_user_id(agent.owner_user_id().to_string());
            if launch_request
                .variant
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .is_none()
                && same_provider_family
            {
                launch_request = launch_request.with_variant(agent.effort().map(str::to_string));
            }
            if launch_request.service_tier.is_none()
                && same_provider_family
                && (agent.model().is_none() || agent.model() == Some(launch_request.model.as_str()))
            {
                launch_request =
                    launch_request.with_service_tier(agent.service_tier().map(str::to_string));
            }
            if let Some(effective_config) = effective_config {
                launch_request
                    .with_execution_mode(effective_config.mode)
                    .with_permission_level(effective_config.permission_level)
            } else {
                launch_request
            }
        } else {
            launch_request.with_agent_id(agent_id)
        };
    } else if let Some(session) = session.as_ref() {
        let effective_config = crate::session::effective_agent_execution_config(session, None);
        launch_request = launch_request
            .with_execution_mode(effective_config.mode)
            .with_permission_level(effective_config.permission_level);
    }
    launch_request
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::KernelSessionService;
    use crate::config::DaemonConfig;
    use crate::provider::{AgentExecutionMode, AgentPermissionLevel};
    use crate::session::{CreateSessionRequest, SessionAgentDefaults};

    #[test]
    fn launch_provider_request_inherits_session_agent_defaults() {
        let mut app =
            DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon app should boot");
        let defaults = SessionAgentDefaults::new("dev-stub")
            .with_model("model-a")
            .with_effort("low")
            .with_execution_mode(AgentExecutionMode::Plan)
            .with_permission_level(AgentPermissionLevel::Required);
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(
                CreateSessionRequest::new("workspace", "worktree").with_agent_defaults(defaults),
            )
            .expect("session should be created");

        let request = launch_provider_request_from_local(
            &app,
            LaunchProviderRunRequest {
                session_id: session.id().to_string(),
                agent_id: Some(agent.id().to_string()),
                adapter_key: "dev-stub".to_string(),
                provider: "dev-stub".to_string(),
                account_profile: "default".to_string(),
                model: "model-a".to_string(),
                variant: Some("low".to_string()),
                structured_endpoint: None,
                provider_session_id: None,
                native_tui: false,
                native_checkpoint_binding: None,
            },
        );

        assert_eq!(request.execution_mode, Some(AgentExecutionMode::Plan));
        assert_eq!(
            request.permission_level,
            Some(AgentPermissionLevel::Required)
        );
    }
}

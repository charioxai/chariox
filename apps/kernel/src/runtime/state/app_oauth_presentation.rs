//! Kernel-owned interactive presentation and owner binding handoff for App OAuth 2.0 PKCE flows.
//!
//! Reuses existing registered card types only (`popup_browser_region` Cancel-only during sign-in,
//! then `app_binding_permission` Allow/Deny for `GrantAppAccount`). No authorization codes, tokens,
//! or client secrets leave the kernel host.
use super::runtime_vault_unlock_state::CloseInteractionOnDrop;
use super::KernelRuntimeState;
use crate::local::{
    AppAccountAuthKind, AppAccountEndpoint, AppOAuthBindOnComplete, AppOAuthBindingStatus,
    GrantAppAccountRequest, LocalDaemonRequest, LocalDaemonResponse,
};
use crate::runtime::app_oauth::{OAuthFlowState, OAuthVaultFlowStore};
use crate::session::{
    RuntimeInteraction, RuntimeInteractionBrowserRegion, RuntimeInteractionChoice,
    RuntimeInteractionChoiceStyle, RuntimeInteractionView,
};
use std::sync::Arc;
use std::time::Duration;

#[derive(serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum OAuthRegionObservation {
    Present {
        region: Box<RuntimeInteractionBrowserRegion>,
    },
    ConditionMet {
        reason: String,
    },
    Unavailable {
        reason: String,
    },
}

pub(super) struct AppOAuthPresentationSpec {
    pub(super) owner: String,
    pub(super) session_id: String,
    pub(super) installation_id: String,
    pub(super) provider_id: String,
    pub(super) flow_id: String,
    pub(super) authorization_url: String,
    pub(super) vault_credential_id: String,
    pub(super) tcp_endpoints: Vec<AppAccountEndpoint>,
    pub(super) bind_on_complete: Option<AppOAuthBindOnComplete>,
    pub(super) pre_existing_credential: bool,
    pub(super) vault_store: Arc<dyn OAuthVaultFlowStore>,
}

fn provider_display_name(provider_id: &str) -> String {
    match provider_id.trim().to_ascii_lowercase().as_str() {
        "google" => "Google".to_owned(),
        "microsoft" => "Microsoft".to_owned(),
        "yahoo" => "Yahoo".to_owned(),
        "aol" => "AOL".to_owned(),
        other => other.to_owned(),
    }
}

fn format_endpoints_for_card(endpoints: &[AppAccountEndpoint]) -> String {
    endpoints
        .iter()
        .map(|ep| format!("{}:{}", ep.host, ep.port))
        .collect::<Vec<_>>()
        .join(", ")
}

impl KernelRuntimeState {
    /// Picks a live Room owned/joined by `owner` if available, falling back to `""`
    /// (kernel-level Notification Center card) when no Room is open.
    pub(super) fn oauth_presentation_session(&self, owner: &str) -> String {
        self.owned
            .session_store
            .list_sessions()
            .into_iter()
            .filter(|session| {
                session.status() != crate::session::SessionStatus::Ended
                    && self.is_room_member(session, owner)
            })
            .max_by_key(|session| {
                (
                    session.owner_user_id()
                        == self.room_member_user_id_in(session.owner_user_id(), owner),
                    session
                        .last_prompt_sent_at_ms()
                        .unwrap_or(session.created_at_ms()),
                )
            })
            .map(|session| session.id().to_owned())
            .unwrap_or_default()
    }

    pub(super) fn spawn_app_oauth_presentation(&self, spec: AppOAuthPresentationSpec) {
        let state = self.clone();
        tokio::spawn(async move {
            state.run_app_oauth_presentation(spec).await;
        });
    }

    async fn run_app_oauth_presentation(&self, spec: AppOAuthPresentationSpec) {
        let Some(mut flow_rx) = self
            .app_control()
            .oauth_flows()
            .subscribe_flow(&spec.owner, &spec.flow_id)
        else {
            return;
        };

        let card_id = format!("app-oauth-consent-{}", spec.flow_id);
        let opened_tab_id = self
            .open_oauth_browser_tab(&spec.owner, &spec.authorization_url)
            .await;

        let initial_region = match opened_tab_id.as_deref() {
            Some(tab_id) => {
                let mut found = None;
                for attempt in 0..3 {
                    if let Some(region) = self
                        .rebind_oauth_browser_region(&spec.owner, &card_id, tab_id)
                        .await
                    {
                        found = Some(region);
                        break;
                    }
                    if matches!(
                        flow_rx.borrow().state,
                        OAuthFlowState::Completed | OAuthFlowState::Failed
                    ) {
                        break;
                    }
                    if attempt < 2 {
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
                            _ = flow_rx.changed() => {
                                if matches!(
                                    flow_rx.borrow().state,
                                    OAuthFlowState::Completed | OAuthFlowState::Failed
                                ) {
                                    break;
                                }
                            }
                        }
                    }
                }
                found
            }
            None => None,
        };

        let provider_label = provider_display_name(&spec.provider_id);
        let mut interaction = RuntimeInteraction::for_kernel_operation(
            card_id.clone(),
            format!("app_oauth:{}", spec.flow_id),
            format!("Sign in with {provider_label}"),
            format!(
                "Finish {provider_label} sign-in in the browser view below. This card closes automatically once sign-in finishes."
            ),
            vec![RuntimeInteractionChoice::new(
                "cancel",
                "Cancel",
                "cancel",
                Some(RuntimeInteractionChoiceStyle::Secondary),
            )],
        )
        .with_card_type("popup_browser_region");

        let mut current_region = initial_region;
        if let Some(region) = current_region.clone() {
            interaction = interaction.with_view(RuntimeInteractionView {
                room_browser: None,
                browser_region: region,
            });
        }

        let card_rx = match self
            .create_kernel_operation_interaction(
                crate::runtime::state::InteractionSurface::named("popup_browser_region"),
                &spec.session_id,
                &spec.owner,
                interaction,
            )
            .await
        {
            Ok(rx) => Some(rx),
            Err(error) => {
                tracing::warn!(
                    flow_id = %spec.flow_id,
                    %error,
                    "failed to register OAuth popup_browser_region card"
                );
                None
            }
        };

        let close_consent_card = card_rx.as_ref().map(|_| CloseInteractionOnDrop {
            state: self.clone(),
            session_id: spec.session_id.clone(),
            interaction_id: card_id.clone(),
            handed_over: None,
        });

        let final_state = self
            .drive_oauth_consent_card(
                &spec,
                &card_id,
                opened_tab_id.as_deref(),
                &mut current_region,
                &mut flow_rx,
                card_rx,
            )
            .await;

        drop(close_consent_card);
        if let Some(tab_id) = opened_tab_id.as_deref() {
            self.cleanup_oauth_browser_tab(&spec.owner, &card_id, tab_id)
                .await;
        }

        if final_state == OAuthFlowState::Completed {
            if let Some(bind) = spec.bind_on_complete.clone() {
                self.run_oauth_binding_handoff(&spec, bind).await;
            }
        }
    }

    async fn drive_oauth_consent_card(
        &self,
        spec: &AppOAuthPresentationSpec,
        card_id: &str,
        opened_tab_id: Option<&str>,
        current_region: &mut Option<RuntimeInteractionBrowserRegion>,
        flow_rx: &mut tokio::sync::watch::Receiver<crate::runtime::app_oauth::OAuthFlowSnapshot>,
        mut card_rx: Option<tokio::sync::oneshot::Receiver<super::PendingInteractionResolution>>,
    ) -> OAuthFlowState {
        let mut rebind_tick = tokio::time::interval(Duration::from_millis(750));
        rebind_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        rebind_tick.tick().await;

        loop {
            let state = flow_rx.borrow().state;
            if matches!(state, OAuthFlowState::Completed | OAuthFlowState::Failed) {
                return state;
            }

            if let Some(rx) = card_rx.as_mut() {
                tokio::select! {
                    changed = flow_rx.changed() => {
                        if changed.is_err() {
                            return flow_rx.borrow().state;
                        }
                    }
                    resolution = rx => {
                        let _ = resolution;
                        if let Some(snap) = self
                            .app_control()
                            .oauth_flows()
                            .cancel_flow(&spec.owner, &spec.flow_id)
                        {
                            return snap.state;
                        }
                        return flow_rx.borrow().state;
                    }
                    _ = rebind_tick.tick() => {
                        if let Some(tab_id) = opened_tab_id {
                            if !spec.session_id.is_empty() {
                                self.refresh_oauth_card_region(
                                    &spec.owner,
                                    &spec.session_id,
                                    card_id,
                                    tab_id,
                                    current_region,
                                ).await;
                            }
                        }
                    }
                }
            } else {
                if flow_rx.changed().await.is_err() {
                    return flow_rx.borrow().state;
                }
            }
        }
    }

    async fn run_oauth_binding_handoff(
        &self,
        spec: &AppOAuthPresentationSpec,
        bind: AppOAuthBindOnComplete,
    ) {
        self.app_control().oauth_flows().set_binding_outcome(
            &spec.owner,
            &spec.flow_id,
            AppOAuthBindingStatus::AwaitingApproval,
            None,
        );

        let bind_card_id = format!("app-oauth-bind-{}", spec.flow_id);
        let provider_label = provider_display_name(&spec.provider_id);
        let endpoints_text = format_endpoints_for_card(&spec.tcp_endpoints);
        let bind_interaction = RuntimeInteraction::for_kernel_operation(
            bind_card_id.clone(),
            format!("app_oauth_bind:{}", spec.flow_id),
            format!("Allow {provider_label} account binding"),
            format!(
                "Allow App installation `{}` to bind OAuth account `{}` ({provider_label}, auth_kind: oauth2) for endpoints: {endpoints_text}?\n\nTokens remain exclusively in Chariox Vault.",
                spec.installation_id, bind.account
            ),
            vec![
                RuntimeInteractionChoice::new(
                    "allow",
                    "Allow",
                    "allow",
                    Some(RuntimeInteractionChoiceStyle::Primary),
                ),
                RuntimeInteractionChoice::new(
                    "deny",
                    "Deny",
                    "deny",
                    Some(RuntimeInteractionChoiceStyle::Danger),
                ),
            ],
        )
        .with_card_type("app_binding_permission");

        let receiver = match self
            .create_kernel_operation_interaction(
                crate::runtime::state::InteractionSurface::named("app_binding_permission"),
                &spec.session_id,
                &spec.owner,
                bind_interaction,
            )
            .await
        {
            Ok(rx) => rx,
            Err(error) => {
                tracing::warn!(
                    flow_id = %spec.flow_id,
                    %error,
                    "failed to register OAuth app_binding_permission card"
                );
                self.cleanup_denied_oauth_credential(spec).await;
                self.app_control().oauth_flows().set_binding_outcome(
                    &spec.owner,
                    &spec.flow_id,
                    AppOAuthBindingStatus::Failed,
                    None,
                );
                return;
            }
        };

        let _close_bind_card = CloseInteractionOnDrop {
            state: self.clone(),
            session_id: spec.session_id.clone(),
            interaction_id: bind_card_id,
            handed_over: None,
        };

        let approved = matches!(
            tokio::time::timeout(Duration::from_secs(300), receiver).await,
            Ok(Ok(answer)) if answer.status == "answered" && answer.choice_id.as_deref() == Some("allow")
        );

        if !approved {
            self.cleanup_denied_oauth_credential(spec).await;
            self.app_control().oauth_flows().set_binding_outcome(
                &spec.owner,
                &spec.flow_id,
                AppOAuthBindingStatus::Denied,
                None,
            );
            return;
        }

        let account_name = bind.account.clone();
        let grant_request = LocalDaemonRequest::GrantAppAccount(GrantAppAccountRequest {
            installation_id: spec.installation_id.clone(),
            account: bind.account,
            credential: bind.credential,
            vault_credential_id: spec.vault_credential_id.clone(),
            allow: bind.allow,
            auth_kind: Some(AppAccountAuthKind::Oauth2),
            tcp_endpoints: spec.tcp_endpoints.clone(),
        });

        match self
            .app_account_request(
                spec.owner.clone(),
                spec.installation_id.clone(),
                grant_request,
            )
            .await
        {
            Ok(LocalDaemonResponse::AppAccounts { accounts, .. }) => {
                let bound = accounts.into_iter().find(|a| a.account == account_name);
                self.app_control().oauth_flows().set_binding_outcome(
                    &spec.owner,
                    &spec.flow_id,
                    AppOAuthBindingStatus::Bound,
                    bound,
                );
            }
            other => {
                tracing::warn!(
                    flow_id = %spec.flow_id,
                    ?other,
                    "GrantAppAccount after OAuth approval did not succeed"
                );
                self.app_control().oauth_flows().set_binding_outcome(
                    &spec.owner,
                    &spec.flow_id,
                    AppOAuthBindingStatus::Failed,
                    None,
                );
            }
        }
    }

    async fn cleanup_denied_oauth_credential(&self, spec: &AppOAuthPresentationSpec) {
        if spec.pre_existing_credential {
            return;
        }
        let vault_store = Arc::clone(&spec.vault_store);
        let cred_id = spec.vault_credential_id.clone();
        let _ = tokio::task::spawn_blocking(move || vault_store.delete_oauth_credential(&cred_id))
            .await;
    }

    async fn open_oauth_browser_tab(&self, owner: &str, url: &str) -> Option<String> {
        let user = self.provider_account_authority_owner_user_id(owner);
        match self
            .kernel_browser_operation(
                &user,
                None,
                "host.browser",
                serde_json::json!({"op": "open", "url": url}),
            )
            .await
        {
            Ok(value) => value
                .get("tab_id")
                .and_then(|v| v.as_str())
                .map(str::to_owned),
            Err(error) => {
                tracing::warn!(%error, "failed to open kernel browser tab for OAuth flow");
                None
            }
        }
    }

    async fn rebind_oauth_browser_region(
        &self,
        owner: &str,
        card_id: &str,
        tab_id: &str,
    ) -> Option<RuntimeInteractionBrowserRegion> {
        let user = self.provider_account_authority_owner_user_id(owner);
        let value = self
            .kernel_browser_operation(
                &user,
                None,
                "host.browser",
                serde_json::json!({
                    "op": "popup_region",
                    "card_id": card_id,
                    "tab_id": tab_id,
                    "rebind": true
                }),
            )
            .await
            .ok()?;
        match serde_json::from_value::<OAuthRegionObservation>(value).ok()? {
            OAuthRegionObservation::Present { region } => Some(*region),
            OAuthRegionObservation::ConditionMet { .. }
            | OAuthRegionObservation::Unavailable { .. } => None,
        }
    }

    async fn refresh_oauth_card_region(
        &self,
        owner: &str,
        session_id: &str,
        card_id: &str,
        tab_id: &str,
        current_region: &mut Option<RuntimeInteractionBrowserRegion>,
    ) {
        let Some(previous) = current_region.clone() else {
            return;
        };
        let user = self.provider_account_authority_owner_user_id(owner);
        let params = serde_json::json!({
            "op": "popup_region",
            "card_id": card_id,
            "tab_id": tab_id,
            "ref": previous.reference,
            "generation": previous.generation,
            "document_id": previous.document_id,
            "after": {
                "rect": previous.rect,
                "viewport_width": previous.viewport_width,
                "viewport_height": previous.viewport_height,
            }
        });
        let Ok(value) = self
            .kernel_browser_operation(&user, None, "host.browser", params)
            .await
        else {
            return;
        };
        let Ok(obs) = serde_json::from_value::<OAuthRegionObservation>(value) else {
            return;
        };
        match obs {
            OAuthRegionObservation::Present { region } => {
                if self
                    .owned
                    .update_browser_region_card(session_id, card_id, &previous, *region.clone())
                    .is_ok()
                {
                    *current_region = Some(*region);
                }
            }
            OAuthRegionObservation::ConditionMet { reason }
            | OAuthRegionObservation::Unavailable { reason } => {
                if matches!(
                    reason.as_str(),
                    "Browser document changed"
                        | "Browser element disappeared"
                        | "Browser restarted"
                ) {
                    if let Some(rebound) = self
                        .rebind_oauth_browser_region(owner, card_id, tab_id)
                        .await
                    {
                        if self
                            .owned
                            .rebind_browser_region_card(
                                session_id,
                                card_id,
                                &previous,
                                rebound.clone(),
                            )
                            .is_ok()
                        {
                            *current_region = Some(rebound);
                        }
                    }
                }
            }
        }
    }

    async fn cleanup_oauth_browser_tab(&self, owner: &str, card_id: &str, tab_id: &str) {
        let user = self.provider_account_authority_owner_user_id(owner);
        let _ = self
            .kernel_browser_operation(
                &user,
                None,
                "host.browser",
                serde_json::json!({
                    "op": "popup_region",
                    "card_id": card_id,
                    "tab_id": tab_id,
                    "release": true
                }),
            )
            .await;
        let _ = self
            .kernel_browser_operation(
                &user,
                None,
                "host.browser",
                serde_json::json!({
                    "op": "close",
                    "tab_id": tab_id
                }),
            )
            .await;
    }
}

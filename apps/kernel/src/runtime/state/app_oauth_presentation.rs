//! Kernel-owned interactive presentation and owner binding handoff for App OAuth 2.0 PKCE flows.
//!
//! Reuses existing registered card types only (`popup_browser_region` Cancel-only during sign-in,
//! then `app_binding_permission` Allow/Deny for `GrantAppAccount`). No authorization codes, tokens,
//! or client secrets leave the kernel host.
use super::runtime_vault_unlock_state::CloseInteractionOnDrop;
use super::KernelRuntimeState;
use crate::local::{
    AppAccountAuthKind, AppAccountEndpoint, AppOAuthBindOnComplete, AppOAuthBindingStatus,
    GrantAppAccountRequest, LocalDaemonRequest, LocalDaemonResponse, UiActionAgent,
};
use crate::runtime::app_oauth::{
    OAuthError, OAuthErrorCode, OAuthFlowSnapshot, OAuthFlowState, OAuthVaultFlowStore,
};
use crate::runtime::ui_surface::{UiAudience, UiClient, UiTarget};
use crate::session::{
    RuntimeInteraction, RuntimeInteractionBrowserRegion, RuntimeInteractionChoice,
    RuntimeInteractionChoiceStyle, RuntimeInteractionView,
};
use std::sync::Arc;
use std::time::Duration;

type FlowReceiver = tokio::sync::watch::Receiver<OAuthFlowSnapshot>;

/// How long the sign-in page may take to show a region before the flow ends as `browser_unavailable`.
const OAUTH_CONSENT_PAGE_WAIT: Duration = Duration::from_secs(30);
/// Best-effort deadline for bringing Browser forward or returning focus to the calling App.
const OAUTH_UI_SURFACE_DEADLINE: Duration = Duration::from_secs(5);

async fn wait_for_oauth_flow_end(flow_rx: &mut FlowReceiver) -> OAuthFlowSnapshot {
    loop {
        let snap = flow_rx.borrow().clone();
        if matches!(
            snap.state,
            OAuthFlowState::Completed | OAuthFlowState::Failed
        ) || flow_rx.changed().await.is_err()
        {
            return flow_rx.borrow().clone();
        }
    }
}

/// Only return focus to the calling App when sign-in actually finished or was explicitly
/// cancelled/denied — never steal focus 5 minutes later after an abandoned `callback_timeout`.
fn should_return_to_calling_app(snapshot: &OAuthFlowSnapshot) -> bool {
    match snapshot.state {
        OAuthFlowState::Completed => true,
        OAuthFlowState::Failed => {
            snapshot.error_code.as_deref() != Some(OAuthErrorCode::CallbackTimeout.as_str())
        }
        OAuthFlowState::AwaitingCallback | OAuthFlowState::Exchanging => false,
    }
}

/// Resolves once the flow's binding was denied from outside the binding card (`cancel_flow`).
async fn oauth_binding_cancelled(flow_rx: &mut FlowReceiver) {
    loop {
        if flow_rx.borrow_and_update().binding_status == Some(AppOAuthBindingStatus::Denied) {
            return;
        }
        if flow_rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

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
    pub(super) origin_client: Option<UiClient>,
    pub(super) session_id: String,
    pub(super) installation_id: String,
    pub(super) app_id: Option<String>,
    pub(super) app_display_name: String,
    pub(super) provider_id: String,
    pub(super) login_hint: Option<String>,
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

pub(super) fn friendly_app_name_from_id(app_id: &str) -> String {
    let segment = app_id.trim().rsplit('.').next().unwrap_or("").trim();
    if segment.is_empty() {
        return "this app".to_owned();
    }
    let mut chars = segment.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => "this app".to_owned(),
    }
}

fn is_mail_oauth(app_id: Option<&str>, endpoints: &[AppAccountEndpoint]) -> bool {
    app_id.is_some_and(|id| id.eq_ignore_ascii_case("com.chariox.mail"))
        || endpoints
            .iter()
            .any(|ep| matches!(ep.port, 143 | 465 | 587 | 993 | 2525))
}

fn format_oauth_binding_card(
    app_display_name: &str,
    provider_label: &str,
    login_hint: Option<&str>,
    is_mail: bool,
) -> (String, String) {
    let app_name = if app_display_name.trim().is_empty() {
        "this app"
    } else {
        app_display_name.trim()
    };
    let title = format!("Connect {provider_label} to {app_name}");
    let account_phrase = match login_hint.map(str::trim).filter(|hint| !hint.is_empty()) {
        Some(email) => format!("your {provider_label} account {email}"),
        None => format!("your {provider_label} account"),
    };
    let body = if is_mail {
        format!("Let {app_name} use {account_phrase} for email?")
    } else {
        format!("Let {app_name} use {account_phrase}?")
    };
    (title, body)
}

fn oauth_surface_agent(spec: &AppOAuthPresentationSpec) -> UiActionAgent {
    UiActionAgent {
        id: spec
            .app_id
            .clone()
            .unwrap_or_else(|| spec.installation_id.clone()),
        name: spec.app_display_name.clone(),
        colour: crate::session::EnvironmentActorColor::Blue,
    }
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
        let Some(opened_tab) = self
            .open_oauth_browser_tab(&spec.owner, &spec.authorization_url)
            .await
        else {
            self.fail_oauth_flow_browser(
                &spec,
                "The Chariox browser could not open the sign-in page",
            );
            return;
        };
        let tab_id = opened_tab.tab_id.clone();

        let (final_state, return_focus) = if matches!(
            flow_rx.borrow().state,
            OAuthFlowState::Completed | OAuthFlowState::Failed
        ) {
            (flow_rx.borrow().state.clone(), false)
        } else {
            let browser_fronted = self.bring_oauth_browser_to_front(&spec).await;

            if browser_fronted {
                let final_snapshot = wait_for_oauth_flow_end(&mut flow_rx).await;
                let should_return = should_return_to_calling_app(&final_snapshot);
                (final_snapshot.state, should_return)
            } else {
                let state = match self
                    .await_oauth_consent_region(&spec, &card_id, &tab_id, &mut flow_rx)
                    .await
                {
                    Ok(region) => {
                        self.present_oauth_consent_card(
                            &spec,
                            &card_id,
                            &tab_id,
                            region,
                            &mut flow_rx,
                        )
                        .await
                    }
                    Err(state) => state,
                };
                (state, false)
            }
        };

        // Return focus to the calling App right before closing the OAuth tab so the user
        // never sees an empty/previous Browser tab flash on screen before returning.
        if return_focus {
            let _ = self.return_to_calling_app(&spec).await;
        }
        self.cleanup_oauth_browser_tab(&spec.owner, &card_id, &opened_tab)
            .await;

        if final_state == OAuthFlowState::Completed {
            if let Some(bind) = spec.bind_on_complete.clone() {
                self.run_oauth_binding_handoff(&spec, bind, &mut flow_rx)
                    .await;
            }
        }
    }

    async fn invoke_oauth_ui_action(
        &self,
        spec: &AppOAuthPresentationSpec,
        action: &str,
        input: serde_json::Value,
    ) -> bool {
        let persons_screen = |person: &str| self.same_owner(person, &spec.owner);
        let audience = UiAudience {
            origin: spec.origin_client.as_ref(),
            person: &persons_screen,
        };
        let Ok(surface_id) = self.ui_surfaces.resolve(&UiTarget::default(), &audience) else {
            return false;
        };
        let Ok(registered) = self.ui_surfaces.registrations(&surface_id) else {
            return false;
        };
        if registered.iter().all(|decl| decl.name != action) {
            return false;
        }
        match self
            .ui_surfaces
            .call(
                &surface_id,
                oauth_surface_agent(spec),
                action,
                input,
                OAUTH_UI_SURFACE_DEADLINE,
                std::future::pending(),
            )
            .await
        {
            Ok(_) => true,
            Err(error) => {
                tracing::debug!(
                    flow_id = %spec.flow_id,
                    action,
                    code = %error.code,
                    "best-effort OAuth UI surface call did not complete"
                );
                false
            }
        }
    }

    async fn bring_oauth_browser_to_front(&self, spec: &AppOAuthPresentationSpec) -> bool {
        self.invoke_oauth_ui_action(spec, "app.open", serde_json::json!({ "app": "browser" }))
            .await
    }

    async fn return_to_calling_app(&self, spec: &AppOAuthPresentationSpec) -> bool {
        let target_app = Some(spec.installation_id.as_str())
            .filter(|id| !id.trim().is_empty())
            .or_else(|| spec.app_id.as_deref().filter(|id| !id.trim().is_empty()))
            .unwrap_or(spec.app_display_name.as_str());
        let daemon_id = self.owned.config_projection.snapshot().daemon_id;
        let input = if daemon_id.trim().is_empty() {
            serde_json::json!({ "app": target_app })
        } else {
            serde_json::json!({ "app": target_app, "machine": daemon_id })
        };
        self.invoke_oauth_ui_action(spec, "app.open_installed", input)
            .await
    }

    fn fail_oauth_flow_browser(&self, spec: &AppOAuthPresentationSpec, message: &str) {
        self.app_control().oauth_flows().fail_flow(
            &spec.owner,
            &spec.flow_id,
            OAuthError::new(
                OAuthErrorCode::BrowserUnavailable,
                Some(&spec.provider_id),
                message,
                true,
            ),
        );
    }

    /// The consent card shows the provider's page, so it waits until that page has a region to
    /// show. A page that never shows one within `OAUTH_CONSENT_PAGE_WAIT` ends the flow instead
    /// of leaving a card with nothing to sign in on.
    async fn await_oauth_consent_region(
        &self,
        spec: &AppOAuthPresentationSpec,
        card_id: &str,
        tab_id: &str,
        flow_rx: &mut FlowReceiver,
    ) -> Result<RuntimeInteractionBrowserRegion, OAuthFlowState> {
        let deadline = tokio::time::Instant::now() + OAUTH_CONSENT_PAGE_WAIT;
        loop {
            let state = flow_rx.borrow().state;
            if matches!(state, OAuthFlowState::Completed | OAuthFlowState::Failed) {
                return Err(state);
            }
            if let Some(region) = self
                .rebind_oauth_browser_region(&spec.owner, card_id, tab_id)
                .await
            {
                return Ok(region);
            }
            if tokio::time::Instant::now() >= deadline {
                self.fail_oauth_flow_browser(
                    spec,
                    "The sign-in page did not load in the Chariox browser",
                );
                return Err(flow_rx.borrow().state);
            }
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(250)) => {}
                changed = flow_rx.changed() => {
                    if changed.is_err() {
                        return Err(flow_rx.borrow().state);
                    }
                }
            }
        }
    }

    async fn present_oauth_consent_card(
        &self,
        spec: &AppOAuthPresentationSpec,
        card_id: &str,
        tab_id: &str,
        region: RuntimeInteractionBrowserRegion,
        flow_rx: &mut FlowReceiver,
    ) -> OAuthFlowState {
        let provider_label = provider_display_name(&spec.provider_id);
        let interaction = RuntimeInteraction::for_kernel_operation(
            card_id.to_owned(),
            format!("app_oauth:{}", spec.flow_id),
            format!("Sign in with {provider_label}"),
            format!(
                "Finish signing in with {provider_label} in Browser. This closes automatically once sign-in finishes."
            ),
            vec![RuntimeInteractionChoice::new(
                "cancel",
                "Cancel",
                "cancel",
                Some(RuntimeInteractionChoiceStyle::Secondary),
            )],
        )
        .with_card_type("popup_browser_region")
        .with_view(RuntimeInteractionView {
            room_browser: None,
            browser_region: region.clone(),
        });

        let card_rx = match self
            .create_kernel_operation_interaction(
                crate::runtime::state::InteractionSurface::named("popup_browser_region"),
                &spec.session_id,
                &spec.owner,
                interaction,
            )
            .await
        {
            Ok(rx) => rx,
            Err(error) => {
                tracing::warn!(
                    flow_id = %spec.flow_id,
                    %error,
                    "failed to register OAuth popup_browser_region card"
                );
                return wait_for_oauth_flow_end(flow_rx).await.state;
            }
        };
        let _close_consent_card = CloseInteractionOnDrop {
            state: self.clone(),
            session_id: spec.session_id.clone(),
            interaction_id: card_id.to_owned(),
            handed_over: None,
        };
        self.drive_oauth_consent_card(spec, card_id, tab_id, region, flow_rx, card_rx)
            .await
    }

    async fn drive_oauth_consent_card(
        &self,
        spec: &AppOAuthPresentationSpec,
        card_id: &str,
        tab_id: &str,
        mut current_region: RuntimeInteractionBrowserRegion,
        flow_rx: &mut FlowReceiver,
        mut card_rx: tokio::sync::oneshot::Receiver<super::PendingInteractionResolution>,
    ) -> OAuthFlowState {
        let mut rebind_tick = tokio::time::interval(Duration::from_millis(750));
        rebind_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        rebind_tick.tick().await;

        loop {
            let state = flow_rx.borrow().state;
            if matches!(state, OAuthFlowState::Completed | OAuthFlowState::Failed) {
                return state;
            }
            tokio::select! {
                changed = flow_rx.changed() => {
                    if changed.is_err() {
                        return flow_rx.borrow().state;
                    }
                }
                _ = &mut card_rx => {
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
                    self.refresh_oauth_card_region(
                        &spec.owner,
                        &spec.session_id,
                        card_id,
                        tab_id,
                        &mut current_region,
                    ).await;
                }
            }
        }
    }

    async fn run_oauth_binding_handoff(
        &self,
        spec: &AppOAuthPresentationSpec,
        bind: AppOAuthBindOnComplete,
        flow_rx: &mut FlowReceiver,
    ) {
        self.app_control().oauth_flows().set_binding_outcome(
            &spec.owner,
            &spec.flow_id,
            AppOAuthBindingStatus::AwaitingApproval,
            None,
        );

        let bind_card_id = format!("app-oauth-bind-{}", spec.flow_id);
        let provider_label = provider_display_name(&spec.provider_id);
        let (bind_title, bind_body) = format_oauth_binding_card(
            &spec.app_display_name,
            &provider_label,
            spec.login_hint.as_deref(),
            is_mail_oauth(spec.app_id.as_deref(), &spec.tcp_endpoints),
        );
        let bind_interaction = RuntimeInteraction::for_kernel_operation(
            bind_card_id.clone(),
            format!("app_oauth_bind:{}", spec.flow_id),
            bind_title,
            bind_body,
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

        // `None`: the owner cancelled the sign-in from the App before answering the card.
        let answer = tokio::select! {
            answer = tokio::time::timeout(Duration::from_secs(300), receiver) => Some(answer),
            () = oauth_binding_cancelled(flow_rx) => None,
        };
        let approved = matches!(
            answer,
            Some(Ok(Ok(answer))) if answer.status == "answered" && answer.choice_id.as_deref() == Some("allow")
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

    async fn open_oauth_browser_tab(
        &self,
        owner: &str,
        url: &str,
    ) -> Option<OpenedOAuthBrowserTab> {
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
            Ok(value) => {
                value
                    .get("tab_id")
                    .and_then(|v| v.as_str())
                    .map(|tab_id| OpenedOAuthBrowserTab {
                        tab_id: tab_id.to_owned(),
                        generation: value.get("generation").and_then(|v| v.as_u64()),
                    })
            }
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
        current_region: &mut RuntimeInteractionBrowserRegion,
    ) {
        let previous = current_region.clone();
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
                    *current_region = *region;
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
                            *current_region = rebound;
                        }
                    }
                }
            }
        }
    }

    async fn cleanup_oauth_browser_tab(
        &self,
        owner: &str,
        card_id: &str,
        opened: &OpenedOAuthBrowserTab,
    ) {
        let user = self.provider_account_authority_owner_user_id(owner);
        let _ = self
            .kernel_browser_operation(
                &user,
                None,
                "host.browser",
                serde_json::json!({
                    "op": "popup_region",
                    "card_id": card_id,
                    "tab_id": opened.tab_id,
                    "release": true
                }),
            )
            .await;
        let close_with_generation = |generation: u64| {
            serde_json::json!({
                "op": "close",
                "tab_id": opened.tab_id,
                "generation": generation,
            })
        };
        if let Some(generation) = opened.generation {
            if self
                .kernel_browser_operation(
                    &user,
                    None,
                    "host.browser",
                    close_with_generation(generation),
                )
                .await
                .is_ok()
            {
                return;
            }
        }
        // Fallback: browser generation may be absent or may have advanced while the user interacted.
        let fresh_generation = self
            .kernel_browser_operation(
                &user,
                None,
                "host.browser",
                serde_json::json!({ "op": "state" }),
            )
            .await
            .ok()
            .and_then(|state| state.get("generation").and_then(|v| v.as_u64()));
        let close_params = match fresh_generation {
            Some(generation) => close_with_generation(generation),
            None => serde_json::json!({
                "op": "close",
                "tab_id": opened.tab_id,
            }),
        };
        if let Err(error) = self
            .kernel_browser_operation(&user, None, "host.browser", close_params)
            .await
        {
            tracing::warn!(
                tab_id = %opened.tab_id,
                %error,
                "failed to close kernel browser tab after OAuth flow"
            );
        }
    }
}

#[derive(Debug, Clone)]
struct OpenedOAuthBrowserTab {
    tab_id: String,
    generation: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Row 951: the binding wait ends when the owner cancels from the App, so the binding card
    /// closes and the unbound credential is removed.
    #[tokio::test]
    async fn the_binding_wait_ends_when_the_flow_binding_is_denied() {
        let (notify, mut rx) = tokio::sync::watch::channel(OAuthFlowSnapshot {
            flow_id: "oauth-1".into(),
            installation_id: "inst-mail".into(),
            provider_id: "google".into(),
            state: OAuthFlowState::Completed,
            authorization_url: String::new(),
            redirect_uri: String::new(),
            vault_credential_id: Some("mail-google".into()),
            error_code: None,
            error_message: None,
            binding_status: Some(AppOAuthBindingStatus::AwaitingApproval),
            bound_account: None,
        });
        let waiting = tokio::spawn(async move { oauth_binding_cancelled(&mut rx).await });
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        notify.send_modify(|snap| snap.binding_status = Some(AppOAuthBindingStatus::Denied));
        tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("the binding wait ends")
            .unwrap();
    }

    /// Row 1380: post-OAuth binding card uses plain words instead of installation_id/auth_kind/host:port jargon.
    #[test]
    fn the_binding_card_uses_plain_words_without_technical_jargon() {
        let mail_endpoints = vec![
            AppAccountEndpoint {
                host: "imap.gmail.com".into(),
                port: 993,
                starttls: false,
            },
            AppAccountEndpoint {
                host: "smtp.gmail.com".into(),
                port: 465,
                starttls: false,
            },
        ];
        let (title, body) = format_oauth_binding_card(
            "Mail",
            "Google",
            Some("miguel@gmail.com"),
            is_mail_oauth(Some("com.chariox.mail"), &mail_endpoints),
        );
        assert_eq!(title, "Connect Google to Mail");
        assert_eq!(
            body,
            "Let Mail use your Google account miguel@gmail.com for email?"
        );
        assert!(!body.contains("auth_kind"));
        assert!(!body.contains("imap.gmail.com"));
        assert!(!body.contains("993"));
        assert!(!body.contains("phone-9-1"));

        let (_, no_hint) = format_oauth_binding_card("Mail", "Google", None, true);
        assert_eq!(no_hint, "Let Mail use your Google account for email?");

        assert_eq!(friendly_app_name_from_id("com.chariox.mail"), "Mail");
    }

    struct NoopVaultStore;
    impl OAuthVaultFlowStore for NoopVaultStore {
        fn load_client_config(
            &self,
            _vault_key: &str,
        ) -> Option<crate::runtime::app_oauth::OAuthClientVaultConfig> {
            None
        }
        fn store_oauth_credential(
            &self,
            _credential_id: &str,
            _allowed_hosts: &[String],
            _username: Option<&str>,
            _credential: &crate::runtime::app_oauth::StoredOAuthCredential,
        ) -> Result<(), OAuthError> {
            Ok(())
        }
        fn delete_oauth_credential(&self, _credential_id: &str) -> Result<(), OAuthError> {
            Ok(())
        }
    }

    fn sample_oauth_spec(origin_client: Option<UiClient>) -> AppOAuthPresentationSpec {
        AppOAuthPresentationSpec {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            origin_client,
            session_id: String::new(),
            installation_id: "app_374e367c".into(),
            app_id: Some("com.chariox.mail".into()),
            app_display_name: "Mail".into(),
            provider_id: "google".into(),
            login_hint: Some("miguel@gmail.com".into()),
            flow_id: "oauth-r1379".into(),
            authorization_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            vault_credential_id: "mail-oauth-google".into(),
            tcp_endpoints: vec![],
            bind_on_complete: None,
            pre_existing_credential: false,
            vault_store: Arc::new(NoopVaultStore),
        }
    }

    /// Row 1379: OAuth brings Browser forward via UiSurfaces and returns focus to Mail when done,
    /// while remaining best-effort when no screen is open.
    #[tokio::test]
    async fn oauth_ui_surface_brings_browser_to_front_and_returns_to_calling_app() {
        let worktree = crate::test_support::TestWorktree::new("oauth-r1379");
        let config = crate::config::DaemonConfig::for_tests()
            .with_session_history_root(worktree.path().join("history"));
        let app = crate::DaemonApp::bootstrap(config).unwrap();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            2,
        );
        let state = router.runtime_state().clone();

        // With no open screen, best-effort calls return false without failing or blocking.
        let spec_without_screen = sample_oauth_spec(None);
        assert!(
            !state
                .bring_oauth_browser_to_front(&spec_without_screen)
                .await
        );
        assert!(!state.return_to_calling_app(&spec_without_screen).await);

        let client = UiClient {
            id: "phone-client-1".into(),
            person: crate::session::DEFAULT_LOCAL_USER_ID.into(),
        };
        let mut stream = state
            .ui_surfaces
            .open_stream("sub-r1379", &client, "pub-key-1")
            .expect("open ui surface stream");
        let registrations: Vec<_> = crate::runtime::ui_surface::catalogue()
            .iter()
            .filter(|a| a.name == "app.open" || a.name == "app.open_installed")
            .cloned()
            .collect();
        state
            .ui_surfaces
            .register(
                &client,
                crate::local::RegisterUiSurfaceRequest {
                    subscription_request_id: "sub-r1379".into(),
                    name: "Phone".into(),
                    kind: crate::local::UiSurfaceKind::Phone,
                    registrations,
                    state: serde_json::json!({ "focused_at_ms": 100 }),
                },
            )
            .expect("register phone ui surface");

        let spec = sample_oauth_spec(Some(client.clone()));
        let surfaces = state.ui_surfaces.clone();
        let responder = tokio::spawn(async move {
            let mut seen = Vec::new();
            for _ in 0..2 {
                let Some(event) = stream.events.recv().await else {
                    break;
                };
                if let crate::transport::kernel_protocol::KernelEvent::UiActionRequested {
                    call_id,
                    action,
                    input,
                    ..
                } = event
                {
                    seen.push((action, input));
                    surfaces
                        .answer(
                            &client,
                            crate::local::AnswerUiActionRequest {
                                call_id,
                                ok: true,
                                value: Some(serde_json::json!({ "opened": true })),
                                code: None,
                                message: None,
                            },
                        )
                        .expect("answer ui action");
                }
            }
            seen
        });

        assert!(state.bring_oauth_browser_to_front(&spec).await);
        assert!(state.return_to_calling_app(&spec).await);

        let seen = tokio::time::timeout(Duration::from_secs(5), responder)
            .await
            .expect("responder finishes")
            .unwrap();
        let expected_daemon_id = state.owned.config_projection.snapshot().daemon_id;
        assert!(!expected_daemon_id.trim().is_empty());
        assert_eq!(
            seen,
            vec![
                (
                    "app.open".to_owned(),
                    serde_json::json!({ "app": "browser" })
                ),
                (
                    "app.open_installed".to_owned(),
                    serde_json::json!({
                        "app": "app_374e367c",
                        "machine": expected_daemon_id,
                    })
                ),
            ]
        );
    }

    #[test]
    fn oauth_return_to_calling_app_skips_abandoned_callback_timeout() {
        let base_snapshot = |state: OAuthFlowState, error_code: Option<&str>| OAuthFlowSnapshot {
            flow_id: "oauth-r1379".into(),
            installation_id: "app_374e367c".into(),
            provider_id: "google".into(),
            state,
            authorization_url: String::new(),
            redirect_uri: String::new(),
            vault_credential_id: None,
            error_code: error_code.map(str::to_owned),
            error_message: None,
            binding_status: None,
            bound_account: None,
        };

        assert!(should_return_to_calling_app(&base_snapshot(
            OAuthFlowState::Completed,
            None,
        )));
        assert!(should_return_to_calling_app(&base_snapshot(
            OAuthFlowState::Failed,
            Some(OAuthErrorCode::AccessDenied.as_str()),
        )));
        assert!(!should_return_to_calling_app(&base_snapshot(
            OAuthFlowState::Failed,
            Some(OAuthErrorCode::CallbackTimeout.as_str()),
        )));
        assert!(!should_return_to_calling_app(&base_snapshot(
            OAuthFlowState::AwaitingCallback,
            None,
        )));
    }

    /// Row 1457: cancelling OAuth sign-in closes the opened Browser tab cleanly by supplying the
    /// browser's generation on `host.browser` `close` (without generation, `kernel-browser-host`
    /// rejects `close` with `stale_epoch` and leaves the Google OAuth tab open).
    #[tokio::test]
    async fn row_1457_oauth_cleanup_closes_browser_tab_with_generation() {
        let worktree = crate::test_support::TestWorktree::new("oauth-r1457");
        let config = crate::config::DaemonConfig::for_tests()
            .with_session_history_root(worktree.path().join("history"));
        let app = crate::DaemonApp::bootstrap(config).unwrap();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            2,
        );
        let state = router.runtime_state().clone();
        let log = worktree.path().join("browser-requests.ndjson");
        let script = worktree.path().join("oauth-browser-fixture.sh");
        let fixture = format!(
            r#"#!/bin/sh
LOG={log}
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$LOG"
  id=${{line#*:}}
  id=${{id%%,*}}
  case "$line" in
    *'"method":"health"'*)
      printf '{{"id":%s,"ok":true,"result":{{"state":"ready","process_id":%s,"diagnostic_code":null}}}}\n' "$id" "$$"
      ;;
    *'"method":"shutdown"'*)
      printf '{{"id":%s,"ok":true,"result":{{"state":"stopped","process_id":null,"diagnostic_code":null}}}}\n' "$id"
      exit 0
      ;;
    *'"method":"host.protect"'*|*'"method":"host.revoke_subscriptions"'*|*'"method":"host.downloads.cleanup"'*|*'"method":"host.computer.retire"'*|*'"method":"host.browser.retire_input"'*)
      printf '{{"id":%s,"ok":true,"result":{{}}}}\n' "$id"
      ;;
    *'"release":true'*)
      printf '{{"id":%s,"ok":true,"result":{{"released":true}}}}\n' "$id"
      ;;
    *'"op":"open"'*)
      printf '{{"id":%s,"ok":true,"result":{{"generation":7,"tab_id":"oauth-tab-1","tabs":[{{"tab_id":"oauth-tab-1","document_id":"doc-oauth-1","url":"https://accounts.google.com/o/oauth2/v2/auth"}}]}}}}\n' "$id"
      ;;
    *'"op":"close"'*'"generation":7'*|*'"generation":7'*'"op":"close"'*)
      printf '{{"id":%s,"ok":true,"result":{{"generation":7,"tabs":[]}}}}\n' "$id"
      ;;
    *'"op":"close"'*)
      printf '{{"id":%s,"ok":false,"error":{{"code":"stale_epoch","message":"generation required"}}}}\n' "$id"
      ;;
    *'"op":"state"'*)
      printf '{{"id":%s,"ok":true,"result":{{"generation":7,"tabs":[{{"tab_id":"oauth-tab-1","document_id":"doc-oauth-1"}}]}}}}\n' "$id"
      ;;
    *)
      printf '{{"id":%s,"ok":true,"result":{{"generation":7,"tabs":[]}}}}\n' "$id"
      ;;
  esac
done
"#,
            log = serde_json::to_string(&log.display().to_string()).unwrap()
        );
        std::fs::write(&script, fixture).unwrap();
        let user =
            state.provider_account_authority_owner_user_id(crate::session::DEFAULT_LOCAL_USER_ID);
        state
            .owned
            .kernel_browser_host
            .install_fixture_backend(&user, &script, worktree.path());
        state
            .owned
            .kernel_browser_host
            .protected_request(
                &user,
                None,
                "host.browser",
                serde_json::json!({"op": "start"}),
                serde_json::json!({"values": [], "targets": [], "unknown": false}),
            )
            .unwrap();

        let opened = state
            .open_oauth_browser_tab(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "https://accounts.google.com/o/oauth2/v2/auth",
            )
            .await
            .expect("open_oauth_browser_tab returns opened tab");
        state
            .cleanup_oauth_browser_tab(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "app-oauth-consent-r1457",
                &opened,
            )
            .await;

        let raw = std::fs::read_to_string(&log).expect("fixture log written");
        let close_reqs: Vec<serde_json::Value> = raw
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|v| v["params"]["op"] == "close")
            .collect();
        assert!(
            close_reqs.iter().any(|req| {
                req["params"]["tab_id"] == "oauth-tab-1" && req["params"]["generation"] == 7
            }),
            "close request must carry browser generation 7 so kernel-browser-host closes the OAuth tab; saw: {close_reqs:?}"
        );
    }
}

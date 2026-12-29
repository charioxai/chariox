// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Kernel-owned interactive presentation and owner binding handoff for App OAuth 2.0 PKCE flows.
//!
//! Reuses existing registered card types only (`popup_browser_region` Cancel-only during sign-in,
//! then `app_binding_permission` Allow/Deny for `GrantAppAccount`). No authorization codes, tokens,
//! or client secrets leave the kernel host.
use super::runtime_vault_unlock_state::CloseInteractionOnDrop;
use super::KernelRuntimeState;
use crate::local::{
    AppAccountAuthKind, AppAccountEndpoint, AppOAuthBindingStatus, GrantAppAccountRequest,
    LocalDaemonRequest, LocalDaemonResponse, UiActionAgent,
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

pub type FlowReceiver = tokio::sync::watch::Receiver<OAuthFlowSnapshot>;

/// How long the sign-in page may take to show a region before the flow ends as `browser_unavailable`.
pub const OAUTH_CONSENT_PAGE_WAIT: Duration = Duration::from_secs(30);
/// Best-effort deadline for bringing Browser forward or returning focus to the calling App.
pub const OAUTH_UI_SURFACE_DEADLINE: Duration = Duration::from_secs(5);
/// Row 1379: how long one look at the sign-in tab parks on the Browser's change signal.
pub const OAUTH_TAB_WATCH_PARK_MS: u64 = 10_000;
/// Row 1379: the gap after a woken park, so a busy page cannot turn the watch into a poll.
pub const OAUTH_TAB_WATCH_GAP: Duration = Duration::from_millis(250);
/// Row 1379: the wait before the next look when the Browser gave no change signal to park on.
pub const OAUTH_TAB_WATCH_RETRY: Duration = Duration::from_secs(1);

/// Row 1379: what one look at the Browser found about the sign-in tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthTabLook {
    /// The tab is open; `signal` is the Browser change count to park after.
    Open { signal: Option<u64> },
    /// The tab, or the whole Browser, is gone.
    Closed,
    /// The Browser could not be read: look again later.
    Unknown,
}

pub fn look_for_oauth_tab(state: &serde_json::Value, tab_id: &str) -> OAuthTabLook {
    let Some(tabs) = state.get("tabs").and_then(serde_json::Value::as_array) else {
        return OAuthTabLook::Unknown;
    };
    if tabs
        .iter()
        .any(|tab| tab.get("tab_id").and_then(serde_json::Value::as_str) == Some(tab_id))
    {
        OAuthTabLook::Open {
            signal: state
                .get("_state_signal")
                .and_then(serde_json::Value::as_u64),
        }
    } else {
        OAuthTabLook::Closed
    }
}

/// Row 1379: waits for the flow to end, or for the person to close its sign-in tab (or the
/// Browser). `None` means the tab is gone: two looks in a row must miss it, so a Browser that
/// re-reads its tabs never ends a sign-in. `park` waits between looks.
pub async fn wait_for_oauth_flow_end_or_tab_closed<L, LF, P, PF>(
    flow_rx: &mut FlowReceiver,
    mut look: L,
    mut park: P,
) -> Option<OAuthFlowSnapshot>
where
    L: FnMut() -> LF,
    LF: std::future::Future<Output = OAuthTabLook>,
    P: FnMut(Option<u64>) -> PF,
    PF: std::future::Future<Output = ()>,
{
    let mut missed = false;
    loop {
        let after = match look().await {
            OAuthTabLook::Open { signal } => {
                missed = false;
                signal
            }
            OAuthTabLook::Closed if missed => {
                // A flow that ended meanwhile keeps its own outcome.
                let snap = flow_rx.borrow().clone();
                return matches!(
                    snap.state,
                    OAuthFlowState::Completed | OAuthFlowState::Failed
                )
                .then_some(snap);
            }
            OAuthTabLook::Closed => {
                missed = true;
                None
            }
            OAuthTabLook::Unknown => None,
        };
        tokio::select! {
            snap = wait_for_oauth_flow_end(flow_rx) => return Some(snap),
            () = park(after) => {}
        }
    }
}

pub async fn wait_for_oauth_flow_end(flow_rx: &mut FlowReceiver) -> OAuthFlowSnapshot {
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
pub fn should_return_to_calling_app(snapshot: &OAuthFlowSnapshot) -> bool {
    match snapshot.state {
        OAuthFlowState::Completed => true,
        OAuthFlowState::Failed => {
            snapshot.error_code.as_deref() != Some(OAuthErrorCode::CallbackTimeout.as_str())
        }
        OAuthFlowState::AwaitingCallback | OAuthFlowState::Exchanging => false,
    }
}

/// Resolves once the flow's binding was denied from outside the binding card (`cancel_flow`).
pub async fn oauth_binding_cancelled(flow_rx: &mut FlowReceiver) {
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
pub enum OAuthRegionObservation {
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

/// Who asked for a sign-in.
pub enum SignInAsker {
    Person,
    Agent(String),
    /// An agent, and the person already said yes to exactly this sign-in on a card of its own.
    Confirmed,
}

pub struct AppOAuthPresentationSpec {
    pub owner: String,
    pub origin_client: Option<UiClient>,
    pub asker: SignInAsker,
    pub session_id: String,
    pub installation_id: String,
    pub app_id: Option<String>,
    pub app_display_name: String,
    pub provider_id: String,
    pub email: String,
    pub flow_id: String,
    pub authorization_url: String,
    pub vault_credential_id: String,
    pub tcp_endpoints: Vec<AppAccountEndpoint>,
    pub account: String,
    pub credential: String,
    pub pre_existing_credential: bool,
    pub vault_store: Arc<dyn OAuthVaultFlowStore>,
}

pub fn provider_display_name(provider_id: &str) -> String {
    match provider_id.trim().to_ascii_lowercase().as_str() {
        "google" => "Google".to_owned(),
        "microsoft" => "Microsoft".to_owned(),
        "yahoo" => "Yahoo".to_owned(),
        "aol" => "AOL".to_owned(),
        other => other.to_owned(),
    }
}

pub fn friendly_app_name_from_id(app_id: &str) -> String {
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

pub fn is_mail_oauth(app_id: Option<&str>, endpoints: &[AppAccountEndpoint]) -> bool {
    app_id.is_some_and(|id| id.eq_ignore_ascii_case("com.chariox.mail"))
        || endpoints
            .iter()
            .any(|ep| matches!(ep.port, 143 | 465 | 587 | 993 | 2525))
}

pub fn format_oauth_binding_card(
    app_display_name: &str,
    provider_label: &str,
    email: &str,
    is_mail: bool,
    endpoints: &[AppAccountEndpoint],
    asking_agent: Option<&str>,
) -> (String, String) {
    let app_name = if app_display_name.trim().is_empty() {
        "this app"
    } else {
        app_display_name.trim()
    };
    let title = format!("Connect {provider_label} to {app_name}");
    let question = format!(
        "{app_name} use your {provider_label} account {email}{}?",
        if is_mail { " for email" } else { "" }
    );
    let question = match asking_agent {
        Some(agent) => format!("{agent} asks: let {question}"),
        None => format!("Let {question}"),
    };
    let mut servers: Vec<&str> = Vec::new();
    for endpoint in endpoints {
        if !servers.contains(&endpoint.host.as_str()) {
            servers.push(&endpoint.host);
        }
    }
    let servers = match servers.split_last() {
        Some((last, [])) => (*last).to_owned(),
        Some((last, others)) => format!("{} and {last}", others.join(", ")),
        None => String::new(),
    };
    let body = format!("{question} The sign-in is used only with {servers}.");
    (title, body)
}

pub fn oauth_surface_agent(spec: &AppOAuthPresentationSpec) -> UiActionAgent {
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
    pub fn oauth_presentation_session(&self, owner: &str) -> String {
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

    pub fn spawn_app_oauth_presentation(&self, spec: AppOAuthPresentationSpec) {
        let state = self.clone();
        tokio::spawn(async move {
            state.run_app_oauth_presentation(spec).await;
        });
    }

    pub async fn run_app_oauth_presentation(&self, spec: AppOAuthPresentationSpec) {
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

        let mut tab_closed = false;

        let (final_state, return_focus) = if matches!(
            flow_rx.borrow().state,
            OAuthFlowState::Completed | OAuthFlowState::Failed
        ) {
            (flow_rx.borrow().state, false)
        } else {
            let mut surface_rx = self.ui_surfaces.subscribe_registered();
            // Do not gate on global `is_locked()`: a remote owner client may still be live while
            // the phone's own screen is locked (the locked phone's own surface is already torn down).
            let mut browser_fronted = self.bring_oauth_browser_tab_to_front(&spec, &tab_id).await;
            let mut early_outcome: Option<(OAuthFlowState, bool)> = None;

            if !browser_fronted {
                // Row 1379 / Row 2493: with no live screen yet, keep the consent card fallback
                // while watching for a screen to unlock/register so the sign-in tab opens in
                // Browser ONCE after unlocking. Closing the tab or ending the flow finishes at once.
                let mut watch_rx = flow_rx.clone();
                let mut card_flow_rx = flow_rx.clone();
                let unlock_flow_rx = flow_rx.clone();
                let card = async {
                    if self.device_services().is_locked() {
                        let mut lock_rx = self.device_services().subscribe_lock_changes();
                        tokio::select! {
                            _ = lock_rx.wait_for(|locked| !locked) => {}
                            ended = wait_for_oauth_flow_end(&mut card_flow_rx) => return ended.state,
                        }
                        // Give the just-unlocked phone's UI surface a short window to register
                        // before falling back to the consent card.
                        tokio::select! {
                            () = tokio::time::sleep(Duration::from_secs(5)) => {}
                            ended = wait_for_oauth_flow_end(&mut card_flow_rx) => return ended.state,
                        }
                    }
                    match self
                        .await_oauth_consent_region(&spec, &card_id, &tab_id, &mut card_flow_rx)
                        .await
                    {
                        Ok(region) => {
                            self.present_oauth_consent_card(
                                &spec,
                                &card_id,
                                &tab_id,
                                region,
                                &mut card_flow_rx,
                            )
                            .await
                        }
                        Err(state) => state,
                    }
                };
                let front_on_surface = async {
                    loop {
                        if surface_rx.changed().await.is_err() {
                            std::future::pending::<()>().await;
                        }
                        if matches!(
                            unlock_flow_rx.borrow().state,
                            OAuthFlowState::Completed | OAuthFlowState::Failed
                        ) {
                            std::future::pending::<()>().await;
                        }
                        if self.bring_oauth_browser_tab_to_front(&spec, &tab_id).await {
                            break;
                        }
                    }
                };
                enum NoScreenOutcome {
                    Ended(OAuthFlowState),
                    TabClosed,
                    BrowserFronted,
                }
                let outcome = tokio::select! {
                    state = card => NoScreenOutcome::Ended(state),
                    result = self.wait_while_oauth_tab_open(&spec, &tab_id, &mut watch_rx) => match result {
                        Some(snapshot) => NoScreenOutcome::Ended(snapshot.state),
                        None => NoScreenOutcome::TabClosed,
                    },
                    () = front_on_surface => NoScreenOutcome::BrowserFronted,
                };
                match outcome {
                    NoScreenOutcome::Ended(state) => early_outcome = Some((state, false)),
                    NoScreenOutcome::TabClosed => {
                        tab_closed = true;
                        let ended = self
                            .end_oauth_flow_of_closed_tab(&spec, &mut watch_rx)
                            .await;
                        early_outcome = Some((ended.state, false));
                    }
                    NoScreenOutcome::BrowserFronted => {
                        browser_fronted = true;
                    }
                }
            }

            if let Some(done) = early_outcome {
                done
            } else {
                debug_assert!(browser_fronted);
                let final_snapshot = match self
                    .wait_while_oauth_tab_open(&spec, &tab_id, &mut flow_rx)
                    .await
                {
                    Some(snapshot) => snapshot,
                    None => {
                        tab_closed = true;
                        self.end_oauth_flow_of_closed_tab(&spec, &mut flow_rx).await
                    }
                };
                let should_return = should_return_to_calling_app(&final_snapshot);
                (final_snapshot.state, should_return)
            }
        };

        // Return focus to the calling App right before closing the OAuth tab so the user
        // never sees an empty/previous Browser tab flash on screen before returning.
        if return_focus {
            let _ = self.return_to_calling_app(&spec).await;
        }
        if !tab_closed {
            self.cleanup_oauth_browser_tab(&spec.owner, &card_id, &opened_tab)
                .await;
        }

        if final_state == OAuthFlowState::Completed {
            self.run_oauth_binding_handoff(&spec, &mut flow_rx).await;
        }
    }

    pub async fn invoke_oauth_ui_action(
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

    /// Row 1379: the person closed the sign-in page: the App hears `cancelled` (and, with Browser
    /// in front, gets the screen back). A code already being exchanged still finishes.
    pub async fn end_oauth_flow_of_closed_tab(
        &self,
        spec: &AppOAuthPresentationSpec,
        flow_rx: &mut FlowReceiver,
    ) -> OAuthFlowSnapshot {
        self.app_control()
            .oauth_flows()
            .abandon_flow(&spec.owner, &spec.flow_id);
        wait_for_oauth_flow_end(flow_rx).await
    }

    /// Row 1379: one look at the sign-in tab, read from the person's Browser without starting it.
    /// A Browser the person stopped closed the page too; one that cannot be read otherwise (lost and
    /// coming back, busy) is no answer yet.
    pub async fn look_at_oauth_tab(&self, user: &str, tab_id: &str) -> OAuthTabLook {
        match self
            .kernel_browser_operation(
                user,
                None,
                "host.browser",
                serde_json::json!({"op": "state", "state_wait": true}),
            )
            .await
        {
            Ok(state) => look_for_oauth_tab(&state, tab_id),
            Err(_) if self.owned.kernel_browser_host.stopped_on_request(user) => {
                OAuthTabLook::Closed
            }
            Err(_) => OAuthTabLook::Unknown,
        }
    }

    /// Row 1379: the sign-in page's tab, read from the Browser without starting it, parked on
    /// the Browser's change signal between looks. `None` once the tab is gone.
    pub async fn wait_while_oauth_tab_open(
        &self,
        spec: &AppOAuthPresentationSpec,
        tab_id: &str,
        flow_rx: &mut FlowReceiver,
    ) -> Option<OAuthFlowSnapshot> {
        let user = self.provider_account_authority_owner_user_id(&spec.owner);
        let host = self.owned.kernel_browser_host.clone();
        let look = || self.look_at_oauth_tab(&user, tab_id);
        let park = |after: Option<u64>| {
            let (host, user) = (host.clone(), user.clone());
            async move {
                let parked = match after {
                    Some(after) => tokio::task::spawn_blocking(move || {
                        host.state_signal(&user, Some(after), OAUTH_TAB_WATCH_PARK_MS)
                    })
                    .await
                    .is_ok_and(|signalled| signalled.is_ok()),
                    None => false,
                };
                tokio::time::sleep(if parked {
                    OAUTH_TAB_WATCH_GAP
                } else {
                    OAUTH_TAB_WATCH_RETRY
                })
                .await;
            }
        };
        wait_for_oauth_flow_end_or_tab_closed(flow_rx, look, park).await
    }

    pub async fn bring_oauth_browser_to_front(&self, spec: &AppOAuthPresentationSpec) -> bool {
        self.invoke_oauth_ui_action(spec, "app.open", serde_json::json!({ "app": "browser" }))
            .await
    }

    /// Row 2493: prefer revealing the exact OAuth `tab_id` via `browser.tab_show` when the screen
    /// supports it, falling back to `app.open` (`{"app":"browser"}`) on minimal surfaces.
    pub async fn bring_oauth_browser_tab_to_front(
        &self,
        spec: &AppOAuthPresentationSpec,
        tab_id: &str,
    ) -> bool {
        if !tab_id.trim().is_empty() {
            let daemon_id = self.owned.config_projection.snapshot().daemon_id;
            let input = if daemon_id.trim().is_empty() {
                serde_json::json!({ "tab_id": tab_id })
            } else {
                serde_json::json!({ "tab_id": tab_id, "machine": daemon_id })
            };
            if self
                .invoke_oauth_ui_action(spec, "browser.tab_show", input)
                .await
            {
                return true;
            }
        }
        self.bring_oauth_browser_to_front(spec).await
    }

    pub async fn return_to_calling_app(&self, spec: &AppOAuthPresentationSpec) -> bool {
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

    pub fn fail_oauth_flow_browser(&self, spec: &AppOAuthPresentationSpec, message: &str) {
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
    pub async fn await_oauth_consent_region(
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

    pub async fn present_oauth_consent_card(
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

    pub async fn drive_oauth_consent_card(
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

    pub async fn run_oauth_binding_handoff(
        &self,
        spec: &AppOAuthPresentationSpec,
        flow_rx: &mut FlowReceiver,
    ) {
        if matches!(spec.asker, SignInAsker::Confirmed) {
            return self.connect_signed_in_account(spec).await;
        }
        self.app_control().oauth_flows().set_binding_outcome(
            &spec.owner,
            &spec.flow_id,
            AppOAuthBindingStatus::AwaitingApproval,
            None,
        );

        let bind_card_id = format!("app-oauth-bind-{}", spec.flow_id);
        let provider_label = provider_display_name(&spec.provider_id);
        let calendar = spec.credential == "mail-calendar"
            && spec.app_id.as_deref() == Some(crate::local::BUILTIN_MAIL_APP_ID);
        let (bind_title, bind_body) = format_oauth_binding_card(
            if calendar {
                "Mail and Calendar"
            } else {
                &spec.app_display_name
            },
            &provider_label,
            &spec.email,
            !calendar && is_mail_oauth(spec.app_id.as_deref(), &spec.tcp_endpoints),
            &spec.tcp_endpoints,
            match &spec.asker {
                SignInAsker::Agent(name) => Some(name),
                SignInAsker::Person | SignInAsker::Confirmed => None,
            },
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

        self.connect_signed_in_account(spec).await;
    }

    pub async fn connect_signed_in_account(&self, spec: &AppOAuthPresentationSpec) {
        let grant_request = LocalDaemonRequest::GrantAppAccount(GrantAppAccountRequest {
            installation_id: spec.installation_id.clone(),
            account: spec.account.clone(),
            credential: spec.credential.clone(),
            vault_credential_id: spec.vault_credential_id.clone(),
            allow: chariox_app_package::RouteSafety::Write,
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
                let bound = accounts.into_iter().find(|a| a.account == spec.account);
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

    pub async fn cleanup_denied_oauth_credential(&self, spec: &AppOAuthPresentationSpec) {
        if spec.pre_existing_credential {
            return;
        }
        let vault_store = Arc::clone(&spec.vault_store);
        let cred_id = spec.vault_credential_id.clone();
        let _ = tokio::task::spawn_blocking(move || vault_store.delete_oauth_credential(&cred_id))
            .await;
    }

    pub async fn open_oauth_browser_tab(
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

    pub async fn rebind_oauth_browser_region(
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

    pub async fn refresh_oauth_card_region(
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

    pub async fn cleanup_oauth_browser_tab(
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
pub struct OpenedOAuthBrowserTab {
    pub tab_id: String,
    pub generation: Option<u64>,
}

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

type FlowReceiver = tokio::sync::watch::Receiver<OAuthFlowSnapshot>;

/// How long the sign-in page may take to show a region before the flow ends as `browser_unavailable`.
const OAUTH_CONSENT_PAGE_WAIT: Duration = Duration::from_secs(30);
/// Best-effort deadline for bringing Browser forward or returning focus to the calling App.
const OAUTH_UI_SURFACE_DEADLINE: Duration = Duration::from_secs(5);
/// Row 1379: how long one look at the sign-in tab parks on the Browser's change signal.
const OAUTH_TAB_WATCH_PARK_MS: u64 = 10_000;
/// Row 1379: the gap after a woken park, so a busy page cannot turn the watch into a poll.
const OAUTH_TAB_WATCH_GAP: Duration = Duration::from_millis(250);
/// Row 1379: the wait before the next look when the Browser gave no change signal to park on.
const OAUTH_TAB_WATCH_RETRY: Duration = Duration::from_secs(1);

/// Row 1379: what one look at the Browser found about the sign-in tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OAuthTabLook {
    /// The tab is open; `signal` is the Browser change count to park after.
    Open { signal: Option<u64> },
    /// The tab, or the whole Browser, is gone.
    Closed,
    /// The Browser could not be read: look again later.
    Unknown,
}

fn look_for_oauth_tab(state: &serde_json::Value, tab_id: &str) -> OAuthTabLook {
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
async fn wait_for_oauth_flow_end_or_tab_closed<L, LF, P, PF>(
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

/// Who asked for a sign-in.
pub(super) enum SignInAsker {
    Person,
    Agent(String),
    /// An agent, and the person already said yes to exactly this sign-in on a card of its own.
    Confirmed,
}

pub(super) struct AppOAuthPresentationSpec {
    pub(super) owner: String,
    pub(super) origin_client: Option<UiClient>,
    pub(super) asker: SignInAsker,
    pub(super) session_id: String,
    pub(super) installation_id: String,
    pub(super) app_id: Option<String>,
    pub(super) app_display_name: String,
    pub(super) provider_id: String,
    pub(super) email: String,
    pub(super) flow_id: String,
    pub(super) authorization_url: String,
    pub(super) vault_credential_id: String,
    pub(super) tcp_endpoints: Vec<AppAccountEndpoint>,
    pub(super) account: String,
    pub(super) credential: String,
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

        let mut tab_closed = false;

        let (final_state, return_focus) = if matches!(
            flow_rx.borrow().state,
            OAuthFlowState::Completed | OAuthFlowState::Failed
        ) {
            (flow_rx.borrow().state, false)
        } else {
            let browser_fronted = self.bring_oauth_browser_to_front(&spec).await;

            if browser_fronted {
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
            } else {
                // Row 1379: with no screen to bring Browser forward, the consent card shows the page;
                // closing its tab in Browser ends the card and the flow the same way.
                let mut watch_rx = flow_rx.clone();
                let card = async {
                    match self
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
                    }
                };
                let state = tokio::select! {
                    state = card => state,
                    None = self.wait_while_oauth_tab_open(&spec, &tab_id, &mut watch_rx) => {
                        tab_closed = true;
                        self.end_oauth_flow_of_closed_tab(&spec, &mut watch_rx).await.state
                    }
                };
                (state, false)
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

    /// Row 1379: the person closed the sign-in page: the App hears `cancelled` (and, with Browser
    /// in front, gets the screen back). A code already being exchanged still finishes.
    async fn end_oauth_flow_of_closed_tab(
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
    async fn look_at_oauth_tab(&self, user: &str, tab_id: &str) -> OAuthTabLook {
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
    async fn wait_while_oauth_tab_open(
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

    async fn connect_signed_in_account(&self, spec: &AppOAuthPresentationSpec) {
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
            "miguel@gmail.com",
            is_mail_oauth(Some("com.chariox.mail"), &mail_endpoints),
            &mail_endpoints,
            None,
        );
        assert_eq!(title, "Connect Google to Mail");
        assert_eq!(
            body,
            "Let Mail use your Google account miguel@gmail.com for email? \
             The sign-in is used only with imap.gmail.com and smtp.gmail.com."
        );
        assert!(!body.contains("auth_kind"));
        assert!(!body.contains("993"));
        assert!(!body.contains("phone-9-1"));

        let (_, asked) = format_oauth_binding_card(
            "Mail",
            "Google",
            "miguel@gmail.com",
            true,
            &mail_endpoints[..1],
            Some("Scout"),
        );
        assert_eq!(
            asked,
            "Scout asks: let Mail use your Google account miguel@gmail.com for email? \
             The sign-in is used only with imap.gmail.com."
        );

        assert_eq!(friendly_app_name_from_id("com.chariox.mail"), "Mail");
    }

    struct NoopVaultStore;
    impl OAuthVaultFlowStore for NoopVaultStore {
        fn load_client_config(
            &self,
            _vault_key: &str,
        ) -> Result<
            Option<crate::runtime::app_oauth::OAuthClientVaultConfig>,
            crate::runtime::app_oauth::OAuthError,
        > {
            Ok(None)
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
            asker: SignInAsker::Person,
            email: "miguel@gmail.com".into(),
            flow_id: "oauth-r1379".into(),
            authorization_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            vault_credential_id: "mail-oauth-google".into(),
            tcp_endpoints: vec![],
            account: "miguel".into(),
            credential: "mail-account".into(),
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
                    resume_surface_id: None,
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

    fn awaiting_flow() -> (tokio::sync::watch::Sender<OAuthFlowSnapshot>, FlowReceiver) {
        tokio::sync::watch::channel(OAuthFlowSnapshot {
            flow_id: "oauth-r1379".into(),
            installation_id: "app_374e367c".into(),
            provider_id: "google".into(),
            state: OAuthFlowState::AwaitingCallback,
            authorization_url: String::new(),
            redirect_uri: String::new(),
            vault_credential_id: None,
            error_code: None,
            error_message: None,
            binding_status: None,
            bound_account: None,
        })
    }

    /// Plays `looks` in order (then repeats the last one) and counts them.
    fn scripted_looks(
        looks: Vec<OAuthTabLook>,
    ) -> (
        Arc<std::sync::atomic::AtomicUsize>,
        impl FnMut() -> std::future::Ready<OAuthTabLook>,
    ) {
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = Arc::clone(&count);
        let look = move || {
            let n = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::future::ready(looks[n.min(looks.len() - 1)])
        };
        (count, look)
    }

    /// Row 1379: the Browser's tab list says whether the sign-in page is still open.
    #[test]
    fn the_sign_in_tab_is_read_from_the_browser_tab_list() {
        let open = serde_json::json!({
            "generation": 3,
            "tabs": [{"tab_id": "host-tab-other"}, {"tab_id": "host-tab-signin"}],
            "_state_signal": 7
        });
        assert_eq!(
            look_for_oauth_tab(&open, "host-tab-signin"),
            OAuthTabLook::Open { signal: Some(7) }
        );
        assert_eq!(
            look_for_oauth_tab(&open, "host-tab-gone"),
            OAuthTabLook::Closed
        );
        let stopped = serde_json::json!({"state": "stopped", "generation": 3, "tabs": []});
        assert_eq!(
            look_for_oauth_tab(&stopped, "host-tab-signin"),
            OAuthTabLook::Closed,
            "a closed Browser closes the sign-in page too"
        );
        assert_eq!(
            look_for_oauth_tab(&serde_json::json!({}), "host-tab-signin"),
            OAuthTabLook::Unknown
        );
    }

    /// Row 1379: closing the sign-in tab ends the wait, after a second look confirms it.
    #[tokio::test]
    async fn closing_the_sign_in_tab_ends_the_wait() {
        let (_notify, mut rx) = awaiting_flow();
        let (looks, look) = scripted_looks(vec![
            OAuthTabLook::Open { signal: Some(1) },
            OAuthTabLook::Closed,
            OAuthTabLook::Closed,
        ]);
        let parked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let parks = Arc::clone(&parked);
        let ended = tokio::time::timeout(
            Duration::from_secs(5),
            wait_for_oauth_flow_end_or_tab_closed(&mut rx, look, move |after| {
                parks.lock().unwrap().push(after);
                std::future::ready(())
            }),
        )
        .await
        .expect("a closed tab ends the wait");
        assert!(ended.is_none(), "the wait reports the closed tab");
        assert_eq!(looks.load(std::sync::atomic::Ordering::SeqCst), 3);
        assert_eq!(*parked.lock().unwrap(), vec![Some(1), None]);
    }

    /// Row 1379: one look that misses the tab, or a Browser that cannot be read, ends nothing.
    #[tokio::test]
    async fn a_single_missed_look_or_an_unreadable_browser_keeps_the_sign_in() {
        let (notify, mut rx) = awaiting_flow();
        let (looks, look) = scripted_looks(vec![
            OAuthTabLook::Closed,
            OAuthTabLook::Open { signal: None },
            OAuthTabLook::Closed,
            OAuthTabLook::Unknown,
        ]);
        let counted = Arc::clone(&looks);
        let waiting = tokio::spawn(async move {
            wait_for_oauth_flow_end_or_tab_closed(&mut rx, look, |_| {
                tokio::time::sleep(Duration::from_millis(5))
            })
            .await
        });
        while counted.load(std::sync::atomic::Ordering::SeqCst) < 20 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(!waiting.is_finished(), "the sign-in is still waiting");
        notify.send_modify(|snap| snap.state = OAuthFlowState::Completed);
        let ended = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("the completed flow ends the wait")
            .unwrap();
        assert_eq!(
            ended.map(|snap| snap.state),
            Some(OAuthFlowState::Completed)
        );
    }

    /// Row 1379: a sign-in that finishes while its tab is open ends the wait with its outcome,
    /// even while the watch is parked on the Browser.
    #[tokio::test]
    async fn a_completed_sign_in_ends_the_wait_while_the_tab_is_open() {
        let (notify, mut rx) = awaiting_flow();
        let (_looks, look) = scripted_looks(vec![OAuthTabLook::Open { signal: Some(4) }]);
        let waiting = tokio::spawn(async move {
            wait_for_oauth_flow_end_or_tab_closed(&mut rx, look, |_| std::future::pending::<()>())
                .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!waiting.is_finished());
        notify.send_modify(|snap| snap.state = OAuthFlowState::Completed);
        let ended = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("completion wakes a parked watch")
            .unwrap();
        assert_eq!(
            ended.map(|snap| snap.state),
            Some(OAuthFlowState::Completed)
        );
    }

    /// Row 1379: a flow that ended while the tab closed keeps its own outcome.
    #[tokio::test]
    async fn a_flow_that_ended_as_its_tab_closed_keeps_its_outcome() {
        let (notify, mut rx) = awaiting_flow();
        let mut first = true;
        let look = move || {
            if first {
                first = false;
            } else {
                notify.send_modify(|snap| snap.state = OAuthFlowState::Completed);
            }
            std::future::ready(OAuthTabLook::Closed)
        };
        let ended = tokio::time::timeout(
            Duration::from_secs(5),
            wait_for_oauth_flow_end_or_tab_closed(&mut rx, look, |_| std::future::ready(())),
        )
        .await
        .unwrap();
        assert_eq!(
            ended.map(|snap| snap.state),
            Some(OAuthFlowState::Completed)
        );
    }

    /// Row 1379: the watch reads the sign-in tab from the person's Browser; a Browser the person
    /// stopped closed the page, one that cannot be read for another reason is no answer.
    #[tokio::test]
    async fn the_sign_in_tab_look_reads_the_browser_and_a_stopped_browser_closes_it() {
        let worktree = crate::test_support::TestWorktree::new("oauth-r1379-look");
        let config = crate::config::DaemonConfig::for_tests()
            .with_session_history_root(worktree.path().join("history"));
        let app = crate::DaemonApp::bootstrap(config).unwrap();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            2,
        );
        let state = router.runtime_state().clone();
        let user =
            state.provider_account_authority_owner_user_id(crate::session::DEFAULT_LOCAL_USER_ID);
        let root = worktree.path().join("browser");
        std::fs::create_dir_all(&root).unwrap();

        state.install_unstarted_kernel_browser_fixture(&user, &root);
        assert_eq!(
            state.look_at_oauth_tab(&user, "host-tab-fixture").await,
            OAuthTabLook::Unknown,
            "a Browser that is not running and was not stopped is no answer"
        );

        state
            .kernel_browser_operation(
                &user,
                None,
                "host.browser",
                serde_json::json!({"op": "start"}),
            )
            .await
            .unwrap();
        assert!(matches!(
            state.look_at_oauth_tab(&user, "host-tab-fixture").await,
            OAuthTabLook::Open { .. }
        ));
        assert_eq!(
            state.look_at_oauth_tab(&user, "host-tab-signin").await,
            OAuthTabLook::Closed
        );

        state
            .kernel_browser_operation(
                &user,
                None,
                "host.browser",
                serde_json::json!({"op": "stop"}),
            )
            .await
            .unwrap();
        assert_eq!(
            state.look_at_oauth_tab(&user, "host-tab-fixture").await,
            OAuthTabLook::Closed,
            "a Browser the person stopped closed the sign-in page"
        );
    }

    struct ClientConfiguredVault;
    impl OAuthVaultFlowStore for ClientConfiguredVault {
        fn load_client_config(
            &self,
            _vault_key: &str,
        ) -> Result<Option<crate::runtime::app_oauth::OAuthClientVaultConfig>, OAuthError> {
            Ok(Some(crate::runtime::app_oauth::OAuthClientVaultConfig {
                client_id: "row1379-test-client".into(),
                client_secret: None,
            }))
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
    }

    /// Row 1379 (mobian cell 2): the person closes Google's sign-in tab while Mail waits.
    /// (a) Mail's add ends as `cancelled`, as if Cancel sign-in was tapped;
    /// (b) the screen goes back to Mail, the App that asked for the sign-in, not to whatever App
    /// was open before the Browser (Files on the phone). While the tab is open nothing happens.
    #[tokio::test]
    async fn closing_the_sign_in_tab_cancels_the_add_and_returns_to_the_app_that_asked() {
        let worktree = crate::test_support::TestWorktree::new("oauth-r1379-close");
        let config = crate::config::DaemonConfig::for_tests()
            .with_session_history_root(worktree.path().join("history"));
        let app = crate::DaemonApp::bootstrap(config).unwrap();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            2,
        );
        let state = router.runtime_state().clone();
        let owner = crate::session::DEFAULT_LOCAL_USER_ID.to_owned();
        let user = state.provider_account_authority_owner_user_id(&owner);

        // The person's Browser: the sign-in tab is listed until the file `closed` exists.
        let root = worktree.path().join("browser");
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("r1379-controller.sh");
        std::fs::write(&script, r##"set -eu
while IFS= read -r request; do
 printf '%s\n' "$request" >> "$1/requests.log"
 id=${request#*:}; id=${id%%,*}
 if test -e "$1/closed"; then tabs='[{"tab_id":"host-tab-files","document_id":"d0"}]'; else tabs='[{"tab_id":"host-tab-files","document_id":"d0"},{"tab_id":"host-tab-signin","document_id":"d1"}]'; fi
 case "$request" in
  *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
  *'"method":"host.revoke_subscriptions"'*|*'"method":"host.downloads.cleanup"'*|*'"method":"host.protect"'*|*'"method":"host.computer.retire"'*|*'"method":"host.browser.retire_input"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
  *'"op":"state_signal"'*) sleep 0.05; printf '{"id":%s,"ok":true,"result":{"signal":1}}\n' "$id" ;;
  *'"op":"open"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tab_id":"host-tab-signin","tabs":%s}}\n' "$id" "$tabs" ;;
  *'"op":"close"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":%s}}\n' "$id" "$tabs" ;;
  *'"op":"popup_region"'*) printf '{"id":%s,"ok":true,"result":{"state":"unavailable","reason":"Browser restarted"}}\n' "$id" ;;
  *'"op":"start"'*|*'"op":"state"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":%s,"_state_signal":1}}\n' "$id" "$tabs" ;;
  *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
 esac
done
"##).unwrap();
        state
            .owned
            .kernel_browser_host
            .install_fixture_backend(&user, &script, &root);
        state
            .owned
            .kernel_browser_host
            .protected_request(
                &user,
                None,
                "host.browser",
                serde_json::json!({"op":"start"}),
                serde_json::json!({"unknown":false,"values":[],"targets":[]}),
            )
            .unwrap();

        // The phone's screen: it answers every UI action and records them.
        let client = UiClient {
            id: "phone-client-r1379".into(),
            person: owner.clone(),
        };
        let mut stream = state
            .ui_surfaces
            .open_stream("sub-r1379-close", &client, "pub-key-1")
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
                    subscription_request_id: "sub-r1379-close".into(),
                    name: "Phone".into(),
                    kind: crate::local::UiSurfaceKind::Phone,
                    registrations,
                    state: serde_json::json!({ "focused_at_ms": 100 }),
                    resume_surface_id: None,
                },
            )
            .expect("register phone ui surface");
        let seen = Arc::new(std::sync::Mutex::new(
            Vec::<(String, serde_json::Value)>::new(),
        ));
        let recorded = Arc::clone(&seen);
        let surfaces = state.ui_surfaces.clone();
        let answering = client.clone();
        let responder = tokio::spawn(async move {
            while let Some(event) = stream.events.recv().await {
                if let crate::transport::kernel_protocol::KernelEvent::UiActionRequested {
                    call_id,
                    action,
                    input,
                    ..
                } = event
                {
                    recorded.lock().unwrap().push((action, input));
                    let _ = surfaces.answer(
                        &answering,
                        crate::local::AnswerUiActionRequest {
                            call_id,
                            ok: true,
                            value: Some(serde_json::json!({ "opened": true })),
                            code: None,
                            message: None,
                        },
                    );
                }
            }
        });

        let flows = state.app_control().oauth_flows();
        let started = flows
            .start_flow(
                crate::runtime::app_oauth::StartOAuthFlowParams {
                    owner: owner.clone(),
                    installation_id: "app_374e367c".into(),
                    provider_id: "google".into(),
                    vault_credential_id: "mail-oauth-google-r1379".into(),
                    scopes: vec!["https://mail.google.com/".into()],
                    allowed_hosts: vec!["imap.gmail.com".into()],
                    login_hint: Some("miguel@gmail.com".into()),
                    callback_timeout: Some(Duration::from_secs(300)),
                },
                Arc::new(ClientConfiguredVault),
            )
            .await
            .expect("the sign-in starts");
        let mut spec = sample_oauth_spec(Some(client.clone()));
        spec.owner = owner.clone();
        spec.flow_id = started.flow_id.clone();
        spec.authorization_url = started.authorization_url.clone();
        let presenting = {
            let state = state.clone();
            tokio::spawn(async move { state.run_app_oauth_presentation(spec).await })
        };

        // Browser comes forward with the page; while the tab stays open, the add keeps waiting.
        tokio::time::timeout(Duration::from_secs(10), async {
            while seen.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("Browser is brought forward");
        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert_eq!(
            flows.get_flow(&owner, &started.flow_id).unwrap().state,
            OAuthFlowState::AwaitingCallback,
            "an open sign-in tab keeps the add waiting"
        );
        assert_eq!(
            seen.lock().unwrap().clone(),
            vec![(
                "app.open".to_owned(),
                serde_json::json!({ "app": "browser" })
            )]
        );

        // The person closes the sign-in tab.
        std::fs::write(root.join("closed"), "closed\n").unwrap();
        tokio::time::timeout(Duration::from_secs(15), presenting)
            .await
            .expect("closing the sign-in tab ends the sign-in")
            .unwrap();

        // (a) The add ends as a cancel: Mail shows its cancelled state, as after Cancel sign-in.
        let ended = flows.get_flow(&owner, &started.flow_id).unwrap();
        assert_eq!(ended.state, OAuthFlowState::Failed);
        assert_eq!(ended.error_code.as_deref(), Some("cancelled"));
        // (b) The screen goes back to Mail (its installation on this machine), not the previous App.
        let daemon_id = state.owned.config_projection.snapshot().daemon_id;
        assert_eq!(
            seen.lock().unwrap().clone(),
            vec![
                (
                    "app.open".to_owned(),
                    serde_json::json!({ "app": "browser" })
                ),
                (
                    "app.open_installed".to_owned(),
                    serde_json::json!({ "app": "app_374e367c", "machine": daemon_id }),
                ),
            ]
        );
        // The tab is already gone: the kernel does not try to close it (that would restart a stopped Browser).
        let requests = std::fs::read_to_string(root.join("requests.log")).unwrap();
        assert!(
            !requests.contains(r#""op":"close""#),
            "no close for a tab that is gone"
        );
        responder.abort();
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

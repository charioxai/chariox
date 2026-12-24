//! MP-08 / MP-09 / MP-10 / MP-11: the kernel owns a card's live browser crop.
use super::*;
mod room_browser;
use crate::session::{RuntimeInteractionBrowserRegion, RuntimeInteractionView};
use crate::transport::runtime_tools::RequestPopupBrowserRegionArgs;
pub(in crate::runtime::state) use room_browser::RoomPopupRegionRequest;

#[derive(serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum RegionObservation {
    Present {
        region: Box<RuntimeInteractionBrowserRegion>,
        /// Row 655: the named element itself has no visible area; the region shows its widget's visible part.
        #[serde(default)]
        anchor_hidden: bool,
    },
    ConditionMet {
        reason: String,
    },
    Unavailable {
        reason: String,
    },
}

/// What the watcher does after it tried to bind a card to the page its Tab shows now.
enum PageChangeFlow {
    /// Observe again.
    Continue,
    /// The card is settled: stop watching.
    Done,
}

/// Rows 546 and 548 (Miguel's D3 decision, row 78): a person card survives a navigation of its own Tab and any kernel
/// restart, hot or cold, whenever its Tab is restored. It ends by the person's choice, the agent's cancel, its page-text
/// condition, or its Tab closing; and, with a plain reason, only when its Tab cannot be restored (the page cannot be shown
/// again within the observation budget). A verification's proof belongs to one document: on the new page the card stays
/// pending without it (it re-arms only if the agent raises or updates the card for that page).
fn keeps_card_pending(
    reason: &str,
    previous: &RuntimeInteractionBrowserRegion,
    app_confirmation: bool,
    waiting_for_text: bool,
) -> bool {
    if app_confirmation {
        return false;
    }
    // A card that waits for page text or a proof is observed as unavailable, a plain card as condition met.
    let waiting = previous.done_text.is_some() || previous.verification.is_some();
    match reason {
        // A restart (a hot reload is a planned one) and a navigation keep the card the same way: the person must not notice
        // either. A card waiting for text goes on waiting on the page that came back; a proof is lost with the old document.
        "Browser restarted" | "Browser document changed" => waiting == waiting_for_text,
        // Rows 574 / 655 (D107): a plain card has no condition of its own, so its element going away (a sign-in page
        // replacing its email step with the password step in the same document) is not the person finishing: the card
        // stays and shows the page; it ends by Done, Cancel or the agent. A card waiting for text keeps AU-03's rule.
        "Browser element disappeared" => !waiting && !waiting_for_text,
        _ => false,
    }
}

/// Row 666: the agent a card's live page view belongs to. A hand-off card is the kernel's own question, so its
/// agent is the one that asked for the hand-off.
fn card_agent(card: &crate::session::RuntimeInteraction) -> Option<&str> {
    card.agent_id()
        .or_else(|| card.handoff().map(|handoff| handoff.agent_id.as_str()))
}

fn region_error(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "runtime_tool_request_popup",
        message: message.into(),
    }
}

struct RegionWatch {
    watching: Arc<std::sync::Mutex<BTreeSet<String>>>,
    id: String,
}

#[derive(Default)]
struct ObservationFailures {
    since: Option<tokio::time::Instant>,
}

impl ObservationFailures {
    fn observed(&mut self) {
        self.since = None;
    }

    fn exhausted(&mut self) -> bool {
        let now = tokio::time::Instant::now();
        now.duration_since(*self.since.get_or_insert(now)) >= Duration::from_secs(15)
    }
}

/// What the watcher does after one attempt to start the browser it found unavailable.
#[derive(Debug, PartialEq, Eq)]
enum StartRecovery {
    /// The browser is back: observe again.
    Restarted,
    /// It could not start (or was stopped on request) yet: try again within the budget.
    Retry,
    /// The 15 second budget ran out: settle the card unavailable.
    GiveUp,
}

/// A failed start counts toward the same budget as a failed observation, so a controller that never
/// comes back, or a browser that stays stopped, ends the card instead of keeping it pending.
fn after_start_attempt(
    failures: &mut ObservationFailures,
    started: &Result<(), DaemonError>,
) -> StartRecovery {
    match started {
        Ok(()) => {
            failures.observed();
            StartRecovery::Restarted
        }
        Err(_) if failures.exhausted() => StartRecovery::GiveUp,
        Err(_) => StartRecovery::Retry,
    }
}

impl Drop for RegionWatch {
    fn drop(&mut self) {
        self.watching
            .lock()
            .expect("browser card watches poisoned")
            .remove(&self.id);
    }
}

impl KernelRuntimeState {
    async fn observe_card_region(
        &self,
        session_id: &str,
        agent_id: &str,
        card_id: &str,
        target: &RequestPopupBrowserRegionArgs,
        previous: Option<&RuntimeInteractionBrowserRegion>,
        app_confirmation: bool,
    ) -> Result<RegionObservation, DaemonError> {
        if let Some(authority) = self.room_popup_authority(session_id, card_id) {
            return self
                .observe_bound_room_popup_region(&authority, card_id, target, previous, false)
                .await;
        }
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(region_error(
                "browser region agent does not belong to this room",
            ));
        }
        let user = self.provider_account_authority_owner_user_id(agent.owner_user_id());
        let mut params = serde_json::json!({"op":"popup_region", "card_id":card_id, "tab_id": target.tab_id, "ref":target.reference});
        if let Some(verification) = &target.verification {
            params["verification"] = serde_json::to_value(verification)
                .map_err(|_| region_error("invalid verification condition"))?;
        }
        if let Some(done_text) = &target.done_text {
            params["done_text"] = done_text.clone().into();
        }
        if let Some(previous) = previous {
            params["generation"] = previous.generation.into();
            params["document_id"] = previous.document_id.clone().into();
            params["after"] = serde_json::json!({
                "rect":previous.rect,
                "viewport_width":previous.viewport_width,
                "viewport_height":previous.viewport_height,
            });
        }
        // The kernel shows its own App's preview: it needs no browser grant of the asking agent.
        let admitted = (!app_confirmation).then_some(agent_id);
        let result = self
            .kernel_browser_operation(&user, admitted, "host.browser", params)
            .await?;
        serde_json::from_value(result)
            .map_err(|_| region_error("browser region observation is invalid"))
    }

    /// After a kernel restart the card's Tab is back with a new document: ask the controller to
    /// bind the card to the Tab's whole page.
    async fn rebind_card_region(
        &self,
        session_id: &str,
        agent_id: &str,
        card_id: &str,
        tab_id: &str,
        done_text: Option<&str>,
    ) -> Result<RegionObservation, DaemonError> {
        if let Some(authority) = self.room_popup_authority(session_id, card_id) {
            let target = RequestPopupBrowserRegionArgs {
                tab_id: tab_id.into(),
                reference: String::new(),
                verification: None,
                done_text: done_text.map(str::to_owned),
            };
            return self
                .observe_bound_room_popup_region(&authority, card_id, &target, None, true)
                .await;
        }
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(region_error(
                "browser region agent does not belong to this room",
            ));
        }
        let user = self.provider_account_authority_owner_user_id(agent.owner_user_id());
        let mut params = serde_json::json!({"op":"popup_region", "card_id":card_id, "tab_id":tab_id, "rebind":true});
        if let Some(text) = done_text {
            params["done_text"] = serde_json::json!(text);
        }
        let result = self
            .kernel_browser_operation(&user, Some(agent_id), "host.browser", params)
            .await?;
        serde_json::from_value(result)
            .map_err(|_| region_error("browser region observation is invalid"))
    }

    /// The kernel restarted and ended its browser: the card's page comes back when the browser
    /// starts again, the same way an agent's own read would start it.
    pub(crate) async fn start_card_browser(&self, agent_id: &str) -> Result<(), DaemonError> {
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let user = self.provider_account_authority_owner_user_id(agent.owner_user_id());
        self.kernel_browser_operation(
            &user,
            Some(agent_id),
            "host.browser",
            // `unless_stopped`: the host answers `browser_unavailable` both for a controller a kernel
            // restart ended and for one a `stop` ended. Only the first is the card's to bring back.
            serde_json::json!({"op":"start","unless_stopped":true}),
        )
        .await?;
        Ok(())
    }

    pub(super) async fn resolve_popup_view(
        &self,
        session_id: &str,
        agent_id: &str,
        card_id: &str,
        target: &RequestPopupBrowserRegionArgs,
    ) -> Result<RuntimeInteractionView, DaemonError> {
        Ok(self
            .resolve_popup_view_seen(session_id, agent_id, card_id, target)
            .await?
            .0)
    }

    /// The card's view and whether the named element itself is hidden (row 655: the agent is told so).
    pub(super) async fn resolve_popup_view_seen(
        &self,
        session_id: &str,
        agent_id: &str,
        card_id: &str,
        target: &RequestPopupBrowserRegionArgs,
    ) -> Result<(RuntimeInteractionView, bool), DaemonError> {
        match self
            .observe_card_region(session_id, agent_id, card_id, target, None, false)
            .await?
        {
            RegionObservation::Present {
                region,
                anchor_hidden,
            } => Ok((
                RuntimeInteractionView {
                    room_browser: None,
                    browser_region: *region,
                },
                anchor_hidden,
            )),
            RegionObservation::ConditionMet { .. } => Err(region_error(
                "browser element is no longer current; inspect the page again",
            )),
            RegionObservation::Unavailable { reason } => Err(region_error(&reason)),
        }
    }

    /// Recovery and registration share the same guard, so a recovered card
    /// cannot acquire a second watcher. Each read waits for changed geometry.
    pub(super) fn resume_browser_region_cards(&self) {
        let rooms: BTreeSet<String> = self
            .owned
            .pending_interactions
            .write()
            .values()
            .filter(|p| p.belongs_to(&self.owned.session_store))
            .map(|p| p.session_id.clone())
            .collect();
        for room in rooms {
            let Ok(session) = self.owned.session_store.get_session(&room) else {
                continue;
            };
            for interaction in session
                .active_interactions()
                .iter()
                .filter(|i| i.view().is_some())
            {
                let Some(agent) = card_agent(interaction) else {
                    continue;
                };
                let agent = agent.to_owned();
                let tab = interaction
                    .view()
                    .expect("filtered browser view")
                    .browser_region
                    .tab_id
                    .clone();
                let id = interaction.id().to_owned();
                let app_confirmation = interaction.app_confirmation().is_some();
                let room_browser = interaction
                    .view()
                    .and_then(|view| view.room_browser.clone());
                if !self
                    .owned
                    .browser_region_cards
                    .lock()
                    .expect("browser card watches poisoned")
                    .insert(id.clone())
                {
                    continue;
                }
                let watch = RegionWatch {
                    watching: self.owned.browser_region_cards.clone(),
                    id,
                };
                let state = self.clone();
                let room = room.clone();
                tokio::spawn(async move {
                    state.follow_browser_region_card(&room, &watch.id).await;
                    state
                        .release_browser_region_card(
                            &agent,
                            &watch.id,
                            &tab,
                            app_confirmation,
                            room_browser.as_ref(),
                        )
                        .await;
                    drop(watch);
                });
            }
        }
    }

    /// The Tab shows another page than the card's (a restart brought the browser back, or the page navigated):
    /// the card is bound again to the Tab's whole page and the person carries on there. A card that waits for
    /// page text keeps waiting for it on the new page; if it is already there the card completes.
    async fn rebind_after_page_change(
        &self,
        room: &str,
        agent: &str,
        id: &str,
        previous: &RuntimeInteractionBrowserRegion,
        reason: &str,
        failures: &mut ObservationFailures,
    ) -> PageChangeFlow {
        // The rebind itself is retried: a second navigation during it leaves the old reference stale, so going back
        // to the outer poll would settle the card unavailable while the person is still signing in.
        loop {
            match self
                .rebind_card_region(
                    room,
                    agent,
                    id,
                    &previous.tab_id,
                    previous.done_text.as_deref(),
                )
                .await
            {
                Ok(RegionObservation::Present { region, .. }) => {
                    failures.observed();
                    if let Err(error) = self
                        .owned
                        .rebind_browser_region_card(room, id, previous, *region)
                    {
                        tracing::warn!(interaction_id=%id, error=%crate::secret_redaction::redact_secrets(&error.to_string()), "browser card rebind retained for retry");
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                    return PageChangeFlow::Continue;
                }
                // The text the card waits for is on the page now: the card's condition is met.
                Ok(RegionObservation::ConditionMet { reason }) if previous.done_text.is_some() => {
                    if self.close_browser_region_card(room, id, reason).is_ok() {
                        return PageChangeFlow::Done;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    return PageChangeFlow::Continue;
                }
                // Row 691: a terminal unavailable reason from rebind (such as a cold-restarted
                // sign-in popup that lost window.opener) settles immediately with the controller's
                // plain reason instead of retrying for 15 s and replacing the message.
                Ok(RegionObservation::Unavailable { reason })
                    if !matches!(
                        reason.as_str(),
                        "Browser restarted"
                            | "Browser document changed"
                            | "Browser element disappeared"
                    ) =>
                {
                    if self
                        .close_unavailable_browser_region_card(room, id, reason)
                        .is_ok()
                    {
                        return PageChangeFlow::Done;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    return PageChangeFlow::Continue;
                }
                Ok(_) | Err(_) => {
                    if !failures.exhausted() {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        continue;
                    }
                    // The page change is not the person finishing, and the page was never shown again: the agent
                    // is told the card is unavailable, never that its step is done.
                    let message = if reason == "Browser restarted" {
                        "Browser restarted and the page could not be shown again; take a fresh snapshot and ask again"
                    } else {
                        "The page changed and could not be shown again; take a fresh snapshot and ask again"
                    };
                    if self
                        .close_unavailable_browser_region_card(room, id, message.into())
                        .is_ok()
                    {
                        return PageChangeFlow::Done;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    return PageChangeFlow::Continue;
                }
            }
        }
    }

    async fn follow_browser_region_card(&self, room: &str, id: &str) {
        let mut failures = ObservationFailures::default();
        loop {
            let Ok(session) = self.owned.session_store.get_session(room) else {
                return;
            };
            let Some(card) = session.active_interactions().iter().find(|i| i.id() == id) else {
                return;
            };
            let (Some(agent), Some(view)) = (card_agent(card), card.view()) else {
                return;
            };
            let app_confirmation = card.app_confirmation().is_some();
            let previous = &view.browser_region;
            let target = RequestPopupBrowserRegionArgs {
                tab_id: previous.tab_id.clone(),
                reference: previous.reference.clone(),
                verification: previous.verification.clone(),
                done_text: previous.done_text.clone(),
            };
            let result = self
                .observe_card_region(room, agent, id, &target, Some(previous), app_confirmation)
                .await;
            match result {
                Ok(RegionObservation::Present { region, .. }) => {
                    failures.observed();
                    if let Err(error) = self
                        .owned
                        .update_browser_region_card(room, id, previous, *region)
                    {
                        tracing::warn!(interaction_id=%id, error=%crate::secret_redaction::redact_secrets(&error.to_string()), "browser card projection retained for retry");
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                }
                Ok(RegionObservation::ConditionMet { reason }) => {
                    // A restart or a navigation of the card's own Tab is not the person finishing: the
                    // card keeps its Tab and is bound again to the page the Tab shows now.
                    if keeps_card_pending(&reason, previous, app_confirmation, false) {
                        match Box::pin(self.rebind_after_page_change(
                            room,
                            agent,
                            id,
                            previous,
                            &reason,
                            &mut failures,
                        ))
                        .await
                        {
                            PageChangeFlow::Continue => continue,
                            PageChangeFlow::Done => return,
                        }
                    }
                    if self.close_browser_region_card(room, id, reason).is_ok() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                Ok(RegionObservation::Unavailable { reason }) => {
                    // A card that waits for page text is still waiting after its Tab navigated: the text can
                    // appear on the page the Tab shows now.
                    if keeps_card_pending(&reason, previous, app_confirmation, true) {
                        match Box::pin(self.rebind_after_page_change(
                            room,
                            agent,
                            id,
                            previous,
                            &reason,
                            &mut failures,
                        ))
                        .await
                        {
                            PageChangeFlow::Continue => continue,
                            PageChangeFlow::Done => return,
                        }
                    }
                    if self
                        .close_unavailable_browser_region_card(room, id, reason)
                        .is_ok()
                    {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                Err(DaemonError::UserDomainRefused {
                    reason: crate::error::UserDomainRefusalReason::StaleReference,
                }) => {
                    if self
                        .close_unavailable_browser_region_card(
                            room,
                            id,
                            "Browser element or its document is no longer available".into(),
                        )
                        .is_ok()
                    {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                Err(error) => {
                    tracing::debug!(interaction_id=%id, error=%crate::secret_redaction::redact_secrets(&error.to_string()), "browser card observation will retry");
                    // The controller is stopped after a restart: start it, then observe again.
                    if !app_confirmation && error.to_string().contains("browser_unavailable") {
                        let started = if let Some(authority) = &view.room_browser {
                            self.recover_bound_room_popup_browser(authority).await
                        } else {
                            self.start_card_browser(agent).await
                        };
                        if after_start_attempt(&mut failures, &started) == StartRecovery::GiveUp
                            && self
                                .close_unavailable_browser_region_card(
                                    room,
                                    id,
                                    "Browser is stopped or could not be started for 15 seconds; take a fresh snapshot and ask again".into(),
                                )
                                .is_ok()
                        {
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        continue;
                    }
                    // A different owner is the only refusal: the agent's own access needs no grant,
                    // so a restart or a reload never closes a card that shows a live page.
                    let foreign = matches!(
                        error,
                        DaemonError::UserDomainRefused {
                            reason: crate::error::UserDomainRefusalReason::ForeignOwner
                        }
                    );
                    if (foreign || failures.exhausted()) && self.close_unavailable_browser_region_card(room, id, if foreign { "Browser is no longer available to this agent" } else { "Browser region observation remained unavailable for 15 seconds; take a fresh snapshot and ask again" }.into()).is_ok() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    }

    /// Row 666: a hand-off card shows the live page, but only the hand-off decides how it ends (the person's Done in
    /// browser or Cancel, its expiry, or the agent): what the page does never settles it. The watcher stops here.
    fn leaves_handoff_open(
        &self,
        session: &crate::session::RuntimeSession,
        id: &str,
        reason: &str,
    ) -> bool {
        let handoff = session
            .active_interactions()
            .iter()
            .any(|card| card.id() == id && card.handoff().is_some());
        if handoff {
            tracing::debug!(interaction_id=%id, reason=%crate::secret_redaction::redact_secrets(reason), "hand-off card keeps its own outcome; its page view stops following");
        }
        handoff
    }

    pub(super) fn close_browser_region_card(
        &self,
        room: &str,
        id: &str,
        reason: String,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(room)?;
        if self.leaves_handoff_open(&session, id, &reason) {
            return Ok(());
        }
        if let Some(region) = session
            .active_interactions()
            .iter()
            .find(|card| card.id() == id)
            .and_then(|card| card.view())
            .map(|view| &view.browser_region)
        {
            if let Some(condition) = &region.verification {
                let proof: serde_json::Value = serde_json::from_str(&reason)
                    .map_err(|_| region_error("Verification has no positive response"))?;
                let receipt: crate::session::RuntimeInteractionBrowserVerificationResult =
                    serde_json::from_value(proof["verification_result"].clone())
                        .map_err(|_| region_error("Verification response is invalid"))?;
                if proof["card_id"] != id
                    || proof["tab_id"] != region.tab_id
                    || proof["document_id"] != region.document_id
                    || proof["generation"] != region.generation
                    || receipt.challenge_id != condition.challenge_id
                    || receipt.request_id.is_empty()
                    || !receipt.input_delivered
                    || !receipt
                        .http_status
                        .is_some_and(|status| (200..300).contains(&status))
                    || receipt.result
                        != crate::session::RuntimeInteractionBrowserVerificationOutcome::Accepted
                {
                    return Err(region_error(
                        "Verification has not positively completed for this card",
                    ));
                }
            }
        }
        self.owned.settle_card_condition_met(room, id, reason)?;
        self.schedule_question_answer_delivery(id)
    }

    async fn release_browser_region_card(
        &self,
        agent: &str,
        card: &str,
        tab: &str,
        app_confirmation: bool,
        room_browser: Option<&crate::session::RuntimeInteractionRoomBrowser>,
    ) {
        if let Some(authority) = room_browser {
            let _ = self
                .release_bound_room_popup_region(authority, card, tab)
                .await;
            return;
        }
        let Ok(agent_record) = self.owned.agent_store.get_agent(agent) else {
            return;
        };
        let user = self.provider_account_authority_owner_user_id(agent_record.owner_user_id());
        // A failed cleanup is not retried: the bounded controller lease then
        // expires without another watcher renewal.
        let admitted = (!app_confirmation).then_some(agent);
        let _ = self.kernel_browser_operation(&user, admitted, "host.browser", serde_json::json!({"op":"popup_region", "card_id":card, "tab_id":tab, "release":true})).await;
    }

    pub(super) fn close_unavailable_browser_region_card(
        &self,
        room: &str,
        id: &str,
        reason: String,
    ) -> Result<(), DaemonError> {
        if self.leaves_handoff_open(&self.owned.session_store.get_session(room)?, id, &reason) {
            return Ok(());
        }
        self.owned.settle_card_unavailable(room, id, reason)?;
        self.schedule_question_answer_delivery(id)
    }
}

impl KernelRuntimeOwnedState {
    /// The card's Tab came back with a new document after a restart: bind the card to it. The
    /// card keeps its identity and its Tab; only a plain card (no proof, no awaited text) rebinds.
    pub(super) fn rebind_browser_region_card(
        &self,
        room: &str,
        id: &str,
        expected: &RuntimeInteractionBrowserRegion,
        region: RuntimeInteractionBrowserRegion,
    ) -> Result<(), DaemonError> {
        self.replace_browser_region_card_view(room, id, expected, |_| {
            // A rebind never creates or keeps a proof: the proof belonged to the old document, the card goes on without it.
            if region.tab_id != expected.tab_id
                || region.verification.is_some()
                || region.done_text != expected.done_text
            {
                return Err(region_error(
                    "browser card rebind changed its Tab or its proof",
                ));
            }
            Ok(Some(region))
        })
    }

    pub(super) fn update_browser_region_card(
        &self,
        room: &str,
        id: &str,
        expected: &RuntimeInteractionBrowserRegion,
        region: RuntimeInteractionBrowserRegion,
    ) -> Result<(), DaemonError> {
        self.replace_browser_region_card_view(room, id, expected, |_| {
            if expected == &region {
                return Ok(None);
            }
            if region.tab_id != expected.tab_id
                || region.reference != expected.reference
                || region.generation != expected.generation
                || region.document_id != expected.document_id
                || region.verification != expected.verification
            {
                return Err(region_error(
                    "browser card observation changed its document binding",
                ));
            }
            Ok(Some(region))
        })
    }

    /// Replaces the browser region of a pending card that still shows `expected`. A Room card
    /// lives in its session; an unattached card (empty `room`, the kernel Notification Center)
    /// lives in the pending decision itself and reaches the owner's clients through user views.
    fn replace_browser_region_card_view(
        &self,
        room: &str,
        id: &str,
        expected: &RuntimeInteractionBrowserRegion,
        next: impl FnOnce(
            &RuntimeInteractionView,
        ) -> Result<Option<RuntimeInteractionBrowserRegion>, DaemonError>,
    ) -> Result<(), DaemonError> {
        let _mutation = self
            .pending_interactions
            .mutation
            .lock()
            .map_err(|_| region_error("interaction store unavailable"))?;
        if room.is_empty() {
            let mut pending = self.pending_interactions.write();
            let Some(entry) = pending
                .get_mut(id)
                .filter(|p| p.belongs_to(&self.session_store))
            else {
                return Ok(());
            };
            let Some(card) = entry.user_domain_interaction.as_mut() else {
                return Ok(());
            };
            let Some(view) = card.view().filter(|v| v.browser_region == *expected) else {
                return Ok(());
            };
            let Some(region) = next(view)? else {
                return Ok(());
            };
            let room_browser = view.room_browser.clone();
            *card = card.clone().with_view(RuntimeInteractionView {
                room_browser,
                browser_region: region,
            });
            let owner = entry.kernel_operation_owner.clone();
            drop(pending);
            if let Some(owner) = owner {
                self.app_control.user_views().record_change(&owner);
                self.person_inbox_changes.record_change();
            }
            return Ok(());
        }
        let activity = self.begin_managed_activity_mutation();
        let mut sessions = self.session_store.write();
        let mut session = sessions.get_session(room)?;
        let Some(card) = session.active_interactions().iter().find(|i| i.id() == id) else {
            return Ok(());
        };
        let Some(view) = card.view().filter(|v| v.browser_region == *expected) else {
            return Ok(());
        };
        let Some(region) = next(view)? else {
            return Ok(());
        };
        let room_browser = view.room_browser.clone();
        session.update_active_interaction_view(
            id,
            RuntimeInteractionView {
                room_browser,
                browser_region: region,
            },
        );
        sessions.restore_session(session);
        drop(sessions);
        activity.record();
        self.session_snapshot(room)?;
        self.terminal_stream.notify_terminal_projection_change(room);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(done_text: Option<&str>, verification: bool) -> RuntimeInteractionBrowserRegion {
        RuntimeInteractionBrowserRegion {
            tab_id: "tab-one".into(),
            reference: "backend:42".into(),
            generation: 1,
            document_id: "doc-one".into(),
            origin: "https://claude.ai".into(),
            rect: crate::session::RuntimeInteractionBrowserRect {
                x: 0,
                y: 0,
                width: 100,
                height: 40,
            },
            viewport_width: 1280,
            viewport_height: 800,
            verification: verification.then(|| {
                serde_json::from_value(serde_json::json!({
                    "challenge_id": "c",
                    "url": "https://example.com/verify",
                    "accepted_json_pointer": "/accepted"
                }))
                .expect("verification config")
            }),
            verification_result: None,
            done_text: done_text.map(str::to_owned),
        }
    }

    /// Row 951: a sign-in card in the kernel Notification Center (no Room) follows its page like a
    /// Room card does: its region moves with the page and rebinds after a navigation.
    #[tokio::test]
    async fn an_unattached_browser_card_follows_its_page_and_rebinds_after_navigation() {
        let app =
            crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            1,
        )
        .runtime_state();
        let first = region(None, false);
        let _answer = state
            .create_kernel_operation_interaction(
                crate::runtime::state::InteractionSurface::named("popup_browser_region"),
                "",
                "alice",
                crate::session::RuntimeInteraction::for_kernel_operation(
                    "oauth-card",
                    "app_oauth:flow-1",
                    "Sign in with Google",
                    "Finish Google sign-in in the browser view below.",
                    vec![crate::session::RuntimeInteractionChoice::new(
                        "cancel", "Cancel", "cancel", None,
                    )],
                )
                .with_card_type("popup_browser_region")
                .with_view(RuntimeInteractionView {
                    room_browser: None,
                    browser_region: first.clone(),
                }),
            )
            .await
            .unwrap();
        let shown = |state: &KernelRuntimeState| {
            state.owned.user_domain_interactions("alice")[0]
                .view()
                .expect("card keeps its view")
                .browser_region
                .clone()
        };
        let changes = state.app_control().user_views().cursor("alice");

        let mut moved = first.clone();
        moved.rect.y = 120;
        state
            .owned
            .update_browser_region_card("", "oauth-card", &first, moved.clone())
            .unwrap();
        assert_eq!(shown(&state), moved, "the card follows its element");
        assert!(state.app_control().user_views().cursor("alice") > changes);

        let mut next_page = moved.clone();
        next_page.document_id = "doc-two".into();
        next_page.generation = 2;
        next_page.reference = "backend:7".into();
        state
            .owned
            .rebind_browser_region_card("", "oauth-card", &moved, next_page.clone())
            .unwrap();
        assert_eq!(
            shown(&state),
            next_page,
            "the card rebinds to the next page"
        );

        // A stale observation changes nothing.
        state
            .owned
            .update_browser_region_card("", "oauth-card", &first, moved)
            .unwrap();
        assert_eq!(shown(&state), next_page);
    }

    /// Rows 546 and 548: a navigation of the card's own Tab or a kernel restart is not the person's step ending: every person
    /// card is kept, whatever it waits for.
    #[test]
    fn a_navigation_or_a_restart_keeps_every_person_card_pending_until_its_tab_cannot_be_restored()
    {
        let plain = region(None, false);
        let waiting = region(Some("Welcome home"), false);
        let proof = region(None, true);
        // A plain card is observed as condition met, a card waiting for text as unavailable.
        assert!(keeps_card_pending(
            "Browser document changed",
            &plain,
            false,
            false
        ));
        assert!(keeps_card_pending(
            "Browser document changed",
            &waiting,
            false,
            true
        ));
        // Row 548 (D3-7): a hot reload or restart is a planned upgrade the person must not notice, so it keeps every person
        // card pending: a card waiting for text goes on waiting on the page that came back.
        assert!(keeps_card_pending(
            "Browser restarted",
            &plain,
            false,
            false
        ));
        assert!(keeps_card_pending(
            "Browser restarted",
            &waiting,
            false,
            true
        ));
        // A verification belongs to one document, an App confirmation is not a person step on a page.
        // A verification card survives the navigation as pending; its proof lapses with the old document.
        assert!(keeps_card_pending(
            "Browser document changed",
            &proof,
            false,
            true
        ));
        // Its proof is lost with the old document across a restart too; the card stays pending without it.
        assert!(keeps_card_pending("Browser restarted", &proof, false, true));
        assert!(!keeps_card_pending(
            "Browser restarted",
            &plain,
            true,
            false
        ));
        assert!(!keeps_card_pending(
            "Browser document changed",
            &plain,
            true,
            false
        ));
        // Rows 574 / 655: a plain card outlives its element (it ends by Done/Cancel/the agent); a card waiting for text
        // still reports the loss as unavailable, and an App confirmation keeps its own rules.
        assert!(keeps_card_pending(
            "Browser element disappeared",
            &plain,
            false,
            false
        ));
        assert!(!keeps_card_pending(
            "Browser element disappeared",
            &plain,
            true,
            false
        ));
        assert!(!keeps_card_pending(
            "Browser element disappeared",
            &waiting,
            false,
            true
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn browser_region_card_source_failure_budget_resets_only_on_observation() {
        let mut failures = ObservationFailures::default();
        assert!(!failures.exhausted());
        tokio::time::advance(Duration::from_secs(14)).await;
        assert!(!failures.exhausted());
        failures.observed();
        assert!(!failures.exhausted());
        tokio::time::advance(Duration::from_secs(14)).await;
        assert!(!failures.exhausted());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(failures.exhausted());
    }

    #[tokio::test(start_paused = true)]
    async fn failed_browser_starts_count_toward_the_card_failure_budget() {
        let refused: Result<(), DaemonError> = Err(region_error("browser_unavailable: stopped"));
        let mut failures = ObservationFailures::default();
        assert_eq!(
            after_start_attempt(&mut failures, &refused),
            StartRecovery::Retry
        );
        tokio::time::advance(Duration::from_secs(14)).await;
        assert_eq!(
            after_start_attempt(&mut failures, &refused),
            StartRecovery::Retry
        );
        // A start that works resets the budget.
        assert_eq!(
            after_start_attempt(&mut failures, &Ok(())),
            StartRecovery::Restarted
        );
        tokio::time::advance(Duration::from_secs(14)).await;
        assert_eq!(
            after_start_attempt(&mut failures, &refused),
            StartRecovery::Retry
        );
        // Persistent failure ends the card with the unavailable settlement.
        tokio::time::advance(Duration::from_secs(15)).await;
        assert_eq!(
            after_start_attempt(&mut failures, &refused),
            StartRecovery::GiveUp
        );
    }
}

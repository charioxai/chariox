//! Row 1223: the person's cards as a notification source, `person_cards`. A card that needs the
//! person (the needs-you cards their Inbox lists) fires once when it opens and once when it ends
//! (answered, withdrawn or expired), so the person's outside agents, and the owner's agents and
//! workflows on any of the owner's machines, wait on "a new card for me" instead of polling. The
//! source is told at the one point every card's opening and end already pass
//! (`publish_outside_interaction`). That point may run under the Room lock, so a change is only
//! queued there, in order; the source is told off the lock, by the kernel's card task and at
//! every notification pass. The occurrence id is the card and its state, so a change seen twice
//! (a restart, a second path) is delivered once. The event names the card, never its text, its
//! input or a Vault value: the follower reads the card itself where it may.
use super::outside_events::InteractionPhase;
use super::*;
use crate::durable_state::workflow_notifications::{
    error, NotificationOperation, NotificationOutcome, SourceAdmission,
};
use crate::local::{
    EventResolutionVia, NotificationSourceKind, NotificationSourceOption,
    WorkflowNotificationSource,
};
use crate::session::{unix_epoch_ms, RuntimeInteraction, WorkflowOutputPayload};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// The source's one option: a follower picks the states it wants, `opened` for new cards only.
const STATE_OPTION: &str = "state";

/// The person's cards on kernel `kernel_id`, for `owner`. Its id is the same at every start, so
/// a follow outlives the kernel process.
pub(super) fn person_cards_source(kernel_id: &str, owner: &str) -> WorkflowNotificationSource {
    WorkflowNotificationSource {
        kind: NotificationSourceKind::PersonCards,
        source_id: format!(
            "person_cards_{:x}",
            Sha256::digest(serde_json::to_vec(&(kernel_id, owner)).expect("identities serialize"))
        ),
        owner_user_id: owner.into(),
        kernel_id: kernel_id.into(),
        // The cards of every Room of the person on this machine: the machine is the scope.
        session_id: kernel_id.into(),
        workflow_id: "person_cards".into(),
        exit_node_id: "event".into(),
        enabled: true,
        available: true,
        name: "person_cards".into(),
        display_name: "Cards that need you".into(),
        exit_ordinal: 0,
        options: vec![NotificationSourceOption {
            name: STATE_OPTION.into(),
            label: "State".into(),
            kind: chariox_app_package::EventOptionType::Text,
            field: STATE_OPTION.into(),
        }],
    }
}

/// Where a card is: open, or how it ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CardState {
    Opened,
    Answered,
    Withdrawn,
    Expired,
}

impl CardState {
    fn of(phase: &InteractionPhase<'_>) -> Self {
        match phase {
            InteractionPhase::Pending(_) => Self::Opened,
            InteractionPhase::Resolved(resolution) => match resolution.via {
                EventResolutionVia::Timeout => Self::Expired,
                EventResolutionVia::Cancelled => Self::Withdrawn,
                EventResolutionVia::Terminal
                | EventResolutionVia::ExternalAgent
                | EventResolutionVia::ParentAgent => Self::Answered,
            },
            // Closed by the kernel, not by an answer: its condition was met or it can no
            // longer be answered.
            InteractionPhase::Recovered(_, _) => Self::Withdrawn,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Opened => "opened",
            Self::Answered => "answered",
            Self::Withdrawn => "withdrawn",
            Self::Expired => "expired",
        }
    }

    fn sentence(self, title: &str) -> String {
        match self {
            Self::Opened => format!("{title} needs you"),
            Self::Answered => format!("{title} was answered"),
            Self::Withdrawn => format!("{title} was withdrawn"),
            Self::Expired => format!("{title} expired unanswered"),
        }
    }
}

/// The occurrence of a card in `state`: one per card and state.
fn occurrence_id(card_id: &str, state: CardState) -> String {
    format!("card:{card_id}:{}", state.name())
}

/// One card that opened or ended, as its source tells it.
struct PersonCardChange {
    session_id: String,
    card_id: String,
    agent_id: Option<String>,
    card_type: String,
    title: String,
    state: CardState,
    deadline_ms: Option<u64>,
    choice_id: Option<String>,
    at: u64,
}

/// The changes not yet told, in the order they happened, and the wake of the task that tells
/// them. One teller at a time, so a card's end is never told before its opening.
#[derive(Clone, Default)]
pub(super) struct PersonCardChanges {
    queued: Arc<Mutex<VecDeque<PersonCardChange>>>,
    telling: Arc<Mutex<()>>,
    wake: Arc<tokio::sync::Notify>,
}

impl KernelRuntimeOwnedState {
    /// Registers the person's cards source of `owner` unless `stored` holds it, so it can be
    /// followed before the first card. Anyone but this kernel's owner gets none.
    pub(super) fn ensure_person_cards_notification_source(
        &self,
        owner: &str,
        stored: &[WorkflowNotificationSource],
    ) -> Result<(), DaemonError> {
        let home = self.config_projection.snapshot().daemon_id;
        if !self.config_projection.is_kernel_owner(&home, owner) {
            return Ok(());
        }
        self.register_notification_source_if_changed(stored, person_cards_source(&home, owner))
    }

    /// Queues that `interaction`, a card the person holds in `session_id`, opened or ended. Takes
    /// no lock but the queue's: the caller may hold the Room's.
    pub(super) fn queue_person_card(
        &self,
        session_id: &str,
        interaction: &RuntimeInteraction,
        phase: &InteractionPhase<'_>,
    ) {
        match phase {
            InteractionPhase::Pending(_) => self.queue_person_card_opened(session_id, interaction),
            InteractionPhase::Resolved(resolution) | InteractionPhase::Recovered(resolution, _) => {
                self.queue_card_change(
                    session_id,
                    interaction,
                    CardState::of(phase),
                    None,
                    resolution.choice_id.clone(),
                )
            }
        }
    }

    /// Queues that `interaction` opened for the person: a Room's card, or a kernel-wide one (the
    /// Vault, a call, access), which no Room event carries.
    pub(super) fn queue_person_card_opened(
        &self,
        session_id: &str,
        interaction: &RuntimeInteraction,
    ) {
        // Only the card's own timeout ends it.
        let deadline_ms = interaction.timeout_sec().map(|timeout| {
            interaction
                .requested_at_ms()
                .saturating_add(timeout.saturating_mul(1000))
        });
        self.queue_card_change(
            session_id,
            interaction,
            CardState::Opened,
            deadline_ms,
            None,
        )
    }

    fn queue_card_change(
        &self,
        session_id: &str,
        interaction: &RuntimeInteraction,
        state: CardState,
        deadline_ms: Option<u64>,
        choice_id: Option<String>,
    ) {
        if !crate::runtime::person_inbox::needs_you_card(interaction) {
            return;
        }
        let change = PersonCardChange {
            session_id: session_id.into(),
            card_id: interaction.id().into(),
            agent_id: interaction
                .shown_in_agent_id()
                .or_else(|| interaction.agent_id())
                .map(str::to_owned),
            card_type: interaction.card_type().into(),
            title: interaction.title().unwrap_or("A card").into(),
            state,
            deadline_ms,
            choice_id,
            at: unix_epoch_ms(),
        };
        self.person_card_changes
            .queued
            .lock()
            .expect("person card queue poisoned")
            .push_back(change);
        self.person_card_changes.wake.notify_one();
    }

    /// Tells the person's cards source every queued change, in order. A change that cannot be
    /// told stays first in the queue for the next pass.
    pub(super) fn tell_person_cards(&self) -> Result<(), DaemonError> {
        let _telling = self
            .person_card_changes
            .telling
            .lock()
            .expect("person card teller poisoned");
        loop {
            let Some(change) = self
                .person_card_changes
                .queued
                .lock()
                .expect("person card queue poisoned")
                .pop_front()
            else {
                return Ok(());
            };
            if let Err(error) = self.tell_person_card(&change) {
                self.person_card_changes
                    .queued
                    .lock()
                    .expect("person card queue poisoned")
                    .push_front(change);
                return Err(error);
            }
        }
    }

    /// The card's change on the source of its Room's owner. A card of a Room that is gone, or
    /// of someone other than this kernel's owner, is told to nobody.
    fn tell_person_card(&self, change: &PersonCardChange) -> Result<(), DaemonError> {
        let home = self.config_projection.snapshot().daemon_id;
        let owner = if change.session_id == crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE
        {
            Some(self.config_projection.local_owner_user_id())
        } else {
            self.session_store.session_owner_user_id(&change.session_id)
        };
        let Some(owner) =
            owner.filter(|owner| self.config_projection.is_kernel_owner(&home, owner))
        else {
            return Ok(());
        };
        let source = match self
            .durable_state_store
            .notify(NotificationOperation::Register(SourceAdmission {
                source: person_cards_source(&home, &owner),
                workflow_json: String::new(),
            }))? {
            NotificationOutcome::Source(source) => source,
            _ => return Err(error("unexpected notification registration result")),
        };
        let mut data = serde_json::Map::new();
        data.insert(STATE_OPTION.into(), change.state.name().into());
        data.insert("card_id".into(), change.card_id.clone().into());
        data.insert("kernel_id".into(), home.into());
        data.insert("session_id".into(), change.session_id.clone().into());
        if let Some(agent) = &change.agent_id {
            data.insert("agent_id".into(), agent.clone().into());
        }
        data.insert("card_type".into(), change.card_type.clone().into());
        data.insert("title".into(), change.title.clone().into());
        if let Some(deadline) = change.deadline_ms {
            data.insert("deadline_ms".into(), deadline.into());
        }
        if let Some(choice) = &change.choice_id {
            data.insert("choice_id".into(), choice.clone().into());
        }
        self.durable_state_store
            .notify(NotificationOperation::EmitKernelEvent {
                source_id: source.source_id,
                occurrence_id: occurrence_id(&change.card_id, change.state),
                after: (change.state != CardState::Opened)
                    .then(|| occurrence_id(&change.card_id, CardState::Opened)),
                output: WorkflowOutputPayload::new(
                    change.state.sentence(&change.title),
                    Vec::new(),
                )
                .with_data(data),
                at: change.at,
            })
            .map(drop)
    }
}

impl KernelRuntimeState {
    /// Tells each card change as it is queued, for as long as the kernel runs; a pass that fails
    /// is tried again at the next change or notification pass.
    pub(crate) async fn run_person_cards(&self) {
        let wake = self.owned.person_card_changes.wake.clone();
        loop {
            wake.notified().await;
            let owned = self.owned.clone();
            let told = tokio::task::spawn_blocking(move || owned.tell_person_cards()).await;
            if let Ok(Err(error)) = told {
                crate::logging::warn_with_fields(
                    "daemon.person_cards",
                    "a card change did not reach the person's cards source; it is tried again",
                    serde_json::json!({
                        "error": crate::transport::kernel_protocol::map_kernel_error(&error).code,
                    }),
                );
            }
            self.owned.app_control.event_pump().wake();
        }
    }
}

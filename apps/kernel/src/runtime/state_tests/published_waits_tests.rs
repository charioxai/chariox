// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 2993: what an agent waits on stays in the published Room, whoever publishes it. The Room
//! list and every client read that copy, so a publish made for another agent of the Room must not
//! show a waiting agent as idle or done.
use super::*;
use crate::durable_state::agent_lifecycle::{AgentWake, InboxEvent, Operation, Outcome};
use crate::runtime::room_list_activity::room_list_agent_activity_summary;
use crate::session::{
    RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionKind, RuntimeInteractionLevel,
    RuntimeSession,
};

/// A Room with two agents: `first` waits, `other` runs a turn.
struct Waiting {
    _worktree: crate::test_support::TestWorktree,
    app: Arc<tokio::sync::Mutex<DaemonApp>>,
    runtime: KernelRuntimeState,
    attachment: String,
    room: String,
    owner: String,
    first: crate::agent::AgentInstance,
    other: crate::agent::AgentInstance,
}

/// What a row of the Room list says of an agent: working, waiting, done and unread.
type Row = (bool, bool, bool);

const WAITING: Row = (false, true, false);

impl Waiting {
    fn new() -> Self {
        let worktree = crate::test_support::TestWorktree::new("published-waits");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (room, first) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let other = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(crate::agent::CreateAgentRequest::new(room.id(), "codex"))
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::for_user(
                room.id(),
                "client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
                room.owner_user_id(),
            ))
            .unwrap();
        let app = Arc::new(tokio::sync::Mutex::new(app));
        let runtime =
            crate::runtime::router::CommandRouter::with_interactive_capacity(app.clone(), 1)
                .runtime_state();
        let waiting = Self {
            _worktree: worktree,
            app,
            runtime,
            attachment: attachment.id().into(),
            room: room.id().into(),
            owner: room.owner_user_id().into(),
            first,
            other,
        };
        waiting.start_turn(waiting.other.id(), "other-turn");
        waiting
    }

    fn start_turn(&self, agent: &str, prompt: &str) {
        self.app
            .blocking_lock()
            .prompt_owner_submit_prepared_prompt(
                &self.room,
                crate::session::PromptQueueItem::new(
                    prompt,
                    &self.attachment,
                    agent,
                    "work",
                    crate::session::PromptStatus::Queued,
                ),
                false,
            )
            .unwrap();
    }

    /// `first` armed a timer, yielded on it and ended its turn.
    fn yield_on_a_timer(&self) {
        let store = &self.runtime.owned.durable_state_store;
        let agent = self.first.id();
        let now = crate::session::unix_epoch_ms();
        store
            .agent_lifecycle(Operation::Begin {
                owner: self.owner.clone(),
                room: self.room.clone(),
                agent: agent.into(),
                prompt: "waiting-turn".into(),
                run: None,
                now,
            })
            .unwrap();
        let task = store
            .agent_turn_task(&self.room, agent, "waiting-turn")
            .unwrap()
            .expect("the turn's task is recorded");
        let wake: AgentWake = serde_json::from_value(serde_json::json!({
            "id": "wake-published", "task_id": task.task_id, "room_id": self.room,
            "agent_id": agent, "registration_id": "completion-wake-published",
            "kind": "timer", "label": "wait", "state": "scheduled",
            "created_at_ms": now, "verified_at_ms": null, "next_due_ms": now + 3_600_000,
            "interval_ms": null, "command": [], "match_text": null, "matched_at_ms": null,
            "pid": null, "exit_code": null, "fire_count": 0, "missed_fires": 0,
            "last_fired_at_ms": null, "last_sequence": null, "last_delivery": null,
            "last_delivered_at_ms": null, "last_acknowledged_at_ms": null, "alerted_sequence": null
        }))
        .unwrap();
        store
            .agent_lifecycle(Operation::ArmWake {
                task: task.task_id.clone(),
                prompt: "waiting-turn".into(),
                wake: Box::new(wake),
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Yield {
                task: task.task_id,
                prompt: "waiting-turn".into(),
                registrations: vec!["completion-wake-published".into()],
                cursor: 0,
                deadline: Some(now + 3_600_000),
                reason: "Wait for the timer".into(),
                now,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Settle {
                room: self.room.clone(),
                agent: agent.into(),
                prompt: "waiting-turn".into(),
                run: "run-1".into(),
                has_answer: true,
                cancelled: false,
                now,
            })
            .unwrap();
    }

    /// `first` asked a card that waits for its answer.
    fn ask_a_card(&self) {
        let card = RuntimeInteraction::new(
            "card-published",
            self.first.id(),
            RuntimeInteractionKind::Permission,
            RuntimeInteractionLevel::Warning,
            None,
            "Allow?",
            vec![RuntimeInteractionChoice::new(
                "allow", "Allow", "allow", None,
            )],
            None,
            None,
            None,
        );
        let mut sessions = self.runtime.owned.session_store.write();
        let mut session = sessions.get_session(&self.room).unwrap();
        session.add_interaction_fixture(card);
        sessions.restore_session(session);
    }

    fn stored(&self) -> RuntimeSession {
        self.runtime
            .owned
            .session_store
            .get_session(&self.room)
            .unwrap()
    }

    fn row(&self, agent: &crate::agent::AgentInstance) -> Row {
        let published = self
            .runtime
            .owned
            .session_projection
            .get(&self.room)
            .expect("the Room is published");
        let activity = room_list_agent_activity_summary(&published, agent, &self.owner);
        (
            activity.working,
            activity.waiting,
            activity.unread_idle_output,
        )
    }

    /// Every way the Room is published from its stored copy, each after a full snapshot: what the
    /// Room list says of `first` after each.
    fn rows_after_each_publisher(&self) -> Vec<(&'static str, Row)> {
        let owned = &self.runtime.owned;
        let publishers: [(&'static str, &dyn Fn()); 4] = [
            ("the projection update", &|| {
                owned.update_session_projection(self.stored());
            }),
            ("a publish after a durable change", &|| {
                owned.publish_session_after_durable_mutation(self.stored());
            }),
            ("an actor's publish", &|| {
                crate::runtime::projection::publish_session_runtime_projection(
                    &owned.session_projection,
                    &owned.agent_runtime_projection,
                    &self.stored(),
                );
            }),
            ("a list refresh", &|| {
                owned.session_projection.update_list(vec![self.stored()]);
            }),
        ];
        publishers
            .into_iter()
            .map(|(name, publish)| {
                owned.session_snapshot(&self.room).unwrap();
                assert_eq!(
                    self.row(&self.first),
                    WAITING,
                    "full snapshot before {name}"
                );
                publish();
                (name, self.row(&self.first))
            })
            .collect()
    }
}

fn all_waiting() -> Vec<(&'static str, Row)> {
    [
        "the projection update",
        "a publish after a durable change",
        "an actor's publish",
        "a list refresh",
    ]
    .into_iter()
    .map(|name| (name, WAITING))
    .collect()
}

#[test]
fn a_timer_wait_stays_in_a_room_published_for_another_agent() {
    let f = Waiting::new();
    f.yield_on_a_timer();
    assert_eq!(f.rows_after_each_publisher(), all_waiting());
    f.runtime.owned.update_session_projection(f.stored());
    assert!(f.row(&f.other).0, "the other agent's turn was published");
}

#[test]
fn an_unread_answer_does_not_turn_a_waiting_agent_done_on_publish() {
    let f = Waiting::new();
    f.yield_on_a_timer();
    f.runtime
        .owned
        .session_store
        .note_agent_output_sequence(&f.room, f.first.id(), 1)
        .unwrap();
    assert_eq!(f.rows_after_each_publisher(), all_waiting());
}

/// A card is stored with the Room, so it was never dropped: this holds the other kind of wait.
#[test]
fn a_card_wait_stays_in_a_published_room() {
    let f = Waiting::new();
    f.ask_a_card();
    assert_eq!(f.rows_after_each_publisher(), all_waiting());
}

/// The other side: a publish must not bring back a wait the last full snapshot no longer had.
#[test]
fn a_wait_that_ended_leaves_at_the_next_full_snapshot_and_stays_gone() {
    let f = Waiting::new();
    f.yield_on_a_timer();
    f.runtime.owned.session_snapshot(&f.room).unwrap();
    f.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::CancelOwnerWake {
            id: "wake-published".into(),
            room: f.room.clone(),
            owner: f.owner.clone(),
        })
        .unwrap();
    let full = f.runtime.owned.session_snapshot(&f.room).unwrap();
    assert!(
        full.agent_wakes()
            .iter()
            .all(|wake| wake.state == "cancelled"),
        "the timer ended"
    );
    let row = f.row(&f.first);
    f.runtime.owned.update_session_projection(f.stored());
    assert_eq!(f.row(&f.first), row);
    let published = f.runtime.owned.session_projection.get(&f.room).unwrap();
    assert_eq!(published.agent_wakes(), full.agent_wakes());
    assert_eq!(published.agent_tasks(), full.agent_tasks());
}

/// Read and found empty is not the same as not read: only the latter keeps what was published.
#[test]
fn a_copy_that_read_the_waits_and_found_none_clears_them() {
    let f = Waiting::new();
    f.yield_on_a_timer();
    let mut read = f.runtime.owned.session_snapshot(&f.room).unwrap();
    assert_eq!(f.row(&f.first), WAITING);
    read.set_agent_tasks(Vec::new());
    read.set_agent_wakes(Vec::new());
    f.runtime.owned.session_projection.update(read);
    assert_eq!(f.row(&f.first), (false, false, false));
}

#[test]
fn a_waiting_agent_that_works_again_shows_working() {
    let f = Waiting::new();
    f.yield_on_a_timer();
    f.runtime.owned.session_snapshot(&f.room).unwrap();
    f.start_turn(f.first.id(), "wake-turn");
    f.runtime.owned.update_session_projection(f.stored());
    assert_eq!(f.row(&f.first), (true, false, false));
}

/// A wait ended by removing or archiving the agent, or by its deadline, is retired here. The list
/// must hear of it without another reader asking for a snapshot.
#[test]
fn a_retired_wait_leaves_the_published_room_at_once() {
    let f = Waiting::new();
    f.yield_on_a_timer();
    f.runtime.owned.session_snapshot(&f.room).unwrap();
    assert_eq!(f.row(&f.first), WAITING);
    f.runtime
        .owned
        .cancel_owned_agent_wakes(&f.room, Some(f.first.id()));
    assert!(!f.row(&f.first).1, "the retired wait left the list");
}

#[test]
fn queued_agent_messages_stay_in_a_published_room() {
    let f = Waiting::new();
    let mut read = f.runtime.owned.session_snapshot(&f.room).unwrap();
    let message: crate::session::QueuedAgentMessage = serde_json::from_value(serde_json::json!({
        "id": "queued-1", "agent_id": f.first.id(), "sender": "other"
    }))
    .unwrap();
    read.set_queued_agent_messages(vec![message.clone()]);
    f.runtime.owned.session_projection.update(read);
    f.runtime.owned.update_session_projection(f.stored());
    let published = f.runtime.owned.session_projection.get(&f.room).unwrap();
    assert_eq!(published.queued_agent_messages(), [message]);
}

impl Waiting {
    /// `other` sent `first` a message that waits for its next turn. The message's sequence.
    fn queue_a_message(&self) -> u64 {
        self.queue(serde_json::json!({"message": "for later"}))
    }

    fn queue(&self, payload: serde_json::Value) -> u64 {
        let store = &self.runtime.owned.durable_state_store;
        let sender = self.other.id();
        store
            .agent_lifecycle(Operation::Begin {
                owner: self.owner.clone(),
                room: self.room.clone(),
                agent: sender.into(),
                prompt: "other-turn".into(),
                run: None,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
        let task = store
            .agent_turn_task(&self.room, sender, "other-turn")
            .unwrap()
            .expect("the sender's task is recorded");
        let Outcome::Event(sent) = store
            .agent_lifecycle(Operation::Send {
                task: task.task_id,
                prompt: "other-turn".into(),
                event: InboxEvent {
                    sequence: 0,
                    room_id: self.room.clone(),
                    agent_id: self.first.id().into(),
                    source_id: sender.into(),
                    occurrence_id: "queued-work".into(),
                    kind: "message".into(),
                    payload,
                    urgent: false,
                    reply_requested: false,
                    state: "pending".into(),
                    prompt_id: None,
                    target_prompt_id: None,
                    provider_run_id: None,
                    arrived_at_ms: None,
                    attempted_at_ms: None,
                    submit_epoch: None,
                    resumed_at_ms: None,
                },
            })
            .unwrap()
        else {
            panic!("send returns the event")
        };
        sent.sequence
    }

    fn queued_in_published_room(&self) -> usize {
        self.runtime
            .owned
            .session_projection
            .get(&self.room)
            .expect("the Room is published")
            .queued_agent_messages()
            .len()
    }

    /// `first` reads its inbox with `args`: the message is no longer queued for the person, at
    /// once and after the stored Room is published again.
    fn a_read_message_leaves_the_queue(&self, args: serde_json::Value) {
        self.runtime.owned.session_snapshot(&self.room).unwrap();
        assert_eq!(self.queued_in_published_room(), 1, "the message is queued");
        self.runtime
            .read_agent_inbox(&self.room, self.first.id(), None, &args)
            .unwrap();
        assert_eq!(self.queued_in_published_room(), 0, "read");
        self.runtime.owned.update_session_projection(self.stored());
        assert_eq!(self.queued_in_published_room(), 0, "still read");
    }
}

#[test]
fn a_queued_message_read_with_the_inbox_page_leaves_the_published_room() {
    let f = Waiting::new();
    f.queue_a_message();
    f.a_read_message_leaves_the_queue(serde_json::json!({}));
}

#[test]
fn a_queued_message_read_by_its_sequence_leaves_the_published_room() {
    let f = Waiting::new();
    let sequence = f.queue_a_message();
    f.a_read_message_leaves_the_queue(serde_json::json!({ "sequence": sequence }));
}

/// A message whose attachments cannot be read: its delivery fails after the release.
fn undeliverable() -> serde_json::Value {
    serde_json::json!({"message": "for later", "attachments": "unreadable"})
}

/// The release takes the message out of the person's queue, whatever delivery then does.
fn assert_released_message_left(f: &Waiting) {
    let queued = f
        .runtime
        .owned
        .durable_state_store
        .agent_queued_messages(&f.room, Some(f.first.id()))
        .unwrap();
    assert!(queued.is_empty(), "the message was released");
    assert_eq!(f.queued_in_published_room(), 0);
}

#[test]
fn a_queued_message_sent_now_leaves_the_published_room_when_delivery_fails() {
    let f = Waiting::new();
    let sequence = f.queue(undeliverable());
    f.runtime.owned.session_snapshot(&f.room).unwrap();
    assert_eq!(f.queued_in_published_room(), 1, "the message is queued");
    let sent =
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(
                f.runtime
                    .send_queued_agent_message(&f.room, f.first.id(), sequence),
            );
    assert!(sent.is_err(), "the delivery fails");
    assert_released_message_left(&f);
}

#[test]
fn a_message_released_to_an_idle_agent_leaves_the_published_room_when_delivery_fails() {
    let f = Waiting::new();
    f.queue(undeliverable());
    f.runtime.owned.session_snapshot(&f.room).unwrap();
    assert_eq!(f.queued_in_published_room(), 1, "the message is queued");
    let delivered = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(f.runtime.deliver_agent_inbox(&f.room, f.first.id()));
    assert!(delivered.is_err(), "the delivery fails");
    assert_released_message_left(&f);
}

const WORKING: Row = (true, false, false);

impl Waiting {
    /// The first half of a full snapshot: the Room as read now, not yet published. A full snapshot
    /// publishes it afterwards, and on a busy kernel others publish in between.
    fn built(&self) -> RuntimeSession {
        self.runtime
            .owned
            .session_snapshot_without_projection_update(&self.room)
            .unwrap()
    }

    /// Whether the agent projection, which resolves who is working, has a turn for the agent.
    fn projected_turn(&self, agent: &crate::agent::AgentInstance) -> bool {
        self.runtime
            .owned
            .agent_runtime_projection
            .get(agent.id())
            .is_some_and(|projection| projection.active_prompt.is_some())
    }

    /// The second half, run late.
    fn publish_late(&self, built: &RuntimeSession) {
        self.runtime.owned.publish_projected_session(built);
    }
}

#[test]
fn a_room_read_before_a_turn_began_and_published_after_it_does_not_hide_the_turn() {
    let f = Waiting::new();
    f.yield_on_a_timer();
    f.runtime.owned.session_snapshot(&f.room).unwrap();
    let before = f.built();
    f.start_turn(f.first.id(), "wake-turn");
    f.runtime.owned.update_session_projection(f.stored());
    assert_eq!(f.row(&f.first), WORKING);
    assert!(f.projected_turn(&f.first));
    f.publish_late(&before);
    assert_eq!(
        f.row(&f.first),
        WORKING,
        "the older copy said it was waiting"
    );
    assert!(f.projected_turn(&f.first), "the older copy had no turn");
}

#[test]
fn a_room_read_before_a_turn_ended_and_published_after_it_does_not_bring_the_turn_back() {
    let f = Waiting::new();
    f.runtime.owned.session_snapshot(&f.room).unwrap();
    let before = f.built();
    f.app
        .blocking_lock()
        .prompt_owner_complete_active_prompt_only(&f.room, f.other.id())
        .unwrap();
    f.runtime.owned.update_session_projection(f.stored());
    assert!(!f.row(&f.other).0);
    assert!(!f.projected_turn(&f.other));
    f.publish_late(&before);
    assert!(!f.row(&f.other).0, "the older copy said it was working");
    assert!(!f.projected_turn(&f.other), "the older copy had the turn");
}

#[test]
fn a_room_read_before_a_wait_ended_and_published_after_it_does_not_bring_the_wait_back() {
    let f = Waiting::new();
    f.yield_on_a_timer();
    f.runtime.owned.session_snapshot(&f.room).unwrap();
    let before = f.built();
    assert!(!before.agent_wakes().is_empty());
    let store = &f.runtime.owned.durable_state_store;
    let task = store
        .agent_turn_task(&f.room, f.first.id(), "waiting-turn")
        .unwrap()
        .expect("the turn's task is recorded");
    // Ending only the timer would leave the task waiting for the cancellation to reach it.
    store
        .agent_lifecycle(Operation::CancelOwnerWait {
            task: task.task_id,
            room: f.room.clone(),
            owner: f.owner.clone(),
            started_at_ms: task.wait.expect("the task waits").started_at_ms,
        })
        .unwrap();
    f.runtime.owned.session_snapshot(&f.room).unwrap();
    let row = f.row(&f.first);
    assert!(!row.1, "the timer ended");
    f.publish_late(&before);
    assert_eq!(f.row(&f.first), row, "the older copy still waited");
}

#[test]
fn a_room_read_before_a_card_was_asked_and_published_after_it_does_not_hide_the_card() {
    let f = Waiting::new();
    f.runtime.owned.session_snapshot(&f.room).unwrap();
    let before = f.built();
    f.ask_a_card();
    f.runtime.owned.session_snapshot(&f.room).unwrap();
    assert!(f.row(&f.first).1);
    f.publish_late(&before);
    assert!(f.row(&f.first).1, "the older copy had no card");
}

#[test]
fn a_room_read_before_a_card_was_answered_and_published_after_it_does_not_bring_the_card_back() {
    let f = Waiting::new();
    f.ask_a_card();
    f.runtime.owned.session_snapshot(&f.room).unwrap();
    let before = f.built();
    {
        let mut sessions = f.runtime.owned.session_store.write();
        let mut session = sessions.get_session(&f.room).unwrap();
        session.remove_active_interaction("card-published").unwrap();
        sessions.restore_session(session);
    }
    f.runtime.owned.session_snapshot(&f.room).unwrap();
    assert!(!f.row(&f.first).1);
    f.publish_late(&before);
    assert!(!f.row(&f.first).1, "the older copy still had the card");
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Following a peer across kernels: A's room agent follows B's worker through its own subscribe
//! tool, and B's turn ends reach A as one `peer_event` each, stamped with where the peer runs.
use super::*;
use crate::durable_state::agent_lifecycle::{InboxEvent, Operation};
use crate::transport::relay_peer::{
    PeerAgentAddress, PeerAgentOutcome, PeerAgentStamp, PeerOutcomeAck, RelayPeerResponse,
    PEER_AGENT_PROTOCOL_VERSION,
};
use crate::transport::relay_peer_agents::PeerEventKind;

mod creator;
mod installed;
pub(super) mod offline;
mod pre_enrollment;

/// A's room agent gets a durable task for its running turn, as an admitted turn has.
async fn with_task(kernel: &Kernel) -> String {
    let app = kernel.app.lock().await;
    app.durable_state_store()
        .agent_lifecycle(Operation::Begin {
            owner: kernel.agent.owner_user_id().into(),
            room: kernel.room.clone(),
            agent: kernel.agent.id().into(),
            prompt: kernel.prompt.clone(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    app.durable_state_store()
        .agent_tasks(Some(&kernel.room), Some(kernel.agent.id()))
        .unwrap()
        .pop()
        .unwrap()
        .task_id
}

impl Kernel {
    async fn subscribe(
        &self,
        task: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let mut args = args;
        args["work_id"] = task.into();
        args["origin_prompt_id"] = self.prompt.clone().into();
        match self
            .router
            .dispatch_authenticated_runtime_tool_call(&self.token, "chariox.events.subscribe", args)
            .await
        {
            Ok(result) if result.ok => Ok(result.payload),
            Ok(result) => Err(result.payload.to_string()),
            Err(error) => Err(error.to_string()),
        }
    }

    async fn tool(
        &self,
        name: &str,
        task: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let mut args = args;
        args["work_id"] = task.into();
        args["origin_prompt_id"] = self.prompt.clone().into();
        match self
            .router
            .dispatch_authenticated_runtime_tool_call(&self.token, name, args)
            .await
        {
            Ok(result) if result.ok => Ok(result.payload),
            Ok(result) => Err(result.payload.to_string()),
            Err(error) => Err(error.to_string()),
        }
    }

    async fn peer_events(&self) -> Vec<InboxEvent> {
        self.app
            .lock()
            .await
            .durable_state_store()
            .agent_inbox(&self.room, self.agent.id(), 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "peer_event")
            .collect()
    }

    /// Waits for the outcome delivery a settlement starts off its own path.
    async fn peer_events_after_delivery(&self, count: usize) -> Vec<InboxEvent> {
        for _ in 0..100 {
            let events = self.peer_events().await;
            if events.len() >= count {
                return events;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        self.peer_events().await
    }

    async fn outbox(
        &self,
    ) -> Vec<crate::durable_state::agent_lifecycle::peer_follows::PeerOutboxRow> {
        self.app
            .lock()
            .await
            .durable_state_store()
            .peer_agent_outbox_due(crate::session::unix_epoch_ms() + 60 * 60 * 1_000)
            .unwrap()
    }

    async fn outbox_drained(&self) -> bool {
        for _ in 0..100 {
            if self.outbox().await.is_empty() {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        false
    }

    async fn end_turn(&self, cancelled: bool) {
        self.router
            .runtime_state
            .end_agent_turn_for_tests(&self.room, self.agent.id(), cancelled)
            .await
            .expect("the turn settles");
    }

    async fn settle_cancelled_turn(&self) {
        let settled = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if self
                    .app
                    .lock()
                    .await
                    .sessions()
                    .get_session(&self.room)
                    .unwrap()
                    .active_prompt_for_agent(self.agent.id())
                    .is_none()
                {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(settled.is_ok(), "the cancelled turn settles");
    }

    async fn peer_request(&self, from: &str, request: RelayPeerRequest) -> RelayPeerResponse {
        self.router
            .relay_peer_agent(from, OWNER, request)
            .await
            .expect("the peer request answers")
    }
}

/// A follows B's worker with `kernel`; answers A's task and the follow's registration.
async fn followed(test: &str) -> (Kernel, Kernel, String, serde_json::Value) {
    let (a, b) = two_kernels(test, AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
    let task = with_task(&a).await;
    let follow = a
        .subscribe(
            &task,
            serde_json::json!({"source_id": "worker", "room": b.room, "kernel": b.name}),
        )
        .await
        .expect("A follows a peer on another kernel");
    (a, b, task, follow)
}

fn source_of(b: &Kernel) -> String {
    format!("{}/{}/{}", b.id, b.room, b.agent.id())
}

fn subscribe_request(subscription: &str, generation: u64, room: &str) -> RelayPeerRequest {
    RelayPeerRequest::SubscribePeerAgent {
        protocol_version: PEER_AGENT_PROTOCOL_VERSION,
        request_id: format!("{subscription}-{generation}"),
        sender: PeerAgentStamp {
            kernel_id: "follower".into(),
            room_id: "follower-room".into(),
            agent_id: "follower-agent".into(),
        },
        target: PeerAgentAddress {
            room: room.into(),
            agent: "worker".into(),
        },
        subscription_id: subscription.into(),
        generation,
    }
}

#[test]
fn a_followed_peer_turn_end_on_another_kernel_reaches_the_follower_as_one_stamped_peer_event() {
    run_peer_test("peer-follow-ended", || async {
        let (a, b, _task, follow) = followed("peer-follow-ended").await;
        assert_eq!(follow["kernel"], b.id.as_str(), "{follow}");
        assert_eq!(follow["agent"], b.agent.id(), "{follow}");
        assert_eq!(follow["source_id"], source_of(&b).as_str(), "{follow}");

        b.end_turn(false).await;
        let events = a.peer_events_after_delivery(1).await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].source_id, source_of(&b));
        assert_eq!(events[0].payload["event"], "turn_ended", "{:?}", events[0]);
        // This turn ended without answer text.
        assert!(events[0].payload.get("public_answer").is_none());
        assert!(
            b.outbox_drained().await,
            "delivered outcomes leave B's outbox"
        );

        let read = a
            .router
            .runtime_state
            .read_agent_inbox(&a.room, a.agent.id(), None, &serde_json::json!({}))
            .unwrap();
        let view = read["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["kind"] == "peer_event")
            .cloned()
            .unwrap();
        assert_eq!(view["source"]["kind"], "agent", "{view}");
        assert_eq!(view["source"]["kernel_id"], b.id.as_str(), "{view}");
        assert_eq!(view["source"]["room"], b.room.as_str(), "{view}");
        assert_eq!(view["source"]["relation"], "peer", "{view}");
        assert!(
            view["summary"]
                .as_str()
                .unwrap()
                .contains(&format!("{}/{}", b.id, b.agent.id())),
            "{view}"
        );
        unlink(&[&a, &b]);
    });
}

/// Runs a turn of `peer` on `b` that answers, and ends it as a provider settlement does.
async fn end_peer_turn_with_answer(b: &Kernel, peer: &str) {
    end_turn_with_answer(&b.app, &b.router, &b.room, peer, SHORT_ANSWER).await;
}

const SHORT_ANSWER: &str = "Installed google-chrome-stable 158; the installer exited 0.";

/// Runs a turn of `peer` in `room` that answers, and ends it as a provider settlement does.
async fn end_turn_with_answer(
    app: &Arc<Mutex<DaemonApp>>,
    router: &CommandRouter,
    room: &str,
    peer: &str,
    answer: &str,
) {
    let (_, prompt_id) = running_turn(&mut *app.lock().await, room, peer);
    let run = router
        .runtime_state
        .agent_turn_run_for_tests(room, peer)
        .unwrap();
    let mut prompt =
        crate::history::SessionHistoryEntry::user_prompt(room, &prompt_id, peer, "install Chrome");
    prompt.merge_key = Some(format!("prompt:{prompt_id}"));
    let output = crate::history::SessionHistoryEntry::provider_output(
        room,
        &run,
        Some(peer),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        None,
        answer,
    );
    for entry in [prompt, output] {
        router
            .operational_history_store
            .append_transcript(&entry, Default::default())
            .unwrap();
    }
    router
        .runtime_state
        .end_agent_turn_for_tests(room, peer, false)
        .await
        .unwrap();
}

fn carries_the_answer(event: &InboxEvent) -> bool {
    event.payload["public_answer"]["excerpt"]
        .as_str()
        .is_some_and(|excerpt| excerpt.contains("the installer exited 0"))
}

/// Row 812: an agent that created a peer on another kernel hears its turn end with the peer's
/// final answer, the same one the peer's kernel records, as a parent hears its child's.
#[test]
fn a_peer_created_on_another_kernel_ends_with_its_answer_for_its_creator() {
    run_peer_test("peer-follow-answer", || async {
        let (a, b) = two_kernels(
            "peer-follow-answer",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        with_task(&a).await;
        let spawned = a
            .command(format!(
                "agent spawn installer --room {} --kernel {}",
                b.room, b.name
            ))
            .await
            .expect("a followed peer spawns on the other kernel");
        let peer = spawned["response"]["spawned"]["agent"]
            .as_str()
            .unwrap_or_else(|| panic!("{spawned}"))
            .to_owned();
        end_peer_turn_with_answer(&b, &peer).await;
        let events = a.peer_events_after_delivery(1).await;
        assert_eq!(events.len(), 1, "{events:?}");
        let answer = &events[0].payload["public_answer"];
        assert!(carries_the_answer(&events[0]), "{:?}", events[0]);
        let store = b.app.lock().await;
        let task = store
            .durable_state_store()
            .agent_tasks(Some(&b.room), Some(&peer))
            .unwrap()
            .pop()
            .unwrap();
        let own = store
            .durable_state_store()
            .agent_source_occurrence_answer(
                &b.room,
                &task.task_id,
                &format!("task-terminal-{}", task.task_id),
            )
            .unwrap();
        assert_eq!(Some(answer), own.as_ref(), "the same answer as on B");
        drop(store);
        unlink(&[&a, &b]);
    });
}

/// Row 2044: a long answer from another machine arrives as its beginning, and says what is missing.
#[test]
fn row2044_a_long_answer_from_another_kernel_begins_with_its_beginning() {
    run_peer_test("row2044-peer-answer", || async {
        let (a, b) = two_kernels(
            "row2044-peer-answer",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        with_task(&a).await;
        let spawned = a
            .command(format!(
                "agent spawn installer --room {} --kernel {}",
                b.room, b.name
            ))
            .await
            .expect("a followed peer spawns on the other kernel");
        let peer = spawned["response"]["spawned"]["agent"]
            .as_str()
            .unwrap_or_else(|| panic!("{spawned}"))
            .to_owned();
        let answer = format!("The number is 4711. {}", "word ".repeat(2_000));
        end_turn_with_answer(&b.app, &b.router, &b.room, &peer, &answer).await;
        let events = a.peer_events_after_delivery(1).await;
        assert_eq!(events.len(), 1, "{events:?}");
        let told = &events[0].payload["public_answer"];
        let excerpt = told["excerpt"].as_str().unwrap();
        let (shown, line) = excerpt.split_once("\n\n[").unwrap();
        assert!(shown.starts_with("The number is 4711. word"), "{shown}");
        let missing = answer.trim().chars().count() - shown.chars().count();
        assert_eq!(told["missing_chars"], missing);
        assert!(line.starts_with(&format!("{missing} more characters. ")));
        assert!(line.contains(&peer) && line.contains("on another machine, ask it"));
        unlink(&[&a, &b]);
    });
}

/// Review 1869: the creator follows its peer again from a later turn while the spawn's follow
/// still holds. Both of its tasks hear the same end in one receipt, with the answer.
#[test]
fn a_creator_that_follows_its_peer_again_from_a_later_turn_hears_its_end_once_with_the_answer() {
    run_peer_test("peer-follow-creator-again", || async {
        let (mut a, b) = two_kernels(
            "peer-follow-creator-again",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        let first_task = with_task(&a).await;
        let spawned = a
            .command(format!(
                "agent spawn installer --room {} --kernel {}",
                b.room, b.name
            ))
            .await
            .expect("a followed peer spawns on the other kernel");
        let spawn_follow = spawned["follow_registration_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{spawned}"))
            .to_owned();
        let peer = spawned["response"]["spawned"]["agent"]
            .as_str()
            .unwrap()
            .to_owned();
        a.end_turn(false).await;

        (a.token, a.prompt) = running_turn(&mut *a.app.lock().await, &a.room, a.agent.id());
        let later_task = with_task(&a).await;
        a.subscribe(
            &later_task,
            serde_json::json!({"source_id": peer, "room": b.room, "kernel": b.name}),
        )
        .await
        .expect("the later turn follows the same peer");
        let held = a
            .app
            .lock()
            .await
            .durable_state_store()
            .agent_registration(&spawn_follow)
            .unwrap()
            .unwrap();
        assert!(held.live, "the spawn's follow still holds: {held:?}");

        end_peer_turn_with_answer(&b, &peer).await;
        let events = a.peer_events_after_delivery(1).await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(carries_the_answer(&events[0]), "{:?}", events[0]);
        let tasks = events[0].payload["task_ids"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        for task in [&first_task, &later_task] {
            assert!(
                tasks.iter().any(|id| id == task.as_str()),
                "{task} heard it: {:?}",
                events[0]
            );
        }
        assert!(b.outbox_drained().await, "A took both deliveries");
        unlink(&[&a, &b]);
    });
}

/// Two kernels follow the same peer. The creator gets the full receipt and the
/// other kernel gets the answer excerpt.
#[test]
fn an_ordinary_follower_on_another_kernel_gets_the_answer_excerpt() {
    run_peer_test("peer-follow-answer-scope", || async {
        let (a, b) = two_kernels(
            "peer-follow-answer-scope",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        with_task(&a).await;
        let spawned = a
            .command(format!(
                "agent spawn installer --room {} --kernel {}",
                b.room, b.name
            ))
            .await
            .expect("a followed peer spawns on the other kernel");
        let peer = spawned["response"]["spawned"]["agent"]
            .as_str()
            .unwrap_or_else(|| panic!("{spawned}"))
            .to_owned();
        let other = "peer-follow-answer-scope-c";
        let mut subscribe = subscribe_request("follow-c", 1, &b.room);
        if let RelayPeerRequest::SubscribePeerAgent { target, .. } = &mut subscribe {
            target.agent = peer.clone();
        }
        let subscribed = b
            .router
            .relay_peer_agent(other, OWNER, subscribe)
            .await
            .expect("the other kernel follows the peer");
        assert!(
            matches!(subscribed, RelayPeerResponse::PeerAgentSubscribed { .. }),
            "{subscribed:?}"
        );

        end_peer_turn_with_answer(&b, &peer).await;
        let events = a.peer_events_after_delivery(1).await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(carries_the_answer(&events[0]), "{:?}", events[0]);
        let owed = b.outbox().await;
        let ordinary: Vec<_> = owed
            .iter()
            .filter(|row| row.subscriber_kernel_id == other)
            .collect();
        assert_eq!(ordinary.len(), 1, "{owed:?}");
        assert_eq!(
            ordinary[0].public_answer.as_ref().unwrap()["excerpt"],
            SHORT_ANSWER
        );
        unlink(&[&a, &b]);
    });
}

#[test]
fn a_follow_on_another_kernel_reports_every_turn_of_the_peer() {
    run_peer_test("peer-follow-every-turn", || async {
        let (a, mut b) = two_kernels(
            "peer-follow-every-turn",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        let task = with_task(&a).await;
        a.subscribe(
            &task,
            serde_json::json!({"source_id": "worker", "room": b.room, "kernel": b.name}),
        )
        .await
        .expect("A follows a peer on another kernel");
        b.end_turn(false).await;
        assert_eq!(a.peer_events_after_delivery(1).await.len(), 1);
        // The follower's own turn is over; the follow is not.
        a.end_turn(false).await;

        (b.token, b.prompt) = running_turn(&mut *b.app.lock().await, &b.room, b.agent.id());
        b.end_turn(true).await;
        let events = a.peer_events_after_delivery(2).await;
        let kinds: Vec<_> = events.iter().map(|e| e.payload["event"].clone()).collect();
        assert_eq!(kinds, ["turn_ended", "turn_failed"], "{events:?}");
        assert!(b.outbox_drained().await);
        unlink(&[&a, &b]);
    });
}

#[test]
fn a_failed_turn_of_a_followed_peer_on_another_kernel_says_so() {
    run_peer_test("peer-follow-failed", || async {
        let (a, b, _task, _follow) = followed("peer-follow-failed").await;
        b.end_turn(true).await;
        let events = a.peer_events_after_delivery(1).await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].payload["event"], "turn_failed", "{:?}", events[0]);
        unlink(&[&a, &b]);
    });
}

#[test]
fn the_same_peer_outcome_delivered_twice_is_one_inbox_row() {
    run_peer_test("peer-follow-duplicate", || async {
        let (a, b, _task, follow) = followed("peer-follow-duplicate").await;
        // B's answer was lost: A is unreachable when the turn ends, and B keeps the outcome.
        peer_agent_link_for_tests::unregister(&a.id);
        b.end_turn(false).await;
        let owed = b.outbox().await;
        assert_eq!(owed.len(), 1, "{owed:?}");
        let deliver = RelayPeerRequest::DeliverPeerAgentOutcome {
            protocol_version: PEER_AGENT_PROTOCOL_VERSION,
            delivery_id: owed[0].delivery_id.clone(),
            outcome: PeerAgentOutcome::Event {
                subscription_id: follow["registration_id"].as_str().unwrap().into(),
                source: PeerAgentStamp {
                    kernel_id: b.id.clone(),
                    room_id: b.room.clone(),
                    agent_id: b.agent.id().into(),
                },
                occurrence_id: owed[0].occurrence_id.clone(),
                event: PeerEventKind::TurnEnded,
                public_answer: None,
            },
        };
        let first = a.peer_request(&b.id, deliver.clone()).await;
        let again = a.peer_request(&b.id, deliver).await;
        let acks = [first, again].map(|answer| match answer {
            RelayPeerResponse::PeerAgentOutcomeAck { ack, .. } => ack,
            other => panic!("{other:?}"),
        });
        assert_eq!(acks, [PeerOutcomeAck::Accepted, PeerOutcomeAck::Duplicate]);
        assert_eq!(a.peer_events().await.len(), 1);
        unlink(&[&b]);
    });
}

#[test]
fn an_older_generation_of_a_follow_changes_nothing() {
    run_peer_test("peer-follow-generation", || async {
        let (a, b) = two_kernels(
            "peer-follow-generation",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        unlink(&[&a]);
        let held = b
            .peer_request(&a.id, subscribe_request("follow-g", 3, &b.room))
            .await;
        assert!(
            matches!(
                held,
                RelayPeerResponse::PeerAgentSubscribed { generation: 3, .. }
            ),
            "{held:?}"
        );
        let older = b
            .peer_request(&a.id, subscribe_request("follow-g", 2, &b.room))
            .await;
        assert!(
            matches!(
                older,
                RelayPeerResponse::PeerAgentSubscribed { generation: 3, .. }
            ),
            "the newer generation holds: {older:?}"
        );
        b.peer_request(
            &a.id,
            RelayPeerRequest::UnsubscribePeerAgent {
                protocol_version: PEER_AGENT_PROTOCOL_VERSION,
                subscription_id: "follow-g".into(),
                generation: 2,
            },
        )
        .await;
        b.end_turn(false).await;
        let owed = b.outbox().await;
        assert_eq!(
            owed.len(),
            1,
            "an older unsubscribe left the follow: {owed:?}"
        );
        assert_eq!(owed[0].subscription_id, "follow-g");
        assert_eq!(owed[0].subscriber_kernel_id, a.id);
        unlink(&[&b]);
    });
}

#[test]
fn another_kernel_of_the_owner_cannot_end_someone_elses_follow() {
    run_peer_test("peer-follow-intruder", || async {
        let (a, b) = two_kernels(
            "peer-follow-intruder",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        unlink(&[&a]);
        b.peer_request(&a.id, subscribe_request("follow-i", 1, &b.room))
            .await;
        b.peer_request(
            "peer-follow-intruder-c",
            RelayPeerRequest::UnsubscribePeerAgent {
                protocol_version: PEER_AGENT_PROTOCOL_VERSION,
                subscription_id: "follow-i".into(),
                generation: 9,
            },
        )
        .await;
        let taken = b
            .router
            .relay_peer_agent(
                "peer-follow-intruder-c",
                OWNER,
                subscribe_request("follow-i", 9, &b.room),
            )
            .await;
        assert!(
            taken.is_err(),
            "a subscription id is its kernel's own: {taken:?}"
        );
        b.end_turn(false).await;
        let owed = b.outbox().await;
        assert_eq!(owed.len(), 1, "{owed:?}");
        assert_eq!(owed[0].subscriber_kernel_id, a.id);

        // The kernel that follows ends its own follow.
        b.peer_request(
            &a.id,
            RelayPeerRequest::UnsubscribePeerAgent {
                protocol_version: PEER_AGENT_PROTOCOL_VERSION,
                subscription_id: "follow-i".into(),
                generation: 1,
            },
        )
        .await;
        unlink(&[&b]);
    });
}

#[test]
fn a_card_raised_and_answered_on_the_followed_kernel_gives_no_outcome() {
    run_peer_test("peer-follow-card", || async {
        use crate::session::{
            RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionKind,
            RuntimeInteractionLevel,
        };
        let (a, b, _task, _follow) = followed("peer-follow-card").await;
        let card = RuntimeInteraction::new(
            "perm-follow",
            b.agent.id(),
            RuntimeInteractionKind::Permission,
            RuntimeInteractionLevel::Warning,
            Some("Allow command?".into()),
            "Run `ls`?",
            vec![
                RuntimeInteractionChoice::new("allow", "Allow", "allow", None),
                RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
            ],
            None,
            None,
            None,
        );
        let _answer = b
            .router
            .runtime_state
            .create_runtime_interaction(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                &b.room,
                card,
            )
            .await
            .unwrap();
        b.router
            .runtime_state
            .resolve_runtime_interaction(&b.room, "perm-follow", "allow", None)
            .await
            .unwrap();
        b.router.runtime_state.deliver_peer_agent_outcomes().await;
        assert!(b.outbox().await.is_empty());
        assert!(
            a.peer_events().await.is_empty(),
            "{:?}",
            a.peer_events().await
        );
        unlink(&[&a, &b]);
    });
}

#[test]
fn a_followed_peer_deleted_on_its_kernel_is_a_lost_source_for_the_follower() {
    run_peer_test("peer-follow-lost", || async {
        let (a, b) = two_kernels(
            "peer-follow-lost",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        // B's worker is idle: its removal ends no turn, and only the follow can tell A.
        b.end_turn(false).await;
        let task = with_task(&a).await;
        a.subscribe(
            &task,
            serde_json::json!({"source_id": "worker", "room": b.room, "kernel": b.name}),
        )
        .await
        .expect("A follows an idle peer on another kernel");
        let destroy =
            crate::local::LocalDaemonRequest::DestroyAgent(crate::local::DestroyAgentRequest {
                session_id: b.room.clone(),
                agent_id: b.agent.id().into(),
            });
        b.as_owner("destroy-followed", destroy).await;
        b.router
            .runtime_state
            .sweep_agent_lifecycle_for_test()
            .await
            .unwrap();
        let events = a.peer_events_after_delivery(1).await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].payload["event"], "source_lost", "{:?}", events[0]);
        assert_eq!(events[0].source_id, source_of(&b));
        unlink(&[&a, &b]);
    });
}

impl Kernel {
    /// The owner acts here, as from any of its clients.
    async fn as_owner(&self, command_id: &str, request: crate::local::LocalDaemonRequest) {
        let source = crate::runtime::command::KernelCommandSource::DaemonBackground;
        let caller = crate::runtime::command::KernelCaller {
            user_id: Some(OWNER.into()),
            ..crate::runtime::command::KernelCaller::for_source(&source)
        };
        let command = KernelCommand::from_local_request_with_caller(
            command_id, source, caller, None, None, &request,
        );
        self.router.dispatch(command, request).await.unwrap();
    }
}

#[test]
fn a_peer_spawned_on_another_kernel_is_followed_by_its_creator_unless_no_follow() {
    run_peer_test("peer-follow-spawn", || async {
        let (a, b) = two_kernels(
            "peer-follow-spawn",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        with_task(&a).await;
        let spawned = a
            .command(format!(
                "agent spawn reviewer --room {} --kernel {}",
                b.room, b.name
            ))
            .await
            .expect("a followed peer spawns on the other kernel");
        let registration = spawned["follow_registration_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{spawned}"))
            .to_owned();
        let peer = spawned["response"]["spawned"]["agent"]
            .as_str()
            .unwrap()
            .to_owned();
        let quiet = a
            .command(format!(
                "agent spawn quiet --room {} --kernel {} --no-follow",
                b.room, b.name
            ))
            .await
            .expect("an unfollowed peer spawns on the other kernel");
        assert!(quiet["follow_registration_id"].is_null(), "{quiet}");

        running_turn(&mut *b.app.lock().await, &b.room, &peer);
        b.router
            .runtime_state
            .end_agent_turn_for_tests(&b.room, &peer, false)
            .await
            .unwrap();
        let events = a.peer_events_after_delivery(1).await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].source_id, format!("{}/{}/{peer}", b.id, b.room));
        assert_eq!(events[0].payload["event"], "turn_ended");
        let held = a
            .app
            .lock()
            .await
            .durable_state_store()
            .agent_registration(&registration)
            .unwrap()
            .unwrap();
        assert!(
            held.live,
            "a follow goes on after the turn it reports: {held:?}"
        );
        unlink(&[&a, &b]);
    });
}

#[test]
fn a_keyed_spawn_repeated_in_a_later_turn_gives_that_turn_its_own_follow() {
    run_peer_test("peer-follow-keyed", || async {
        let (mut a, b) = two_kernels(
            "peer-follow-keyed",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        let keyed = format!(
            "agent spawn tester --room {} --kernel {} --command-id spawn-tester-1",
            b.room, b.name
        );
        let first_task = with_task(&a).await;
        let first = a.command(keyed.clone()).await.expect("a keyed spawn");
        let first_follow = first["follow_registration_id"].as_str().unwrap().to_owned();
        a.end_turn(false).await;

        (a.token, a.prompt) = running_turn(&mut *a.app.lock().await, &a.room, a.agent.id());
        let later_task = with_task(&a).await;
        let again = a
            .command(keyed)
            .await
            .expect("the same keyed spawn in a later turn");
        assert_eq!(again["response"]["spawned"]["duplicate"], true);
        let peer = again["response"]["spawned"]["agent"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(first["response"]["spawned"]["agent"], peer.as_str());
        let later_follow = again["follow_registration_id"].as_str().unwrap().to_owned();
        assert_ne!(later_follow, first_follow, "each turn holds its own follow");

        let registrations = |task: String| {
            let app = a.app.clone();
            async move {
                app.lock()
                    .await
                    .durable_state_store()
                    .agent_registrations(&task)
                    .expect("registrations read clean")
            }
        };
        let earlier = registrations(first_task.clone()).await;
        assert!(
            earlier
                .iter()
                .any(|held| held.id == first_follow && held.task_id == first_task),
            "{earlier:?}"
        );
        let later = registrations(later_task.clone()).await;
        assert!(
            later
                .iter()
                .any(|held| held.id == later_follow && held.task_id == later_task && held.live),
            "{later:?}"
        );

        running_turn(&mut *b.app.lock().await, &b.room, &peer);
        b.router
            .runtime_state
            .end_agent_turn_for_tests(&b.room, &peer, false)
            .await
            .unwrap();
        let events = a.peer_events_after_delivery(1).await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].source_id, format!("{}/{}/{peer}", b.id, b.room));
        assert!(b.outbox_drained().await);
        let later = registrations(later_task.clone()).await;
        assert!(
            later
                .iter()
                .any(|held| held.id == later_follow && held.live),
            "the later turn's follow took the outcome and goes on: {later:?}"
        );
        registrations(first_task).await;
        unlink(&[&a, &b]);
    });
}

/// `kernel` follows as asked, then its worker's turn ends and the outcome goes out before the
/// follow's answer is back on the following kernel.
fn link_ending_the_turn_before_answering(kernel: &Kernel) {
    let router = kernel.router.clone();
    let (room, agent) = (kernel.room.clone(), kernel.agent.id().to_owned());
    peer_agent_link_for_tests::register(
        &kernel.id,
        &kernel.name,
        Arc::new(
            move |from: String, owner: String, request: RelayPeerRequest| {
                let router = router.clone();
                let (room, agent) = (room.clone(), agent.clone());
                Box::pin(async move {
                    let follow = matches!(request, RelayPeerRequest::SubscribePeerAgent { .. });
                    let answer = router.relay_peer_agent(&from, &owner, request).await;
                    if follow {
                        router
                            .runtime_state
                            .end_agent_turn_for_tests(&room, &agent, false)
                            .await?;
                        router.runtime_state.deliver_peer_agent_outcomes().await;
                    }
                    answer
                })
            },
        ),
    );
}

#[test]
fn a_turn_end_that_overtakes_the_follow_answer_still_reaches_the_follower_once() {
    run_peer_test("peer-follow-overtaken", || async {
        let (a, mut b) = two_kernels(
            "peer-follow-overtaken",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        link_ending_the_turn_before_answering(&b);
        let task = with_task(&a).await;
        a.subscribe(
            &task,
            serde_json::json!({"source_id": "worker", "room": b.room, "kernel": b.name}),
        )
        .await
        .expect("A follows a peer on another kernel");
        let events = a.peer_events_after_delivery(1).await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].source_id, source_of(&b));
        assert_eq!(events[0].payload["event"], "turn_ended");
        assert!(b.outbox_drained().await);
        assert_eq!(a.peer_events().await.len(), 1);

        // The overtaking turn end did not close the follow: the next turn reaches it too.
        (b.token, b.prompt) = running_turn(&mut *b.app.lock().await, &b.room, b.agent.id());
        b.end_turn(false).await;
        let events = a.peer_events_after_delivery(2).await;
        assert_eq!(events.len(), 2, "{events:?}");
        let held = a
            .app
            .lock()
            .await
            .durable_state_store()
            .agent_registrations(&task)
            .unwrap();
        assert!(held.iter().any(|r| r.peer && r.live), "{held:?}");
        unlink(&[&a, &b]);
    });
}

#[test]
fn a_follow_kept_past_its_turn_is_listed_and_unsubscribed_in_a_later_turn() {
    run_peer_test("peer-follow-unsubscribe-later", || async {
        let (mut a, mut b) = two_kernels(
            "peer-follow-unsubscribe-later",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        let task = with_task(&a).await;
        let follow = a
            .subscribe(
                &task,
                serde_json::json!({"source_id": "worker", "room": b.room, "kernel": b.name}),
            )
            .await
            .expect("A follows a peer on another kernel");
        let id = follow["registration_id"].as_str().unwrap().to_owned();
        b.end_turn(false).await;
        let delivered = a.peer_events_after_delivery(1).await;
        assert_eq!(delivered.len(), 1);
        // A peer event still pending when A's turn ends wakes A; this turn handles it, so A is
        // idle until the later turn below.
        a.tool(
            "chariox.events.ack",
            &task,
            serde_json::json!({"sequence": delivered[0].sequence, "handled": true}),
        )
        .await
        .expect("A handles the peer event in its turn");
        a.end_turn(false).await;

        (a.token, a.prompt) = running_turn(&mut *a.app.lock().await, &a.room, a.agent.id());
        let second = with_task(&a).await;
        let listed = a
            .tool(
                "chariox.events.subscriptions",
                &second,
                serde_json::json!({}),
            )
            .await
            .expect("the later turn lists subscriptions");
        assert!(
            listed["other_work"]
                .as_array()
                .is_some_and(|f| f.iter().any(|r| r["id"] == id.as_str())),
            "the follow kept past its turn is listed: {listed}"
        );
        a.tool(
            "chariox.events.unsubscribe",
            &second,
            serde_json::json!({"registration_id": id}),
        )
        .await
        .expect("the later turn ends the follow");

        (b.token, b.prompt) = running_turn(&mut *b.app.lock().await, &b.room, b.agent.id());
        b.end_turn(false).await;
        assert!(b.outbox_drained().await);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(
            a.peer_events().await.len(),
            1,
            "no wake after the unsubscribe"
        );
        assert!(b.outbox().await.is_empty(), "B no longer owes the follower");
        unlink(&[&a, &b]);
    });
}

#[test]
fn audit_deleting_followed_room_still_delivers_end_notice_to_other_kernel_without_words() {
    run_peer_test("peer-follow-delete-room-end-notice", || async {
        let (a, b, _task, _follow) = followed("peer-follow-delete-room-end-notice").await;
        let word = "peerfollowsecretword93412";

        // Seed conversation words on B (both in operational history and in an unsent peer_agent_outbox row).
        let (op_db, state_db) = {
            let app = b.app.lock().await;
            let history = app.operational_history_store().clone();
            let entry = crate::history::SessionHistoryEntry::provider_output(
                &b.room,
                "run-peer-del",
                Some(b.agent.id()),
                crate::terminal::TerminalOutputKind::ProviderOutput,
                Some("ans-peer-del".into()),
                format!("Secret answer containing {word}"),
            );
            history
                .append_transcript(
                    &entry,
                    crate::history::HistoryEventTurnContext {
                        session_id: Some(b.room.clone()),
                        agent_id: Some(b.agent.id().into()),
                        provider_run_id: Some("run-peer-del".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            let cfg = app.config();
            (cfg.operational_history_path(), cfg.durable_state_path())
        };

        // Insert a pending unsent peer_agent_outbox row carrying words in public_answer.
        {
            let conn = rusqlite::Connection::open(&state_db).unwrap();
            let now = crate::session::unix_epoch_ms() as i64;
            conn.execute(
                "INSERT INTO peer_agent_outbox
                 (delivery_id, subscription_id, subscriber_kernel_id, owner, target_room, target_agent, occurrence_id, event, attempts, next_attempt_at_ms, public_answer, expires_at_ms)
                 VALUES ('deliv-words-1', 'sub-words-1', ?1, ?2, ?3, ?4, 'occ-words-1', 'turn_ended', 0, ?5, ?6, ?7)",
                rusqlite::params![
                    a.id,
                    OWNER,
                    b.room,
                    b.agent.id(),
                    now + 3_600_000,
                    format!("{{\"text\":\"Answer {word}\"}}"),
                    i64::MAX,
                ],
            )
            .unwrap();
        }

        // Delete B's Room through the real DeleteSession command.
        let req =
            crate::local::LocalDaemonRequest::DeleteSession(crate::local::DeleteSessionRequest {
                session_ref: b.room.clone(),
                workspace_id: None,
            });
        let mut cmd = crate::runtime::command::KernelCommand::from_local_request(
            "del-followed-b",
            None,
            None,
            &req,
        );
        cmd.caller = b
            .router
            .local_terminal_caller(
                crate::runtime::command::KernelCommandSource::LocalIpc,
                "audit",
            )
            .await;
        b.router
            .dispatch(cmd, req)
            .await
            .expect("deleting B's room should succeed");

        // 1. Follower A on the other kernel MUST still receive the source_lost end notice.
        let events = a.peer_events_after_delivery(1).await;
        assert!(
            events
                .iter()
                .any(|e| e.source_id == source_of(&b) && e.payload["event"] == "source_lost"),
            "follower on kernel A must still receive source_lost end notice when B's room is deleted: {events:?}"
        );

        // 2. Pending outbox notice row stays, but its words (public_answer) are scrubbed to NULL,
        // and B's operational.db has 0 raw hits of the conversation word.
        let conn = rusqlite::Connection::open(&state_db).unwrap();
        let (kept_row, answer_text): (i64, Option<String>) = conn
            .query_row(
                "SELECT COUNT(*), MAX(public_answer) FROM peer_agent_outbox WHERE delivery_id = 'deliv-words-1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            kept_row, 1,
            "unsent peer_agent_outbox notice row must remain"
        );
        assert_eq!(
            answer_text, None,
            "public_answer words must be scrubbed from peer_agent_outbox"
        );
        drop(conn);

        let op_bytes = std::fs::read(&op_db).unwrap_or_default();
        assert!(
            !op_bytes.windows(word.len()).any(|w| w == word.as_bytes()),
            "operational.db must have 0 raw hits of deleted room's word"
        );
        let state_bytes = std::fs::read(&state_db).unwrap_or_default();
        assert!(
            !state_bytes
                .windows(word.len())
                .any(|w| w == word.as_bytes()),
            "state.db must have 0 raw hits of deleted room's word"
        );

        unlink(&[&a, &b]);
    });
}

#[test]
fn v014_last_wait_stop_remote_peer_follow_ends_wait_quietly_and_unsubscribes_peer() {
    run_peer_test("peer-follow-last-wait-stop", || async {
        let (a, b) = two_kernels(
            "peer-follow-last-wait-stop",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        let task = with_task(&a).await;
        let follow = a
            .subscribe(
                &task,
                serde_json::json!({"source_id": "worker", "room": b.room, "kernel": b.name}),
            )
            .await
            .expect("subscribe to worker on kernel B");
        let reg_id = follow["registration_id"].as_str().unwrap().to_owned();

        let store = a.app.lock().await.durable_state_store();
        let now = crate::session::unix_epoch_ms();
        store
            .agent_lifecycle(Operation::Yield {
                task: task.clone(),
                prompt: a.prompt.clone(),
                registrations: vec![reg_id.clone()],
                cursor: 0,
                deadline: Some(now + 60_000),
                reason: "Waiting on worker on B".into(),
                now,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Settle {
                room: a.room.clone(),
                agent: a.agent.id().into(),
                prompt: a.prompt.clone(),
                run: "run-a".into(),
                has_answer: true,
                cancelled: false,
                now,
            })
            .unwrap();
        let waiting_task = store.agent_task(&task).unwrap().unwrap();
        a.router
            .runtime_state
            .owned
            .record_wait_started(&waiting_task);

        let cancel_req = crate::local::LocalDaemonRequest::CancelAgentWake(
            crate::local::CancelAgentWakeRequest {
                session_id: a.room.clone(),
                attachment_id: String::new(),
                wake_id: reg_id.clone(),
            },
        );
        let mut cmd = crate::runtime::command::KernelCommand::from_local_request(
            "owner-cancel-remote-follow",
            None,
            None,
            &cancel_req,
        );
        cmd.caller = a
            .router
            .local_terminal_caller(
                crate::runtime::command::KernelCommandSource::LocalIpc,
                "owner",
            )
            .await;
        let resp = a.router.dispatch(cmd, cancel_req).await.unwrap();
        let crate::local::LocalDaemonResponse::AgentTaskUpdated { task: updated, .. } = resp else {
            panic!("expected AgentTaskUpdated, got {resp:?}");
        };
        assert_eq!(
            updated.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Done
        );
        assert!(updated.wait.is_none());
        assert_eq!(
            updated.reason,
            crate::durable_state::agent_lifecycle::CANCELLED_WAIT_REASON
        );
        let inbox = store.agent_inbox(&a.room, a.agent.id(), 0).unwrap();
        assert!(
            inbox
                .iter()
                .all(|e| !(e.kind == "source_lost" && e.state == "pending")),
            "remote sole follow stop must leave no pending source_lost: {inbox:?}"
        );
        assert!(
            !store.agent_has_unread_work(&a.room, a.agent.id()).unwrap(),
            "remote sole follow stop must not start a turn"
        );
        assert_eq!(
            inbox
                .iter()
                .filter(|e| e.kind == "work_cancelled" && e.source_id == reg_id)
                .count(),
            1,
            "next turn gets one notice: {inbox:?}"
        );

        // Remote peer subscription on B must also have been removed by end_peer_follow_on_other_kernel.
        b.end_turn(false).await;
        assert!(b.outbox_drained().await);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            b.outbox().await.is_empty(),
            "kernel B must no longer owe the cancelled follower"
        );
        assert!(
            a.peer_events().await.is_empty(),
            "kernel A must receive no peer events after owner cancelled the follow"
        );

        unlink(&[&a, &b]);
    });
}

#[test]
fn row_3025_raw_id_subscribe_uses_peer_alias_and_unpaired_wake_records_machine_removed() {
    run_peer_test("peer-row3025-alias", || async {
        let (a, b) = two_kernels(
            "peer-row3025-alias",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        let task = with_task(&a).await;
        // Subscribe by raw agent_id (not alias): PeerAgentSubscribed must return B's alias ("worker")
        // so A persists "agent worker" instead of leaking kernel/room/agent IDs.
        let follow = a
            .subscribe(
                &task,
                serde_json::json!({"source_id": b.agent.id(), "room": b.room, "kernel": b.name}),
            )
            .await
            .expect("A follows B by raw agent_id");
        let reg_id = follow["registration_id"].as_str().unwrap().to_string();
        let store = a.app.lock().await.durable_state_store();
        let stored_labels = store
            .agent_registration_labels(std::slice::from_ref(&reg_id))
            .unwrap();
        assert_eq!(
            stored_labels.get(&reg_id).map(String::as_str),
            Some("agent worker"),
            "PeerAgentSubscribed alias must be stored for wait labels: {stored_labels:?}"
        );

        // Yield on that registration, settle into Waiting, and confirm liveness projects
        // "agent worker" (never raw IDs).
        let now = crate::session::unix_epoch_ms();
        store
            .agent_lifecycle(Operation::Yield {
                task: task.clone(),
                prompt: a.prompt.clone(),
                registrations: vec![reg_id.clone()],
                cursor: 0,
                deadline: Some(now + 60_000),
                reason: "Waiting on helper".into(),
                now,
            })
            .unwrap();
        a.end_turn(false).await;
        let waiting_task = store.agent_task(&task).unwrap().unwrap();
        assert_eq!(
            waiting_task.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Waiting
        );
        a.router
            .runtime_state
            .owned
            .record_wait_started(&waiting_task);
        let session = a
            .router
            .runtime_state
            .owned
            .session_snapshot(&a.room)
            .unwrap();
        let activity = a.router.runtime_state.agent_activity_for_session(&session);
        let liveness = &activity[a.agent.id()].liveness;
        assert_eq!(liveness.waiting_events[0].label, "agent worker");
        assert_eq!(liveness.waiting_on.as_ref().unwrap().detail, "agent worker");

        // Unpaired/removed machine source_lost closes the wait row with kind="machine_removed"
        // (never "peer_event" / "woken by another agent").
        store
            .agent_lifecycle(Operation::SourceOutcome {
                public_answer: None,
                room: a.room.clone(),
                source: source_of(&b),
                occurrence: format!(
                    "{}unpaired-{reg_id}",
                    crate::durable_state::agent_lifecycle::peer_follows::SOURCE_LOST_OCCURRENCE
                ),
                success: false,
                now: now + 1_000,
            })
            .unwrap();
        let lost_event = a.peer_events().await.remove(0);
        assert_eq!(lost_event.kind, "peer_event");
        a.router
            .runtime_state
            .owned
            .record_woken_waits(&[waiting_task], &lost_event);
        let (_, _, row) = a
            .router
            .runtime_state
            .owned
            .latest_kernel_tool_row(&a.room, a.agent.id(), &format!("wait:{task}:"))
            .expect("closed wait row must exist");
        assert_eq!(row["woken_by"]["kind"], "machine_removed", "{row}");

        unlink(&[&a, &b]);
    });
}

#[test]
fn row_3025_deleted_agent_archived_room_local_room_end_vs_connection_loss() {
    run_peer_test("peer-row3025-cause-distinction", || async {
        // 1) Deleted agent on the other machine -> PeerSourceLost -> `source_lost` (NOT `connection_lost`).
        {
            let (a, b) = two_kernels(
                "peer-row3025-deleted-agent",
                AgentPermissionLevel::Yolo,
                AgentPermissionLevel::Yolo,
            );
            b.end_turn(false).await;
            let task = with_task(&a).await;
            let follow = a
                .subscribe(
                    &task,
                    serde_json::json!({"source_id": b.agent.id(), "room": b.room, "kernel": b.name}),
                )
                .await
                .expect("A follows B");
            let reg_id = follow["registration_id"].as_str().unwrap().to_string();
            let store = a.app.lock().await.durable_state_store();
            let now = crate::session::unix_epoch_ms();
            store
                .agent_lifecycle(Operation::Yield {
                    task: task.clone(),
                    prompt: a.prompt.clone(),
                    registrations: vec![reg_id],
                    cursor: 0,
                    deadline: Some(now + 60_000),
                    reason: "Waiting on helper".into(),
                    now,
                })
                .unwrap();
            a.end_turn(false).await;
            let waiting_task = store.agent_task(&task).unwrap().unwrap();
            a.router
                .runtime_state
                .owned
                .record_wait_started(&waiting_task);

            let destroy =
                crate::local::LocalDaemonRequest::DestroyAgent(crate::local::DestroyAgentRequest {
                    session_id: b.room.clone(),
                    agent_id: b.agent.id().into(),
                });
            b.as_owner("destroy-followed-3025", destroy).await;
            b.router
                .runtime_state
                .sweep_agent_lifecycle_for_test()
                .await
                .unwrap();
            let events = a.peer_events_after_delivery(1).await;
            assert_eq!(events[0].payload["event"], "source_lost", "{events:?}");
            a.router
                .runtime_state
                .owned
                .record_woken_waits(&[waiting_task], &events[0]);
            let (_, _, row) = a
                .router
                .runtime_state
                .owned
                .latest_kernel_tool_row(&a.room, a.agent.id(), &format!("wait:{task}:"))
                .expect("closed wait row must exist");
            assert_eq!(
                row["woken_by"]["kind"], "source_lost",
                "deleted remote agent must record source_lost, not connection_lost: {row}"
            );
            assert_eq!(row["woken_by"]["label"], "worker", "{row}");
            unlink(&[&a, &b]);
        }

        // 2) Archived Room on the other machine -> PeerSourceLost -> `source_lost` (NOT `connection_lost`).
        {
            let (a, b) = two_kernels(
                "peer-row3025-archived-room",
                AgentPermissionLevel::Yolo,
                AgentPermissionLevel::Yolo,
            );
            b.end_turn(false).await;
            let task = with_task(&a).await;
            let follow = a
                .subscribe(
                    &task,
                    serde_json::json!({"source_id": b.agent.id(), "room": b.room, "kernel": b.name}),
                )
                .await
                .expect("A follows B");
            let reg_id = follow["registration_id"].as_str().unwrap().to_string();
            let store = a.app.lock().await.durable_state_store();
            let now = crate::session::unix_epoch_ms();
            store
                .agent_lifecycle(Operation::Yield {
                    task: task.clone(),
                    prompt: a.prompt.clone(),
                    registrations: vec![reg_id],
                    cursor: 0,
                    deadline: Some(now + 60_000),
                    reason: "Waiting on helper".into(),
                    now,
                })
                .unwrap();
            a.end_turn(false).await;
            let waiting_task = store.agent_task(&task).unwrap().unwrap();
            a.router
                .runtime_state
                .owned
                .record_wait_started(&waiting_task);

            let archive =
                crate::local::LocalDaemonRequest::EndSession(crate::local::EndSessionRequest {
                    session_id: b.room.clone(),
                });
            let mut archive_cmd = crate::runtime::command::KernelCommand::from_local_request(
                "archive-followed-3025",
                None,
                None,
                &archive,
            );
            archive_cmd.caller = b
                .router
                .local_terminal_caller(
                    crate::runtime::command::KernelCommandSource::LocalIpc,
                    "audit",
                )
                .await;
            b.router
                .dispatch(archive_cmd, archive)
                .await
                .expect("archiving B's room should succeed");
            b.router
                .runtime_state
                .sweep_agent_lifecycle_for_test()
                .await
                .unwrap();
            let events = a.peer_events_after_delivery(1).await;
            assert_eq!(events[0].payload["event"], "source_lost", "{events:?}");
            a.router
                .runtime_state
                .owned
                .record_woken_waits(&[waiting_task], &events[0]);
            let (_, _, row) = a
                .router
                .runtime_state
                .owned
                .latest_kernel_tool_row(&a.room, a.agent.id(), &format!("wait:{task}:"))
                .expect("closed wait row must exist");
            assert_eq!(
                row["woken_by"]["kind"], "source_lost",
                "archived remote room must record source_lost, not connection_lost: {row}"
            );
            assert_eq!(row["woken_by"]["label"], "worker", "{row}");
            unlink(&[&a, &b]);
        }

        // 3) Ended Room on the same kernel (`AgentGone::RoomEnded` -> `source-lost-room-ended-*`)
        //    -> `source_lost` (NOT `connection_lost`), AND real connection loss -> `connection_lost`.
        {
            let (a, b) = two_kernels(
                "peer-row3025-local-end-and-conn-loss",
                AgentPermissionLevel::Yolo,
                AgentPermissionLevel::Yolo,
            );
            let task = with_task(&a).await;
            let store = a.app.lock().await.durable_state_store();
            let now = crate::session::unix_epoch_ms();
            let local_peer = "local-peer-agent";
            let local_reg = "reg-local-room-end";
            store
                .agent_lifecycle(Operation::Subscribe {
                    task: task.clone(),
                    prompt: a.prompt.clone(),
                    registration: crate::durable_state::agent_lifecycle::Registration {
                        id: local_reg.into(),
                        task_id: task.clone(),
                        source_id: local_peer.into(),
                        obligation_id: None,
                        source_cursor: 0,
                        live: true,
                        peer: true,
                    },
                })
                .unwrap();
            store
                .set_agent_registration_label(local_reg, "agent local-helper")
                .unwrap();
            store
                .agent_lifecycle(Operation::Yield {
                    task: task.clone(),
                    prompt: a.prompt.clone(),
                    registrations: vec![local_reg.into()],
                    cursor: 0,
                    deadline: Some(now + 60_000),
                    reason: "Waiting on local peer".into(),
                    now,
                })
                .unwrap();
            a.end_turn(false).await;
            let waiting_task = store.agent_task(&task).unwrap().unwrap();
            a.router
                .runtime_state
                .owned
                .record_wait_started(&waiting_task);

            a.router.runtime_state.owned.announce_agent_gone(
                &a.room,
                local_peer,
                crate::runtime::state::agent_gone_announcement::AgentGone::RoomEnded,
            );
            let local_event = a
                .peer_events()
                .await
                .into_iter()
                .find(|e| e.source_id == local_peer)
                .expect("local RoomEnded peer_event must be recorded");
            assert!(
                local_event
                    .occurrence_id
                    .starts_with("source-lost-room-ended-"),
                "{local_event:?}"
            );
            a.router
                .runtime_state
                .owned
                .record_woken_waits(std::slice::from_ref(&waiting_task), &local_event);
            let (_, _, row) = a
                .router
                .runtime_state
                .owned
                .latest_kernel_tool_row(&a.room, a.agent.id(), &format!("wait:{task}:"))
                .expect("closed wait row must exist");
            assert_eq!(
                row["woken_by"]["kind"], "source_lost",
                "same-kernel ended room must record source_lost, not connection_lost: {row}"
            );
            assert_eq!(row["woken_by"]["label"], "local-helper", "{row}");

            // Real connection loss (worker kernel offline / host field) -> `connection_lost`.
            let conn_run = waiting_task
                .provider_run_id
                .clone()
                .expect("waiting task has provider_run_id");
            let conn_task_id = "task-conn-loss";
            store
                .agent_lifecycle(Operation::Begin {
                    owner: OWNER.into(),
                    room: a.room.clone(),
                    agent: a.agent.id().into(),
                    prompt: conn_task_id.into(),
                    run: Some(conn_run.clone()),
                    now: now + 2_000,
                })
                .unwrap();
            let conn_reg = "reg-conn-loss";
            let conn_source = "remote-leased-source";
            store
                .agent_lifecycle(Operation::Subscribe {
                    task: conn_task_id.into(),
                    prompt: conn_task_id.into(),
                    registration: crate::durable_state::agent_lifecycle::Registration {
                        id: conn_reg.into(),
                        task_id: conn_task_id.into(),
                        source_id: conn_source.into(),
                        obligation_id: None,
                        source_cursor: 0,
                        live: true,
                        peer: false,
                    },
                })
                .unwrap();
            store
                .set_agent_registration_label(conn_reg, "agent worker-box")
                .unwrap();
            store
                .agent_lifecycle(Operation::Yield {
                    task: conn_task_id.into(),
                    prompt: conn_task_id.into(),
                    registrations: vec![conn_reg.into()],
                    cursor: 0,
                    deadline: Some(now + 62_000),
                    reason: "Waiting on remote worker".into(),
                    now: now + 2_001,
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::Settle {
                    room: a.room.clone(),
                    agent: a.agent.id().into(),
                    prompt: conn_task_id.into(),
                    run: conn_run,
                    has_answer: true,
                    cancelled: false,
                    now: now + 2_002,
                })
                .unwrap();
            let conn_waiting = store.agent_task(conn_task_id).unwrap().unwrap();
            a.router
                .runtime_state
                .owned
                .record_wait_started(&conn_waiting);
            store
                .agent_lifecycle(Operation::SourceOutcome {
                    public_answer: Some(serde_json::json!({
                        "host": "worker-box",
                        "outcome": {"reason": "worker kernel offline"},
                    })),
                    room: a.room.clone(),
                    source: conn_source.into(),
                    occurrence: "conn-loss-1".into(),
                    success: false,
                    now: now + 2_500,
                })
                .unwrap();
            let conn_event = store
                .agent_inbox(&a.room, a.agent.id(), 0)
                .unwrap()
                .into_iter()
                .find(|e| e.source_id == conn_source && e.kind == "source_lost")
                .expect("connection-loss source_lost event must be recorded");
            a.router
                .runtime_state
                .owned
                .record_woken_waits(&[conn_waiting], &conn_event);
            let (_, _, conn_row) = a
                .router
                .runtime_state
                .owned
                .latest_kernel_tool_row(&a.room, a.agent.id(), &format!("wait:{conn_task_id}:"))
                .expect("closed connection-loss wait row must exist");
            assert_eq!(
                conn_row["woken_by"]["kind"], "connection_lost",
                "real offline/disconnect loss must record connection_lost: {conn_row}"
            );
            assert_eq!(conn_row["woken_by"]["label"], "worker-box", "{conn_row}");
            unlink(&[&a, &b]);
        }
    });
}

#[test]
fn row_3025_ending_or_deleting_remote_room_notifies_peer_follower_immediately() {
    run_peer_test("peer-row3025-immediate-room-end", || async {
        // 1) Ending (archiving) a Room on another machine notifies cross-kernel followers
        //    immediately — without waiting for the 30-second periodic lifecycle sweep.
        {
            let (a, b) = two_kernels(
                "peer-row3025-immediate-end-session",
                AgentPermissionLevel::Yolo,
                AgentPermissionLevel::Yolo,
            );
            b.end_turn(false).await;
            let task = with_task(&a).await;
            let follow = a
                .subscribe(
                    &task,
                    serde_json::json!({"source_id": b.agent.id(), "room": b.room, "kernel": b.name}),
                )
                .await
                .expect("A follows B");
            let reg_id = follow["registration_id"].as_str().unwrap().to_string();
            let store = a.app.lock().await.durable_state_store();
            let now = crate::session::unix_epoch_ms();
            store
                .agent_lifecycle(Operation::Yield {
                    task: task.clone(),
                    prompt: a.prompt.clone(),
                    registrations: vec![reg_id],
                    cursor: 0,
                    deadline: Some(now + 60_000),
                    reason: "Waiting on helper".into(),
                    now,
                })
                .unwrap();
            a.end_turn(false).await;

            let end_req =
                crate::local::LocalDaemonRequest::EndSession(crate::local::EndSessionRequest {
                    session_id: b.room.clone(),
                });
            let mut end_cmd = crate::runtime::command::KernelCommand::from_local_request(
                "end-followed-room-immediate",
                None,
                None,
                &end_req,
            );
            end_cmd.caller = b
                .router
                .local_terminal_caller(
                    crate::runtime::command::KernelCommandSource::LocalIpc,
                    "audit",
                )
                .await;
            let started = std::time::Instant::now();
            b.router
                .dispatch(end_cmd, end_req)
                .await
                .expect("ending B's room should succeed");
            // Deliberately do NOT call `sweep_agent_lifecycle_for_test()`: delivery must happen
            // directly from `end_session_for`, well below the 30-second periodic sweep interval.
            let events = a.peer_events_after_delivery(1).await;
            let elapsed = started.elapsed();
            assert_eq!(
                events.len(),
                1,
                "ending remote Room must deliver source_lost immediately without periodic sweep (elapsed={elapsed:?}): {events:?}"
            );
            assert_eq!(events[0].payload["event"], "source_lost", "{events:?}");
            println!("row_3025 EndSession peer source_lost delivered in {elapsed:?}");
            assert!(
                elapsed < std::time::Duration::from_secs(5),
                "source_lost after EndSession must arrive immediately, not via 30s sweep: elapsed={elapsed:?}"
            );
            unlink(&[&a, &b]);
        }

        // 2) Deleting a Room on another machine also notifies cross-kernel followers immediately
        //    through the same shared path.
        {
            let (a, b) = two_kernels(
                "peer-row3025-immediate-delete-session",
                AgentPermissionLevel::Yolo,
                AgentPermissionLevel::Yolo,
            );
            b.end_turn(false).await;
            let task = with_task(&a).await;
            let follow = a
                .subscribe(
                    &task,
                    serde_json::json!({"source_id": b.agent.id(), "room": b.room, "kernel": b.name}),
                )
                .await
                .expect("A follows B");
            let reg_id = follow["registration_id"].as_str().unwrap().to_string();
            let store = a.app.lock().await.durable_state_store();
            let now = crate::session::unix_epoch_ms();
            store
                .agent_lifecycle(Operation::Yield {
                    task: task.clone(),
                    prompt: a.prompt.clone(),
                    registrations: vec![reg_id],
                    cursor: 0,
                    deadline: Some(now + 60_000),
                    reason: "Waiting on helper".into(),
                    now,
                })
                .unwrap();
            a.end_turn(false).await;

            let started = std::time::Instant::now();
            b.router
                .runtime_state
                .delete_session_id(&b.room)
                .await
                .expect("deleting B's room should succeed");
            let events = a.peer_events_after_delivery(1).await;
            let elapsed = started.elapsed();
            assert_eq!(
                events.len(),
                1,
                "deleting remote Room must deliver source_lost immediately without periodic sweep (elapsed={elapsed:?}): {events:?}"
            );
            assert_eq!(events[0].payload["event"], "source_lost", "{events:?}");
            println!("row_3025 DeleteSession peer source_lost delivered in {elapsed:?}");
            assert!(
                elapsed < std::time::Duration::from_secs(5),
                "source_lost after delete_session must arrive immediately: elapsed={elapsed:?}"
            );
            unlink(&[&a, &b]);
        }
    });
}

//! A machine acquisition costs money, so its card is a payment: the person alone answers it, whichever
//! agent asked, and no count of other pending decisions blocks it (row 2823).
use super::*;
use crate::local::{
    ControlPlaneRequest, JobMachineOffer, JobMachineRate, JobNeeds, KernelConnectionClass,
    LocalDaemonRequest, MachineAllocationCapability,
};
use crate::runtime::command::KernelCommand;
use std::time::Duration;

type Gate = tokio::task::JoinHandle<
    Result<crate::runtime::state::machine_acquisition::Approval, DaemonError>,
>;

/// `requester` asks for a job machine; returns the waiting call and the decision's id.
async fn acquire(t: &Tree, requester: &str) -> (Gate, String) {
    let request = ControlPlaneRequest::AcquireJob {
        capability_revision: "v1".into(),
        request_id: format!("request-{requester}"),
        job_ref: "job".into(),
        needs: JobNeeds::default(),
        timeout_s: 60,
    };
    let mut command = KernelCommand::from_local_request(
        "acquire-job",
        None,
        None,
        &LocalDaemonRequest::ControlPlane(request.clone()),
    );
    command.agent_id = Some(requester.into());
    command.session_id = Some(t.room.clone());
    command.caller.connection_class = Some(KernelConnectionClass::KernelAgent);
    let capability = MachineAllocationCapability {
        account_machines: None,
        account_spend: None,
        revision: "v1".into(),
        actions: vec!["acquire_job".into()],
        offer: None,
        offers: vec![],
        job_default_class_id: Some("build".into()),
        job_offers: vec![JobMachineOffer {
            class_id: "build".into(),
            vcpu: 4,
            usable_memory_mib: 7000,
            disk_gib: 40,
            rate_per_minute: JobMachineRate {
                amount_micros: 600,
                currency: "USD".into(),
            },
        }],
    };
    let runtime = t.runtime.clone();
    let gate = tokio::spawn(async move {
        runtime
            .approve_machine_acquisition(&command, &request, Some(&capability))
            .await
    });
    let id = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let card = t
                .session()
                .active_interactions()
                .iter()
                .find(|card| card.id().starts_with("machine-acquisition-"))
                .map(|card| card.id().to_owned());
            if let Some(id) = card {
                break id;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the acquisition raised no decision");
    (gate, id)
}

impl Tree {
    fn owner(&self) -> String {
        self.session().owner_user_id().to_owned()
    }

    async fn the_person_answers(&self, id: &str, choice: &str) {
        self.runtime
            .resolve_terminal_runtime_interaction(&self.room, id, choice, None, Some(&self.owner()))
            .await
            .unwrap();
    }

    /// `agent answer <id> approve --room <room>` as `agent`.
    fn is_refused_with_room(&self, agent: &str, id: &str) {
        for choice in ["approve", "deny"] {
            let refused = self
                .runtime
                .answer_owner_room_card(agent, &self.room, id, choice)
                .expect_err("only the person answers a machine acquisition")
                .to_string();
            assert!(
                refused.contains("owner-only"),
                "{agent} {choice}: {refused}"
            );
        }
    }
}

#[tokio::test]
async fn an_acquisition_goes_to_the_person_at_once_and_no_parent_answers_it() {
    let t = tree(
        "acquisition-parent",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let (gate, id) = acquire(&t, &t.c).await;
    let listed = t.runtime.list_owner_interactions(&t.owner());
    let card = listed
        .iter()
        .find(|card| card.interaction_id == id)
        .expect("the person's list has the card at once, no parent holds it back");
    assert_eq!(card.person_only.as_deref(), Some("it approves a payment"));
    for agent in [&t.g, &t.p, &t.c] {
        assert!(
            t.decision_events(agent).is_empty(),
            "{agent} was offered a payment to decide"
        );
        for choice in ["approve", "deny"] {
            assert_eq!(
                t.runtime
                    .answer_child_decision(&t.room, agent, &id, choice)
                    .await
                    .unwrap(),
                ChildDecisionStatus::NotHolder,
                "{agent} {choice}"
            );
        }
        t.is_refused_with_room(agent, &id);
    }
    assert!(!gate.is_finished(), "the acquire went on before any OK");
    t.the_person_answers(&id, "approve").await;
    let approval = tokio::time::timeout(Duration::from_secs(5), gate)
        .await
        .expect("the acquire kept waiting after the person answered")
        .unwrap()
        .unwrap();
    assert!(matches!(
        approval,
        crate::runtime::state::machine_acquisition::Approval::Owner
    ));
}

#[tokio::test]
async fn no_agent_of_another_room_approves_an_acquisition() {
    let t = tree(
        "acquisition-cross-room",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    // Two more Rooms of the same owner: the agent of the first is on its own, the agent of the
    // second was spawned by the requester `p`.
    let (alone, below, _worktrees) = {
        let mut app = t.app.lock().await;
        let mut ids = Vec::new();
        let mut worktrees = Vec::new();
        for (label, parent) in [
            ("acquisition-cross-room-b", None),
            ("acquisition-cross-room-c", Some(&t.p)),
        ] {
            let worktree = crate::test_support::TestWorktree::new(label);
            let (room, agent) = crate::app::KernelSessionService::new(&mut app)
                .create_session(worktree.session_request())
                .unwrap();
            crate::test_support::admit_room_test_turn(&mut app, room.id(), agent.id());
            if let Some(parent) = parent {
                app.agents()
                    .set_parent_agent(agent.id(), Some(crate::agent::AgentRef::local(parent)))
                    .unwrap();
            }
            app.agents()
                .update_agent_config(
                    agent.id(),
                    None,
                    Some(Some(AgentPermissionLevel::Yolo)),
                    None,
                    None,
                )
                .unwrap();
            ids.push(agent.id().to_owned());
            worktrees.push(worktree);
        }
        (ids[0].clone(), ids[1].clone(), worktrees)
    };
    let (gate, id) = acquire(&t, &t.p).await;
    for agent in [&alone, &below] {
        t.is_refused_with_room(agent, &id);
    }
    assert!(!gate.is_finished(), "an agent let the acquisition go on");
    t.the_person_answers(&id, "deny").await;
    let denied = tokio::time::timeout(Duration::from_secs(5), gate)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err()
        .to_string();
    assert!(denied.contains("denied"), "{denied}");
}

/// The kernel request path: an accepted outside agent, an agent of the owner driving the Room, and
/// both of them and the Assistant from another machine of the owner.
#[tokio::test]
async fn no_kernel_request_of_an_agent_approves_an_acquisition() {
    let t = tree(
        "acquisition-request",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let (gate, id) = acquire(&t, &t.c).await;
    let run = t
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&t.room, &t.g)
        .unwrap();
    let accepted = t.runtime.insert_access_grant_for_test(&t.room);
    for choice in ["approve", "deny"] {
        let answer = LocalDaemonRequest::RespondToInteraction(
            serde_json::from_value(serde_json::json!({
                "session_id": t.room, "interaction_id": id, "choice_id": choice
            }))
            .unwrap(),
        );
        for grant in [&accepted, &format!("reach:{}", run.id())] {
            let refused = t
                .runtime
                .authorize_external_request(grant, &answer)
                .expect_err("only the person answers a machine acquisition")
                .to_string();
            assert!(
                refused.contains("The person keeps this card"),
                "{grant} {choice}: {refused}"
            );
        }
        for (grant, assistant) in [
            ("grant-there", false),
            ("reach:run", false),
            ("reach:run", true),
        ] {
            let sender = crate::local::OnBehalfOf {
                grant_id: grant.into(),
                assistant,
                ..crate::local::test_support::outside_agent_there(Some(true))
            };
            assert!(
                t.runtime
                    .authorize_on_behalf_of_request(&sender, &answer)
                    .is_err(),
                "from another machine: {grant}, Assistant {assistant}, {choice}"
            );
        }
    }
    assert!(!gate.is_finished(), "an agent let the acquisition go on");
    t.the_person_answers(&id, "approve").await;
    tokio::time::timeout(Duration::from_secs(5), gate)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn many_pending_decisions_do_not_block_an_acquisition() {
    let t = tree(
        "acquisition-many",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let owner = t.session().owner_user_id().to_owned();
    let mut pending = Vec::new();
    for index in 0..40 {
        let id = format!("pending-{index}");
        pending.push(
            t.runtime
                .create_kernel_operation_interaction(
                    crate::runtime::state::InteractionSurface::named("card_action"),
                    &t.room,
                    &owner,
                    RuntimeInteraction::for_kernel_operation(
                        &id,
                        &id,
                        "Pending",
                        "Waiting for an answer",
                        vec![RuntimeInteractionChoice::new(
                            "cancel", "Cancel", "cancel", None,
                        )],
                    )
                    .with_timeout_sec(900),
                )
                .await
                .unwrap(),
        );
    }
    let (gate, id) = acquire(&t, &t.c).await;
    t.the_person_answers(&id, "approve").await;
    tokio::time::timeout(Duration::from_secs(5), gate)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop(pending);
}

#[tokio::test]
async fn a_retry_with_the_same_request_id_after_a_timeout_asks_the_person_with_a_fresh_card() {
    let t = tree(
        "acquisition-retry",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let (first_gate, first_id) = acquire(&t, &t.c).await;
    t.runtime
        .timeout_runtime_interaction(&t.room, &first_id)
        .await
        .unwrap();
    let first_err = tokio::time::timeout(Duration::from_secs(5), first_gate)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err()
        .to_string();
    assert!(first_err.contains("nobody answered"), "{first_err}");

    let (second_gate, second_id) = acquire(&t, &t.c).await;
    assert_ne!(
        second_id, first_id,
        "a retry after a timeout must raise a fresh card, or clients take it for the closed one"
    );
    assert!(
        t.decision_events(&t.p).is_empty(),
        "the parent was offered a payment to decide"
    );
    t.the_person_answers(&second_id, "approve").await;
    tokio::time::timeout(Duration::from_secs(5), second_gate)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

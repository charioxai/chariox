// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! An installed kernel of v0.1.1 or v0.1.2 sends and takes exactly 481 in every message between agents of
//! two kernels. The number is written out here: these tests must not follow a constant.
use super::offline::every_peer_request;
use super::*;

const INSTALLED: u64 = 481;

fn at(request: &RelayPeerRequest, number: u64) -> RelayPeerRequest {
    let mut wire = serde_json::to_value(request).unwrap();
    assert!(wire["protocol_version"].is_u64(), "{wire}");
    wire["protocol_version"] = number.into();
    serde_json::from_value(wire).unwrap()
}

/// Links `kernel` the way an installed one behaves: it refuses a message at any other number and
/// cannot read an answer at any other number. Returns the kinds it took.
fn link_installed(kernel: &Kernel) -> Arc<std::sync::Mutex<Vec<String>>> {
    let taken = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (router, kinds) = (kernel.router.clone(), taken.clone());
    peer_agent_link_for_tests::register(
        &kernel.id,
        &kernel.name,
        Arc::new(
            move |from: String, owner: String, request: RelayPeerRequest| {
                let (router, kinds) = (router.clone(), kinds.clone());
                Box::pin(async move {
                    let wire = serde_json::to_value(&request).unwrap();
                    if wire["protocol_version"] != INSTALLED {
                        return Err(crate::durable_state::agent_lifecycle::error(
                            "peer agent protocol version mismatch",
                        ));
                    }
                    let answer = router.relay_peer_agent(&from, &owner, request).await?;
                    let read = serde_json::to_value(&answer).unwrap();
                    assert_eq!(read["protocol_version"], INSTALLED, "{read}");
                    kinds
                        .lock()
                        .unwrap()
                        .push(wire["kind"].as_str().unwrap().to_owned());
                    Ok(answer)
                })
            },
        ),
    );
    taken
}

#[test]
fn every_message_of_an_installed_kernel_is_taken_and_any_other_number_is_refused_clearly() {
    run_peer_test("peer-installed-inbound", || async {
        let (a, b) = two_kernels(
            "peer-installed-inbound",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        for request in every_peer_request(&a, &b) {
            let kind = serde_json::to_value(&request).unwrap()["kind"].clone();
            for number in [INSTALLED - 1, INSTALLED + 1] {
                let refused = b
                    .router
                    .relay_peer_agent(&a.id, OWNER, at(&request, number))
                    .await
                    .expect_err("another number is refused")
                    .to_string();
                assert!(
                    refused.contains("update Chariox on the older machine"),
                    "{kind} at {number}: {refused}"
                );
            }
            match b
                .router
                .relay_peer_agent(&a.id, OWNER, at(&request, INSTALLED))
                .await
            {
                Ok(answer) => assert_eq!(
                    serde_json::to_value(&answer).unwrap()["protocol_version"],
                    INSTALLED,
                    "{kind}: {answer:?}"
                ),
                Err(error) => assert!(
                    !error.to_string().contains("version mismatch"),
                    "{kind}: {error}"
                ),
            }
        }
        unlink(&[&a, &b]);
    });
}

#[test]
fn an_agent_here_messages_and_follows_an_agent_on_an_installed_kernel() {
    run_peer_test("peer-installed-outbound", || async {
        let (a, b) = two_kernels(
            "peer-installed-outbound",
            AgentPermissionLevel::Yolo,
            AgentPermissionLevel::Yolo,
        );
        let (by_a, by_b) = (link_installed(&a), link_installed(&b));
        let task = with_task(&a).await;
        a.subscribe(
            &task,
            serde_json::json!({"source_id": "worker", "room": b.room, "kernel": b.name}),
        )
        .await
        .expect("A follows a peer on an installed kernel");
        b.end_turn(false).await;
        assert_eq!(a.peer_events_after_delivery(1).await.len(), 1);
        assert!(b.outbox_drained().await, "the notice was taken");
        assert_eq!(*by_a.lock().unwrap(), ["deliver_peer_agent_outcome"]);
        a.send(serde_json::json!({
            "agent": "worker",
            "room": b.room,
            "kernel": b.name,
            "message": "parser.rs is mine for the next hour",
            "idempotency_key": "message-1",
        }))
        .await
        .expect("a message reaches a peer on an installed kernel");
        assert_eq!(
            *by_b.lock().unwrap(),
            ["subscribe_peer_agent", "peer_agent_message"]
        );
        unlink(&[&a, &b]);
    });
}

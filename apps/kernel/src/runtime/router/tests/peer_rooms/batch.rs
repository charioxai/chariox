//! Row 374: multi-recipient and scoped agent messaging (`agents`, `scope: "descendants" | "room"`,
//! and Room commands `agent message` / `agent steer` with `--to`, `--descendants`, `--all-room`).
use super::*;

struct FleetFixture {
    rooms: Rooms,
    child: crate::agent::AgentInstance,
    grandchild: crate::agent::AgentInstance,
    sibling: crate::agent::AgentInstance,
    yolo_peer: crate::agent::AgentInstance,
    archived_child: crate::agent::AgentInstance,
    guest: crate::agent::AgentInstance,
    guest_token: String,
    guest_prompt: String,
}

impl FleetFixture {
    async fn new(sender_level: AgentPermissionLevel) -> Self {
        let rooms = Rooms::new(sender_level, AgentPermissionLevel::Yolo);
        let (
            child,
            grandchild,
            sibling,
            yolo_peer,
            archived_child,
            guest,
            guest_token,
            guest_prompt,
        ) = {
            let mut app = rooms.app.lock().await;
            let child = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(&rooms.home, "dev-stub")
                        .with_alias("child")
                        .with_parent_agent_id(rooms.sender.id())
                        .with_permission_level_override(AgentPermissionLevel::Required),
                )
                .expect("child should spawn");
            running_turn(&mut app, &rooms.home, child.id());
            let grandchild = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(&rooms.home, "dev-stub")
                        .with_alias("grandchild")
                        .with_parent_agent_id(child.id())
                        .with_permission_level_override(AgentPermissionLevel::Required),
                )
                .expect("grandchild should spawn");
            let sibling = spawn_with_level(
                &mut app,
                &rooms.home,
                "sibling",
                AgentPermissionLevel::Required,
            );
            let yolo_peer = spawn_with_level(
                &mut app,
                &rooms.home,
                "yolo-peer",
                AgentPermissionLevel::Yolo,
            );
            let archived_child = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(&rooms.home, "dev-stub")
                        .with_alias("archived-child")
                        .with_parent_agent_id(rooms.sender.id())
                        .with_permission_level_override(AgentPermissionLevel::Required),
                )
                .expect("archived child should spawn");
            let guest = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(&rooms.home, "dev-stub")
                        .with_alias("guest-agent")
                        .with_owner_user_id("guest-user")
                        .with_permission_level_override(AgentPermissionLevel::Required),
                )
                .expect("guest agent should spawn");
            // Keep recipients on active turns so non-urgent sends queue cleanly instead of
            // auto-starting stranded idle turns.
            running_turn(&mut app, &rooms.home, grandchild.id());
            running_turn(&mut app, &rooms.home, sibling.id());
            running_turn(&mut app, &rooms.home, yolo_peer.id());
            let (guest_token, guest_prompt) = running_turn(&mut app, &rooms.home, guest.id());
            (
                child,
                grandchild,
                sibling,
                yolo_peer,
                archived_child,
                guest,
                guest_token,
                guest_prompt,
            )
        };
        rooms
            .router
            .runtime_state
            .set_agent_archived_without_cleanup_for_test(archived_child.id(), true);
        Self {
            rooms,
            child,
            grandchild,
            sibling,
            yolo_peer,
            archived_child,
            guest,
            guest_token,
            guest_prompt,
        }
    }

    async fn send_raw(
        &self,
        token: &str,
        prompt_id: &str,
        mut args: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        args["origin_prompt_id"] = prompt_id.into();
        self.rooms
            .router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                args,
            )
            .await
    }
}

#[test]
fn row_374_batch_named_list_dedupes_and_reports_every_recipient() {
    run_peer_test("row-374-batch-named-list", || async {
        let fleet = FleetFixture::new(AgentPermissionLevel::Yolo).await;
        let payload = fleet
            .rooms
            .send(serde_json::json!({
                "agents": ["child", "@grandchild", "child", fleet.child.id()],
                "message": "Apply fleet rule 1"
            }))
            .await
            .expect("batch named-list send should succeed");
        assert_eq!(payload["status"], "ok", "{payload}");
        assert_eq!(payload["recipient_count"], 2, "{payload}");
        assert_eq!(payload["delivered_count"], 2, "{payload}");
        assert_eq!(payload["failed_count"], 0, "{payload}");
        let recipients = payload["recipients"].as_array().expect("recipients array");
        assert_eq!(recipients.len(), 2, "{payload}");
        let ids: Vec<&str> = recipients
            .iter()
            .map(|entry| entry["agent_id"].as_str().expect("agent_id"))
            .collect();
        assert_eq!(ids, vec![fleet.child.id(), fleet.grandchild.id()]);
        for entry in recipients {
            assert_eq!(entry["ok"], true, "{entry}");
            assert_eq!(entry["status"], "queued", "{entry}");
            assert!(entry["sequence"].as_u64().is_some(), "{entry}");
            assert!(entry["message_id"].as_str().is_some(), "{entry}");
        }
        assert_eq!(
            fleet
                .rooms
                .inbox(&fleet.rooms.home, fleet.child.id())
                .await
                .len(),
            1
        );
        assert_eq!(
            fleet
                .rooms
                .inbox(&fleet.rooms.home, fleet.grandchild.id())
                .await
                .len(),
            1
        );
        assert!(fleet
            .rooms
            .inbox(&fleet.rooms.home, fleet.sibling.id())
            .await
            .is_empty());
    });
}

#[test]
fn row_374_batch_partial_failure_keeps_steer_authority_self_and_archived_refusals() {
    run_peer_test("row-374-batch-partial-authority", || async {
        let fleet = FleetFixture::new(AgentPermissionLevel::Required).await;
        let result = fleet
            .send_raw(
                &fleet.rooms.sender_token,
                &fleet.rooms.sender_prompt,
                serde_json::json!({
                    "agents": ["sibling", "yolo-peer", "nobody", "@sender", "archived-child"],
                    "message": "Urgent fleet redirect",
                    "urgent": true
                }),
            )
            .await
            .expect("partial batch should return structured result");
        assert!(result.ok, "{:?}", result.payload);
        assert_eq!(result.payload["status"], "partial", "{:?}", result.payload);
        assert_eq!(result.payload["recipient_count"], 5, "{:?}", result.payload);
        assert_eq!(result.payload["delivered_count"], 1, "{:?}", result.payload);
        assert_eq!(result.payload["failed_count"], 4, "{:?}", result.payload);
        let recipients = result.payload["recipients"]
            .as_array()
            .expect("recipients array");
        assert_eq!(recipients[0]["agent_id"], fleet.sibling.id());
        assert_eq!(recipients[0]["ok"], true);
        assert_eq!(recipients[1]["agent_id"], fleet.yolo_peer.id());
        assert_eq!(recipients[1]["ok"], false);
        assert_eq!(recipients[1]["status"], "refused");
        assert!(
            recipients[1]["error"]
                .as_str()
                .unwrap_or_default()
                .contains("more authority"),
            "{}",
            recipients[1]
        );
        assert_eq!(recipients[2]["target"], "nobody");
        assert_eq!(recipients[2]["ok"], false);
        assert_eq!(recipients[2]["status"], "refused");
        assert_eq!(recipients[3]["agent_id"], fleet.rooms.sender.id());
        assert_eq!(recipients[3]["ok"], false);
        assert_eq!(recipients[3]["status"], "refused");
        assert_eq!(recipients[4]["ok"], false);
        assert_eq!(recipients[4]["status"], "refused");
        assert_eq!(
            fleet
                .rooms
                .inbox(&fleet.rooms.home, fleet.sibling.id())
                .await
                .len(),
            1
        );
        assert!(fleet
            .rooms
            .inbox(&fleet.rooms.home, fleet.yolo_peer.id())
            .await
            .is_empty());
        assert!(fleet
            .rooms
            .inbox(&fleet.rooms.home, fleet.archived_child.id())
            .await
            .is_empty());
    });
}

#[test]
fn row_374_scope_descendants_excludes_self_sibling_and_archived() {
    run_peer_test("row-374-scope-descendants", || async {
        let fleet = FleetFixture::new(AgentPermissionLevel::Yolo).await;
        let payload = fleet
            .rooms
            .send(serde_json::json!({
                "scope": "descendants",
                "message": "Descendants rule"
            }))
            .await
            .expect("descendants send should succeed");
        assert_eq!(payload["status"], "ok", "{payload}");
        assert_eq!(payload["scope"], "descendants", "{payload}");
        assert_eq!(payload["recipient_count"], 2, "{payload}");
        assert_eq!(payload["delivered_count"], 2, "{payload}");
        assert_eq!(payload["failed_count"], 0, "{payload}");
        let ids: Vec<&str> = payload["recipients"]
            .as_array()
            .expect("recipients")
            .iter()
            .map(|entry| entry["agent_id"].as_str().expect("agent_id"))
            .collect();
        assert_eq!(ids, vec![fleet.child.id(), fleet.grandchild.id()]);
        assert!(fleet
            .rooms
            .inbox(&fleet.rooms.home, fleet.rooms.sender.id())
            .await
            .is_empty());
        assert!(fleet
            .rooms
            .inbox(&fleet.rooms.home, fleet.sibling.id())
            .await
            .is_empty());
        assert!(fleet
            .rooms
            .inbox(&fleet.rooms.home, fleet.archived_child.id())
            .await
            .is_empty());
    });
}

#[test]
fn row_374_scope_room_delivers_to_all_other_active_agents_and_enforces_steer_authority() {
    run_peer_test("row-374-scope-room", || async {
        let fleet = FleetFixture::new(AgentPermissionLevel::Required).await;
        let queued = fleet
            .rooms
            .send(serde_json::json!({
                "scope": "room",
                "message": "Room announcement"
            }))
            .await
            .expect("room non-urgent send should succeed");
        assert_eq!(queued["status"], "ok", "{queued}");
        assert_eq!(queued["scope"], "room", "{queued}");
        let queued_ids: std::collections::BTreeSet<&str> = queued["recipients"]
            .as_array()
            .expect("recipients")
            .iter()
            .map(|entry| entry["agent_id"].as_str().expect("agent_id"))
            .collect();
        assert!(queued_ids.contains(fleet.child.id()));
        assert!(queued_ids.contains(fleet.grandchild.id()));
        assert!(queued_ids.contains(fleet.sibling.id()));
        assert!(queued_ids.contains(fleet.yolo_peer.id()));
        assert!(queued_ids.contains(fleet.guest.id()));
        assert!(!queued_ids.contains(fleet.rooms.sender.id()));
        assert!(!queued_ids.contains(fleet.archived_child.id()));

        let steered = fleet
            .send_raw(
                &fleet.rooms.sender_token,
                &fleet.rooms.sender_prompt,
                serde_json::json!({
                    "scope": "room",
                    "message": "Room urgent steer",
                    "urgent": true
                }),
            )
            .await
            .expect("room urgent send should return partial result");
        assert!(steered.ok, "{:?}", steered.payload);
        assert_eq!(
            steered.payload["status"], "partial",
            "{:?}",
            steered.payload
        );
        let yolo_entry = steered.payload["recipients"]
            .as_array()
            .expect("recipients")
            .iter()
            .find(|entry| entry["agent_id"] == fleet.yolo_peer.id())
            .expect("yolo peer listed");
        assert_eq!(yolo_entry["ok"], false, "{yolo_entry}");
        assert_eq!(yolo_entry["status"], "refused", "{yolo_entry}");
    });
}

#[test]
fn row_374_room_commands_support_to_descendants_and_all_room() {
    run_peer_test("row-374-room-commands", || async {
        let fleet = FleetFixture::new(AgentPermissionLevel::Yolo).await;
        let to_result = fleet
            .rooms
            .room_command(
                &fleet.rooms.sender_token,
                "agent message --to child,sibling \"Batch via room command\"".into(),
            )
            .await;
        assert!(to_result.ok, "{:?}", to_result.payload);
        assert_eq!(to_result.payload["response"]["delivered_count"], 2);
        assert_eq!(
            fleet
                .rooms
                .inbox(&fleet.rooms.home, fleet.child.id())
                .await
                .len(),
            1
        );
        assert_eq!(
            fleet
                .rooms
                .inbox(&fleet.rooms.home, fleet.sibling.id())
                .await
                .len(),
            1
        );

        let desc_result = fleet
            .rooms
            .room_command(
                &fleet.rooms.sender_token,
                "agent steer --descendants \"Urgent to descendants\"".into(),
            )
            .await;
        assert!(desc_result.ok, "{:?}", desc_result.payload);
        assert_eq!(desc_result.payload["response"]["scope"], "descendants");
        assert_eq!(desc_result.payload["response"]["delivered_count"], 2);

        let all_room = fleet
            .rooms
            .room_command(
                &fleet.rooms.sender_token,
                "agent message --all-room \"Broadcast to room\"".into(),
            )
            .await;
        assert!(all_room.ok, "{:?}", all_room.payload);
        assert_eq!(all_room.payload["response"]["scope"], "room");
        assert!(
            all_room.payload["response"]["delivered_count"]
                .as_u64()
                .unwrap_or(0)
                >= 4
        );
    });
}

#[test]
fn row_374_guest_isolation_cap_validation_and_idempotency() {
    run_peer_test("row-374-guardrails", || async {
        let fleet = FleetFixture::new(AgentPermissionLevel::Yolo).await;
        // Guest cannot target another room with scope: "room".
        let guest_cross_room = fleet
            .send_raw(
                &fleet.guest_token,
                &fleet.guest_prompt,
                serde_json::json!({
                    "scope": "room",
                    "room": fleet.rooms.peer_room,
                    "message": "cross-room probe"
                }),
            )
            .await;
        assert!(
            guest_cross_room.is_err() || !guest_cross_room.as_ref().unwrap().ok,
            "guest cross-room scope must be refused: {guest_cross_room:?}"
        );

        // Exceeding recipient cap is refused.
        let too_many: Vec<String> = (0..65).map(|i| format!("worker-{i}")).collect();
        let cap_refused = fleet
            .send_raw(
                &fleet.rooms.sender_token,
                &fleet.rooms.sender_prompt,
                serde_json::json!({
                    "agents": too_many,
                    "message": "too many"
                }),
            )
            .await;
        assert!(
            cap_refused.is_err() || !cap_refused.as_ref().unwrap().ok,
            "exceeding recipient cap must be refused: {cap_refused:?}"
        );

        // Conflicting target selectors and empty list are refused.
        for bad in [
            serde_json::json!({"agent": "child", "agents": ["sibling"], "message": "conflict"}),
            serde_json::json!({"agents": [], "message": "empty"}),
            serde_json::json!({"message": "missing target"}),
        ] {
            let res = fleet
                .send_raw(&fleet.rooms.sender_token, &fleet.rooms.sender_prompt, bad)
                .await;
            assert!(res.is_err() || !res.as_ref().unwrap().ok, "{res:?}");
        }

        // Batch idempotency replays cleanly without double-delivering.
        let first = fleet
            .rooms
            .send(serde_json::json!({
                "agents": ["child", "grandchild"],
                "message": "Idempotent rule",
                "idempotency_key": "fleet-rule-42"
            }))
            .await
            .expect("first idempotent batch");
        let second = fleet
            .rooms
            .send(serde_json::json!({
                "agents": ["child", "grandchild"],
                "message": "Idempotent rule",
                "idempotency_key": "fleet-rule-42"
            }))
            .await
            .expect("second idempotent batch");
        assert_eq!(
            first["recipients"][0]["sequence"],
            second["recipients"][0]["sequence"]
        );
        assert_eq!(
            first["recipients"][1]["sequence"],
            second["recipients"][1]["sequence"]
        );
        assert_eq!(
            fleet
                .rooms
                .inbox(&fleet.rooms.home, fleet.child.id())
                .await
                .len(),
            1
        );
        assert_eq!(
            fleet
                .rooms
                .inbox(&fleet.rooms.home, fleet.grandchild.id())
                .await
                .len(),
            1
        );
    });
}

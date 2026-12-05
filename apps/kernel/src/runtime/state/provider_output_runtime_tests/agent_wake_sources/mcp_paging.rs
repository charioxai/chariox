use super::*;
use serde_json::{json, Value};

const AGENTS: &str = "chariox.list_session_agents";

async fn auth(f: &Fixture) -> String {
    f.app
        .lock()
        .await
        .providers
        .get_run(&f.run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_string()
}

fn mcp_payload(result: crate::transport::runtime_tools::RuntimeToolResult) -> Value {
    mcp_page(result).0
}

/// The page and the size of the text the agent receives.
fn mcp_page(result: crate::transport::runtime_tools::RuntimeToolResult) -> (Value, usize) {
    assert!(result.ok, "{}", result.payload);
    let (content, _) = crate::transport::mcp_server::runtime_tool_content_for_test(result.payload);
    let text = content[0]["text"].as_str().unwrap();
    assert!(
        text.len() < 64 * 1024 && !text.contains("Result exceeded the 64 KiB MCP text limit"),
        "MCP must return a complete page"
    );
    (serde_json::from_str(text).unwrap(), text.len())
}

#[tokio::test]
async fn mcp_paging_keeps_room_agents_and_task_history_reachable() {
    let f = fixture("paging-agents", true).await;
    let primary = f.begin(&f.prompt_id);
    let token = auth(&f).await;
    let mut agents = vec![f.agent.clone()];
    let now = crate::session::unix_epoch_ms();
    for i in 1..70 {
        let mut app = f.app.lock().await;
        let peer = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(f.room.as_str(), "dev-stub")
                    .with_alias(format!("peer-{i}")),
            )
            .unwrap();
        let id = peer.id().to_string();
        drop(app);
        for run in 0..3 {
            let prompt = format!("past-task-{i}-{run}");
            let run = format!("past-run-{i}-{run}");
            f.store()
                .agent_lifecycle(Operation::Begin {
                    owner: "local".into(),
                    room: f.room.clone(),
                    agent: id.clone(),
                    prompt: prompt.clone(),
                    run: Some(run.clone()),
                    now,
                })
                .unwrap();
            f.store()
                .agent_lifecycle(Operation::Settle {
                    room: f.room.clone(),
                    agent: id.clone(),
                    prompt,
                    run,
                    has_answer: true,
                    cancelled: false,
                    now,
                })
                .unwrap();
        }
        agents.push(id);
    }

    let page = |arguments| async {
        let (page, bytes) = mcp_page(
            f.runtime
                .dispatch_authenticated_runtime_tool_call(&token, AGENTS, arguments)
                .await
                .unwrap(),
        );
        assert!(bytes < 16 * 1024, "page of {bytes} bytes");
        page
    };

    let first = page(json!({})).await;
    assert_eq!(first["agent_work"].as_array().unwrap().len(), 1);
    assert_eq!(first["agent_work"][0]["work_id"], primary.task_id);
    let mut roster = Vec::new();
    let mut current = first;
    loop {
        let rows = current["agents"].as_array().unwrap();
        assert!(!rows.is_empty());
        for row in rows {
            let mut fields: Vec<_> = row
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .filter(|field| *field != "liveness")
                .collect();
            fields.sort_unstable();
            // The row's `liveness` is only the two readings of a quiet agent, never the wait.
            for field in row["liveness"]
                .as_object()
                .into_iter()
                .flat_map(|l| l.keys())
            {
                assert!(
                    ["last_activity_at_ms", "stalled"].contains(&field.as_str()),
                    "{field} in the row liveness"
                );
            }
            assert_eq!(
                fields,
                [
                    "alias",
                    "execution_mode",
                    "has_active_prompt",
                    "id",
                    "model",
                    "parent_agent_id",
                    "permission_level",
                    "provider",
                    "queued_prompt_count",
                    "state",
                    "waiting_on"
                ]
            );
            roster.push(row["id"].as_str().unwrap().to_string());
        }
        assert!(roster.len() <= 70, "cursor advanced");
        let cursor = &current["next_agents_cursor"];
        if cursor.is_null() {
            break;
        }
        current = page(json!({"agents_cursor": cursor})).await;
    }
    let created = f.runtime.session_agents(&f.room);
    let newest = created
        .iter()
        .max_by_key(|a| (a.created_at_ms(), a.id()))
        .unwrap();
    let oldest = created
        .iter()
        .min_by_key(|a| (a.created_at_ms(), a.id()))
        .unwrap();
    assert_eq!(roster.first().map(String::as_str), Some(newest.id()));
    assert_eq!(roster.last().map(String::as_str), Some(oldest.id()));
    roster.sort();
    agents.sort();
    assert_eq!(roster, agents);

    // The listing is compact; one agent's full detail stays a lookup away.
    let detail = mcp_payload(
        f.runtime
            .dispatch_authenticated_runtime_tool_call(
                &token,
                crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL,
                json!({"agent": "@peer-7"}),
            )
            .await
            .unwrap(),
    );
    let detail = detail["agent"].as_object().unwrap();
    for field in [
        "agent_ref",
        "address",
        "account_profile",
        "extensions",
        "location",
        "liveness",
        "execution_mode",
        "permission_level",
        "failure",
    ] {
        assert!(
            detail.contains_key(field),
            "{field} missing from the detail"
        );
    }

    let mut args = json!({"include_history": true});
    let mut tasks = Vec::new();
    loop {
        let current = page(args).await;
        let rows = current["agent_work"].as_array().unwrap();
        assert!(!rows.is_empty());
        tasks.extend(
            rows.iter()
                .map(|row| row["work_id"].as_str().unwrap().to_string()),
        );
        assert!(tasks.len() <= 208, "cursor advanced");
        let cursor = &current["next_work_cursor"];
        if cursor.is_null() {
            break;
        }
        args = json!({"include_history": true, "work_cursor": cursor});
    }
    assert_eq!(tasks.first().unwrap(), "past-task-69-2");
    assert_eq!(tasks.last().unwrap(), &primary.task_id);
    assert_eq!(tasks.len(), 208);
}

#[tokio::test]
async fn mcp_paging_inbox_only_marks_events_it_can_return() {
    let f = fixture("paging-inbox", true).await;
    let task = f.begin(&f.prompt_id);
    let token = auth(&f).await;
    f.arm(&task, "large-events").unwrap();
    for i in 0..6 {
        f.store()
            .agent_lifecycle(Operation::WakeOccurred {
                id: "large-events".into(),
                occurrence: format!("test-event-{i}"),
                kind: "test-event".into(),
                payload: json!({"text": "x".repeat(14 * 1024)}),
                summary: None,
                end: None,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
    }
    let first = mcp_payload(
        call(
            &f,
            &token,
            "chariox.events.inbox",
            &task,
            json!({"limit": 64}),
        )
        .await
        .unwrap(),
    );
    let rows = first["events"].as_array().unwrap();
    assert!(!rows.is_empty() && rows.len() < 6);
    assert_eq!(first["more"], true);
    let unread = f
        .store()
        .agent_unread_inbox(&f.room, &f.agent, 0, u64::MAX >> 1, None)
        .unwrap();
    assert_eq!(unread.len(), 6 - rows.len());
    let second = mcp_payload(
        call(
            &f,
            &token,
            "chariox.events.inbox",
            &task,
            json!({"after": first["next_after"]}),
        )
        .await
        .unwrap(),
    );
    assert_eq!(second["events"].as_array().unwrap().len(), unread.len());
    assert_eq!(second["more"], false);
}

#[tokio::test]
async fn mcp_paging_subscriptions_puts_live_registrations_ahead_of_history() {
    let f = fixture("paging-subscriptions", true).await;
    let task = f.begin(&f.prompt_id);
    let token = auth(&f).await;
    let start = crate::session::unix_epoch_ms();
    for i in 0..240 {
        let id = format!("test-cancelled-registration-{i:04}");
        let mut wake = f.wake(&task, &id);
        wake.kind = "timer".into();
        wake.state = "scheduled".into();
        wake.created_at_ms = start;
        wake.next_due_ms = Some(start + 60_000);
        f.store()
            .agent_lifecycle(Operation::ArmWake {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                wake: Box::new(wake),
            })
            .unwrap();
        f.store()
            .agent_lifecycle(Operation::CancelWake {
                id,
                task: task.task_id.clone(),
                prompt: Some(task.prompt_id.clone()),
                pending: false,
            })
            .unwrap();
    }
    let live = f.arm(&task, "live-registration").unwrap();
    let first = mcp_payload(
        call(&f, &token, "chariox.events.subscriptions", &task, json!({}))
            .await
            .unwrap(),
    );
    assert_eq!(first["registrations"].as_array().unwrap().len(), 1);
    assert_eq!(first["registrations"][0]["id"], live.registration_id);
    assert_eq!(first["work"]["obligations"].as_array().unwrap().len(), 1);
    assert_eq!(first["work"]["work_id"], task.task_id.as_str());
    assert!(first["work"].get("task_id").is_none(), "{first}");
}

/// The work listing and opening that work by `work_id` give an obligation the same keys: both name
/// the work that completes it `completion_work_id`.
#[tokio::test]
async fn listed_and_opened_work_name_an_obligations_completing_work_alike() {
    let f = fixture("paging-obligation-keys", true).await;
    let parent = f.begin(&f.prompt_id);
    let token = auth(&f).await;
    let now = crate::session::unix_epoch_ms();
    for operation in [
        Operation::RegisterObligation {
            owner: "local".into(),
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: f.prompt_id.clone(),
            run: Some(f.run.clone()),
            id: "delegate-obligation".into(),
            kind: "delegate".into(),
            resource: Some("child-agent".into()),
            now,
        },
        Operation::DispatchReceipt {
            id: "delegate-obligation".into(),
            accepted: true,
            resource: Some("child-agent".into()),
        },
        Operation::Begin {
            owner: "local".into(),
            room: f.room.clone(),
            agent: "child-agent".into(),
            prompt: "child-work".into(),
            run: None,
            now,
        },
        Operation::BindDelegate {
            parent_task: parent.task_id.clone(),
            child_task: "child-work".into(),
        },
    ] {
        f.store().agent_lifecycle(operation).unwrap();
    }
    let page = |arguments| async {
        mcp_payload(
            f.runtime
                .dispatch_authenticated_runtime_tool_call(&token, AGENTS, arguments)
                .await
                .unwrap(),
        )
    };

    let listed = page(json!({})).await;
    let row = listed["agent_work"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["work_id"] == parent.task_id.as_str())
        .cloned()
        .unwrap();
    let opened = page(json!({"work_id": parent.task_id})).await;
    assert_eq!(row["obligations"], opened["obligations"]);
    let obligation = &opened["obligations"][0];
    assert_eq!(obligation["completion_work_id"], "child-work", "{opened}");
    assert!(obligation.get("completion_task_id").is_none(), "{opened}");
}

//! Row 682: the owner's Room agent finds "Kernel presence" with its tools, subscribes itself and
//! is told each change once, through the one notification path.
use super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config;
use super::*;
use crate::config::DaemonConfig;
use crate::runtime::kernel_presence::KernelPresenceEvent;
use serde_json::json;

struct Rig {
    _root: crate::test_support::TestWorktree,
    runtime: KernelRuntimeState,
    session_id: String,
    agent_id: String,
}

async fn rig() -> Rig {
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let (root, runtime, session_id, agent_id, _, _, _) =
        runtime_with_active_prompt_and_config(config, &[]).await;
    Rig {
        _root: root,
        runtime,
        session_id,
        agent_id,
    }
}

impl Rig {
    async fn tool(&self, name: &str, arguments: serde_json::Value) -> serde_json::Value {
        self.runtime
            .dispatch_meta_runtime_tool_call_for_agent(
                &self.session_id,
                &self.agent_id,
                name,
                arguments,
            )
            .await
            .unwrap()
            .payload
    }

    /// The source id the agent's own listing offers under "Kernel presence".
    async fn listed_presence_source(&self) -> Option<String> {
        let sources = self.tool("chariox.notification_sources", json!({})).await;
        sources["workflows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|source| source["display_name"] == "Kernel presence")
            .map(|source| {
                source["source"]["workflow"]["source_id"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
    }

    async fn deliver(&self) {
        for _ in 0..2 {
            self.runtime.owned.route_workflow_notifications();
            self.runtime.route_agent_notifications().await;
        }
    }

    fn told(&self, words: &str) -> usize {
        let session = self
            .runtime
            .owned
            .session_snapshot(&self.session_id)
            .unwrap();
        let (_, queued) = self
            .runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &self.agent_id);
        queued
            .iter()
            .filter(|prompt| prompt.prompt().contains(words))
            .count()
    }
}

fn offline(since_ms: u64) -> KernelPresenceChange {
    KernelPresenceChange {
        event: KernelPresenceEvent::Offline,
        kernel_id: "kernel-b".into(),
        kernel_name: Some("studio".into()),
        at_ms: crate::session::unix_epoch_ms(),
        since_ms,
    }
}

#[tokio::test]
async fn the_owners_agent_subscribes_to_kernel_presence_and_is_told_each_change_once() {
    let rig = rig().await;
    let source_id = rig
        .listed_presence_source()
        .await
        .expect("the owner's agent is offered the kernel's presence source");
    let subscribed = rig
        .tool(
            "chariox.notification_subscribe",
            json!({
                "source": {"workflow": {"source_id": source_id}},
                "prompt": "Tell me when one of my kernels drops.",
            }),
        )
        .await;
    assert_eq!(subscribed["enabled"], true, "{subscribed}");

    let change = offline(10);
    for _ in 0..2 {
        rig.runtime.owned.emit_kernel_presence(&change).unwrap();
    }
    rig.deliver().await;
    assert_eq!(rig.told("studio went offline"), 1);
    // The occurrence is in the agent's inbox in full.
    let inbox: Vec<_> = rig
        .runtime
        .owned
        .durable_state_store
        .agent_work_inbox(&rig.session_id, &rig.agent_id, 0, None)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "notification")
        .collect();
    assert_eq!(inbox.len(), 1, "{inbox:?}");
    assert!(
        serde_json::to_string(&inbox[0])
            .unwrap()
            .contains("kernel-b:offline:10"),
        "{inbox:?}"
    );

    // Seeing the same state again tells nobody again.
    rig.runtime.owned.emit_kernel_presence(&change).unwrap();
    rig.deliver().await;
    assert_eq!(rig.told("studio went offline"), 1);
}

#[test]
fn only_a_kernel_presence_source_takes_a_presence_change() {
    use crate::durable_state::workflow_notifications::tests::{cleanup, Fixture};
    let f = Fixture::new();
    let presence = kernel_presence_source("kernel-a", "local");
    let mut watcher = presence.clone();
    watcher.kind = crate::local::NotificationSourceKind::Watcher;
    watcher.source_id = "watcher_w".into();
    for source in [presence.clone(), watcher] {
        f.store
            .notify(NotificationOperation::Register(
                crate::durable_state::workflow_notifications::SourceAdmission {
                    source,
                    workflow_json: String::new(),
                },
            ))
            .unwrap();
    }
    let emit = |source_id: &str| {
        f.store.notify(NotificationOperation::EmitKernelPresence {
            source_id: source_id.into(),
            occurrence_id: "kernel-b:offline:10".into(),
            output: crate::session::WorkflowOutputPayload::new(offline(10).message(), Vec::new()),
            at: 10,
        })
    };
    assert!(emit(&presence.source_id).is_ok());
    assert!(emit("watcher_w")
        .unwrap_err()
        .to_string()
        .contains("not a kernel presence source"));
    cleanup(f);
}

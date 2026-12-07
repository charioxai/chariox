//! The appearance tools (agents/l18plan/PLAN.md B.8) through the kernel's MCP entry point: an owner's agent changes
//! this kernel's copy of the person document, and the owner's client reads it with `SyncPersonDoc` and the
//! `person_doc` resource.
use std::time::Duration;

use serde_json::json;

use super::permission_prompt::{insert_run_for_request, rpc};
use super::*;
use crate::local::{KernelResourceWatch, LocalDaemonRequest, SyncPersonDocRequest};
use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
use crate::transport::kernel_protocol::KernelEvent;
use crate::transport::kernel_resource_feed::{
    run_kernel_resource_feed, submit_watch_set, watch_inbox,
};

const OWNER: &str = "appearance-owner-token";
const MEMBER: &str = "appearance-member-token";
const SAVED: &str = "your other machines get it the next time a client connected to them is open";

struct Kernel {
    router: Arc<CommandRouter>,
    agent: String,
    _root: crate::test_temp_dir::TestTempDir,
}

/// A kernel with one agent of its owner's and one of a Room member's, each with a live run.
fn kernel() -> Kernel {
    let root = crate::test_temp_dir::TestTempDir::new("appearance-tools");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let path = root.path().to_string_lossy().to_string();
    let mut agent_name = String::new();
    for (token, owner) in [(OWNER, None), (MEMBER, Some("member"))] {
        let mut request = CreateSessionRequest::new(path.clone(), path.clone());
        if let Some(owner) = owner {
            request = request.with_owner_user_id(owner);
        }
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(request)
            .expect("session should be created");
        if owner.is_none() {
            agent_name = agent.alias().unwrap_or(agent.agent_ref()).to_owned();
        }
        let launch = crate::provider::LaunchProviderRequest::new(
            session.id(),
            "claude",
            "claude",
            "default",
            "sonnet",
        )
        .with_agent_id(agent.id())
        .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
            "http://127.0.0.1:1/mcp",
            token,
        ));
        insert_run_for_request(&mut app, &format!("run-{token}"), &launch);
    }
    Kernel {
        router: Arc::new(CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            8,
        )),
        agent: agent_name,
        _root: root,
    }
}

fn owner_client() -> KernelCaller {
    KernelCaller::for_relay_request(Some(chariox_relay::protocol::RelayCallerIdentity {
        realm_id: "test".into(),
        subject: "client-owner".into(),
        subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
        expires_at_ms: u64::MAX,
        token_id: None,
        user_id: Some(crate::session::DEFAULT_LOCAL_USER_ID.into()),
        public_key_thumbprint: None,
    }))
}

impl Kernel {
    /// Calls `tool` as the agent the token belongs to: whether it succeeded, and its result.
    async fn call(&self, token: &str, tool: &str, arguments: Value) -> (bool, Value) {
        let answer = rpc(
            &self.router,
            token,
            "tools/call",
            json!({"name": tool, "arguments": arguments}),
        )
        .await;
        assert!(answer.get("error").is_none(), "{tool}: {answer}");
        (
            answer["result"]["isError"] == false,
            answer["result"]["structuredContent"].clone(),
        )
    }

    /// The owner's client syncs: it brings `entries` and gets every entry this kernel holds.
    async fn sync(&self, entries: Vec<Value>) -> Vec<Value> {
        let request = LocalDaemonRequest::SyncPersonDoc(SyncPersonDocRequest { after: 0, entries });
        let command = KernelCommand::from_local_request_with_caller(
            format!("sync-{}", rand::random::<u64>()),
            KernelCommandSource::RelayClient,
            owner_client(),
            None,
            None,
            &request,
        );
        let answer = self.router.dispatch(command, request).await.unwrap();
        let answer = serde_json::to_value(answer).unwrap();
        answer["PersonDocSynced"]["entries"]
            .as_array()
            .unwrap()
            .clone()
    }

    async fn entries(&self) -> Vec<Value> {
        self.sync(vec![]).await
    }
}

/// An entry the person wrote on a device.
fn by_person(path: &str, value: Value, ms: u64) -> Value {
    json!({"by": "you", "op": "set", "path": path, "stamp": {"ms": ms, "n": 0, "r": "00000000000000aa"}, "value": value})
}

#[tokio::test]
async fn an_owners_agent_sets_tokens_and_a_theme_and_reads_them_back_with_its_name() {
    let kernel = kernel();
    let (ok, set) = kernel
        .call(
            OWNER,
            "chariox.appearance_set",
            json!({"theme": "nord", "tokens": {"accent": "#00ff00", "pane-keyword": "#123456"}}),
        )
        .await;
    assert!(ok, "{set}");
    assert_eq!(set["changed"].as_array().unwrap().len(), 3, "{set}");
    assert!(
        set["note"].as_str().unwrap().starts_with("saved on "),
        "{set}"
    );
    assert!(set["note"].as_str().unwrap().ends_with(SAVED), "{set}");

    let entries = kernel.entries().await;
    assert_eq!(entries.len(), 3);
    assert!(
        entries
            .iter()
            .all(|entry| entry["by"] == kernel.agent.as_str()),
        "{entries:?}"
    );

    let (ok, read) = kernel
        .call(OWNER, "mcp__chariox__chariox_appearance_read", json!({}))
        .await;
    assert!(ok, "{read}");
    assert_eq!(read["active"], "nord");
    assert_eq!(
        read["overrides"]["nord"],
        json!({"accent": "#00ff00", "pane-keyword": "#123456"})
    );
    assert_eq!(read["themes"]["built_in"].as_array().unwrap().len(), 8);
    let recent = read["recent_changes"].as_array().unwrap();
    assert_eq!(recent.len(), 3);
    assert!(recent
        .iter()
        .all(|change| change["by"] == kernel.agent.as_str()));

    let (ok, schema) = kernel
        .call(OWNER, "chariox_appearance_schema", json!({}))
        .await;
    assert!(ok);
    let accent = schema["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .find(|token| token["name"] == "accent")
        .unwrap();
    assert_eq!(accent["type"], "colour");
    assert_eq!(schema["services"]["agent-pane"], "ap-");
}

#[tokio::test]
async fn a_value_of_the_wrong_type_is_refused_naming_its_token_and_type_and_nothing_is_written() {
    let kernel = kernel();
    let (ok, refused) = kernel
        .call(
            OWNER,
            "chariox.appearance_set",
            json!({"tokens": {"accent": "12px", "ui-text": "13px"}}),
        )
        .await;
    assert!(!ok);
    assert_eq!(refused["code"], "refused");
    assert_eq!(
        refused["problems"],
        json!(["tokens: \"accent\" must be a colour; \"12px\" is not."])
    );
    assert!(kernel.entries().await.is_empty());
}

/// The data of the next `person_doc` snapshot the feed sends.
async fn next_data(events: &mut tokio::sync::mpsc::UnboundedReceiver<KernelEvent>) -> Value {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("a person_doc change within 10 s")
            .expect("the feed runs");
        if let KernelEvent::KernelResourceChanged { body, .. } = event {
            return serde_json::to_value(body).unwrap()["snapshot"]["data"].clone();
        }
    }
}

#[tokio::test]
async fn a_preview_reaches_the_person_doc_resource_and_ends_without_an_entry() {
    let kernel = kernel();
    let (inbox, updates) = watch_inbox();
    let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(run_kernel_resource_feed(
        Arc::clone(&kernel.router),
        KernelCommandSource::RelayClient,
        updates,
        Duration::from_secs(60),
        move |event| {
            let sent = sender.send(event).is_ok();
            async move { sent }
        },
    ));
    let watch = KernelResourceWatch {
        resource: "person_doc".into(),
        params: json!({}),
        known_revision: None,
    };
    assert!(submit_watch_set(&inbox, vec![watch], owner_client())
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        next_data(&mut events).await,
        json!({"sequence": 0, "preview": null})
    );

    let (ok, refused) = kernel
        .call(
            OWNER,
            "chariox.appearance_preview",
            json!({"tokens": {"accent": "#ff0000"}, "seconds": 61}),
        )
        .await;
    assert!(!ok, "{refused}");
    let (ok, shown) = kernel
        .call(
            OWNER,
            "chariox.appearance_preview",
            json!({"tokens": {"accent": "#ff0000"}, "seconds": 1}),
        )
        .await;
    assert!(ok, "{shown}");
    assert!(shown["note"]
        .as_str()
        .unwrap()
        .contains("nothing was saved"));

    let data = next_data(&mut events).await;
    assert_eq!(data["sequence"], 0);
    assert_eq!(data["preview"]["tokens"], json!({"accent": "#ff0000"}));
    assert_eq!(data["preview"]["seconds"], 1);
    assert_eq!(data["preview"]["by"], kernel.agent.as_str());
    // It ends by itself: the watch reads the resource again when it ends.
    assert_eq!(
        next_data(&mut events).await,
        json!({"sequence": 0, "preview": null})
    );
    assert!(
        kernel.entries().await.is_empty(),
        "a preview wrote an entry"
    );
}

#[tokio::test]
async fn undo_writes_back_the_value_the_agents_last_change_replaced_as_a_new_entry() {
    let kernel = kernel();
    kernel
        .sync(vec![by_person(
            "appearance.overrides.original.accent",
            json!("#123456"),
            1_000,
        )])
        .await;
    let (ok, set) = kernel
        .call(
            OWNER,
            "chariox.appearance_set",
            json!({"tokens": {"accent": "#00ff00"}}),
        )
        .await;
    assert!(ok, "{set}");
    assert_eq!(set["changed"][0]["replaced"], "#123456");

    let (ok, undone) = kernel
        .call(OWNER, "chariox.appearance_undo", json!({}))
        .await;
    assert!(ok, "{undone}");
    assert_eq!(
        undone["changed"],
        json!([{"path": "appearance.overrides.original.accent", "value": "#123456", "replaced": "#00ff00"}])
    );
    assert!(undone["note"].as_str().unwrap().ends_with(SAVED));
    let entries = kernel.entries().await;
    assert_eq!(
        entries.len(),
        3,
        "the undo is an entry of its own: {entries:?}"
    );
    let last = entries
        .iter()
        .max_by_key(|entry| (entry["stamp"]["ms"].as_u64(), entry["stamp"]["n"].as_u64()))
        .unwrap();
    assert_eq!(
        (last["by"].as_str(), &last["value"]),
        (Some(kernel.agent.as_str()), &json!("#123456"))
    );
    let (_, read) = kernel
        .call(OWNER, "chariox.appearance_read", json!({}))
        .await;
    assert_eq!(read["overrides"]["original"]["accent"], "#123456");

    let (ok, again) = kernel
        .call(OWNER, "chariox.appearance_undo", json!({}))
        .await;
    assert!(!ok);
    assert_eq!(
        again["problems"],
        json!(["you have no appearance change to undo."])
    );
}

#[tokio::test]
async fn reset_makes_the_built_in_default_active_and_clears_its_overrides_keeping_own_themes() {
    let kernel = kernel();
    kernel
        .sync(vec![
            by_person("appearance.active", json!("dracula"), 1_000),
            by_person(
                "appearance.overrides.catppuccin-mocha.accent",
                json!("#ff0000"),
                1_001,
            ),
            by_person(
                "appearance.overrides.dracula.accent",
                json!("#00ff00"),
                1_002,
            ),
            by_person("themes.mine.base", json!("dark"), 1_003),
            by_person("themes.mine.tokens.global.ink", json!("#ffffff"), 1_004),
        ])
        .await;
    let (ok, reset) = kernel
        .call(OWNER, "chariox.appearance_reset", json!({}))
        .await;
    assert!(ok, "{reset}");
    assert_eq!(reset["base"], "dark");
    let (_, read) = kernel
        .call(OWNER, "chariox.appearance_read", json!({}))
        .await;
    assert_eq!(read["active"], "catppuccin-mocha");
    assert_eq!(read["overrides"], json!({"dracula": {"accent": "#00ff00"}}));
    assert_eq!(
        read["themes"]["own"]["mine"]["tokens"]["global"]["ink"],
        "#ffffff"
    );

    let (ok, _) = kernel
        .call(OWNER, "chariox.appearance_reset", json!({"base": "light"}))
        .await;
    assert!(ok);
    let (_, read) = kernel
        .call(OWNER, "chariox.appearance_read", json!({}))
        .await;
    assert_eq!(read["active"], "original");
}

#[tokio::test]
async fn a_room_members_agent_is_not_offered_the_tools_and_is_refused_not_owner() {
    let kernel = kernel();
    let listed = |token: &'static str| {
        let router = Arc::clone(&kernel.router);
        async move {
            rpc(&router, token, "tools/list", json!({})).await["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
                .filter(|name| name.contains("appearance"))
                .count()
        }
    };
    assert_eq!(listed(OWNER).await, 6);
    assert_eq!(listed(MEMBER).await, 0);
    for (tool, arguments) in [
        ("chariox.appearance_read", json!({})),
        (
            "chariox.appearance_set",
            json!({"tokens": {"accent": "#00ff00"}}),
        ),
    ] {
        let (ok, refused) = kernel.call(MEMBER, tool, arguments).await;
        assert!(!ok);
        assert_eq!(refused["code"], "not_owner", "{tool}");
    }
    assert!(kernel.entries().await.is_empty());
}

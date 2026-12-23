//! The appearance tools (agents/l18plan/PLAN.md B.8) through the kernel's MCP entry point: an owner's agent changes
//! this kernel's copy of the person document, and the owner's client reads it with `SyncPersonDoc` and the
//! `person_doc` resource.
use std::time::Duration;

use serde_json::json;

use super::permission_prompt::{insert_run_for_request, rpc};
use super::*;
use crate::local::{
    KernelResourceWatch, LocalDaemonRequest, ReadPersonAssetRequest, SyncPersonDocRequest,
    WritePersonAssetRequest,
};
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

    async fn write_asset(&self, bytes: &[u8]) -> String {
        use base64::Engine as _;
        use sha2::{Digest, Sha256};
        let sha256 = format!("{:x}", Sha256::digest(bytes));
        let request = LocalDaemonRequest::WritePersonAsset(WritePersonAssetRequest {
            sha256: sha256.clone(),
            size: bytes.len() as u64,
            offset: 0,
            data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        });
        let command = KernelCommand::from_local_request_with_caller(
            format!("write-asset-{}", rand::random::<u64>()),
            KernelCommandSource::RelayClient,
            owner_client(),
            None,
            None,
            &request,
        );
        self.router.dispatch(command, request).await.unwrap();
        sha256
    }

    async fn read_asset(&self, sha256: &str) -> Option<Vec<u8>> {
        use base64::Engine as _;
        let request = LocalDaemonRequest::ReadPersonAsset(ReadPersonAssetRequest {
            sha256: sha256.to_owned(),
            offset: 0,
        });
        let command = KernelCommand::from_local_request_with_caller(
            format!("read-asset-{}", rand::random::<u64>()),
            KernelCommandSource::RelayClient,
            owner_client(),
            None,
            None,
            &request,
        );
        let answer = self.router.dispatch(command, request).await.ok()?;
        let answer = serde_json::to_value(answer).unwrap();
        let data = answer["PersonAssetChunk"]["data_base64"].as_str()?;
        base64::engine::general_purpose::STANDARD.decode(data).ok()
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
    assert_eq!(read["themes"]["built_in"].as_array().unwrap().len(), 10);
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
    let discoverable = |token: &'static str| {
        let router = Arc::clone(&kernel.router);
        async move {
            let reply = rpc(
                &router,
                token,
                "tools/call",
                json!({"name": "chariox.tools.find", "arguments": {}}),
            )
            .await;
            reply["result"]["structuredContent"]["available"]
                .as_array()
                .map(|names| {
                    names
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|name| name.contains("appearance"))
                        .count()
                })
                .unwrap_or(0)
        }
    };
    assert_eq!(listed(OWNER).await, 0);
    assert_eq!(listed(MEMBER).await, 0);
    assert_eq!(discoverable(OWNER).await, 8);
    assert_eq!(discoverable(MEMBER).await, 0);
    for (tool, arguments) in [
        ("chariox.appearance_read", json!({})),
        (
            "chariox.appearance_set",
            json!({"tokens": {"accent": "#00ff00"}}),
        ),
        (
            "chariox.appearance_export",
            json!({"path": "/tmp/never-written.chariox-theme"}),
        ),
        (
            "chariox.appearance_import",
            json!({"path": "/tmp/never-read.chariox-theme"}),
        ),
    ] {
        let (ok, refused) = kernel.call(MEMBER, tool, arguments).await;
        assert!(!ok);
        assert_eq!(refused["code"], "not_owner", "{tool}");
    }
    assert!(kernel.entries().await.is_empty());
}

/// Minimal valid ZIP builder (STORE or DEFLATE) for independent test fixtures.
fn build_test_zip(entries: &[(&str, &[u8], Option<u32>)]) -> Vec<u8> {
    use flate2::{write::DeflateEncoder, Compression, Crc};
    use std::io::Write as _;

    let mut archive = Vec::new();
    let mut central = Vec::new();
    for (name, data, override_uncompressed_len) in entries {
        let mut crc = Crc::new();
        crc.update(data);
        let crc32 = crc.sum();
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(data).unwrap();
        let compressed = encoder.finish().unwrap();
        let (method, payload) = if compressed.len() < data.len() {
            (8u16, compressed)
        } else {
            (0u16, data.to_vec())
        };
        let uncompressed_size = override_uncompressed_len.unwrap_or(data.len() as u32);
        let local_offset = archive.len() as u32;
        let name_bytes = name.as_bytes();

        archive.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        archive.extend_from_slice(&20u16.to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive.extend_from_slice(&method.to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive.extend_from_slice(&crc32.to_le_bytes());
        archive.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        archive.extend_from_slice(&uncompressed_size.to_le_bytes());
        archive.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive.extend_from_slice(name_bytes);
        archive.extend_from_slice(&payload);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc32.to_le_bytes());
        central.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        central.extend_from_slice(&uncompressed_size.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let central_offset = archive.len() as u32;
    let central_size = central.len() as u32;
    archive.extend_from_slice(&central);
    archive.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    archive.extend_from_slice(&0u16.to_le_bytes());
    archive.extend_from_slice(&0u16.to_le_bytes());
    archive.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    archive.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    archive.extend_from_slice(&central_size.to_le_bytes());
    archive.extend_from_slice(&central_offset.to_le_bytes());
    archive.extend_from_slice(&0u16.to_le_bytes());
    archive
}

#[tokio::test]
async fn appearance_export_and_import_round_trip_theme_with_assets_and_non_colliding_id() {
    let source = kernel();
    let png = vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d,
    ];
    let woff2 = b"wOF2\x00\x01\x00\x00font-data".to_vec();
    let cursor_png = vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0e,
    ];
    let tile_svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><rect width="16" height="16"/></svg>"#.to_vec();

    let png_hash = source.write_asset(&png).await;
    let woff2_hash = source.write_asset(&woff2).await;
    let cursor_hash = source.write_asset(&cursor_png).await;
    let tile_hash = source.write_asset(&tile_svg).await;

    source
        .sync(vec![
            json!({"by": "you", "op": "add", "path": "themes.aurora", "stamp": {"ms": 1000, "n": 0, "r": "00000000000000aa"}}),
            by_person("themes.aurora.name", json!("Aurora"), 1001),
            by_person("themes.aurora.base", json!("dark"), 1002),
            by_person("themes.aurora.tokens.global.accent", json!("#7aa2f7"), 1003),
            by_person(
                "themes.aurora.tokens.global.background-image",
                json!({"sha256": png_hash, "size": png.len(), "type": "image/png"}),
                1004,
            ),
            by_person(
                "themes.aurora.tokens.services.panes.keyword",
                json!("#ff79c6"),
                1005,
            ),
            by_person(
                "themes.aurora.assets.fonts.inter",
                json!({"family": "Inter", "file": {"sha256": woff2_hash, "size": woff2.len(), "type": "font/woff2"}, "weight": "400 700"}),
                1006,
            ),
            by_person(
                "themes.aurora.assets.cursors.action",
                json!({"file": {"sha256": cursor_hash, "size": cursor_png.len(), "type": "image/png"}, "hotspot": [6, 2]}),
                1007,
            ),
            by_person(
                "themes.aurora.assets.tiles.files",
                json!({"sha256": tile_hash, "size": tile_svg.len(), "type": "image/svg+xml"}),
                1008,
            ),
            by_person("appearance.active", json!("aurora"), 1009),
        ])
        .await;

    let export_path = source._root.path().join("aurora.chariox-theme");
    let (ok, exported) = source
        .call(
            OWNER,
            "chariox.appearance_export",
            json!({"path": export_path.to_string_lossy()}),
        )
        .await;
    assert!(ok, "{exported}");
    assert_eq!(exported["theme_id"], "aurora");
    assert_eq!(exported["assets"], 4);
    let zip_bytes = std::fs::read(&export_path).expect("exported zip must exist");
    assert!(zip_bytes.starts_with(b"PK\x03\x04"));

    // Import into a fresh kernel: gets id "aurora", stores every blob by sha256, resolves identically.
    let target = kernel();
    let (ok, imported) = target
        .call(
            OWNER,
            "chariox.appearance_import",
            json!({"path": export_path.to_string_lossy()}),
        )
        .await;
    assert!(ok, "{imported}");
    assert_eq!(imported["id"], "aurora");
    assert!(imported["note"].as_str().unwrap().ends_with(SAVED));

    let target_entries = target.entries().await;
    assert!(
        target_entries
            .iter()
            .any(|entry| entry["op"] == "add" && entry["path"] == "themes.aurora"),
        "import must emit op:add on themes.<id>: {target_entries:?}"
    );
    assert_eq!(target.read_asset(&png_hash).await, Some(png.clone()));
    assert_eq!(target.read_asset(&woff2_hash).await, Some(woff2.clone()));
    assert_eq!(
        target.read_asset(&cursor_hash).await,
        Some(cursor_png.clone())
    );
    assert_eq!(target.read_asset(&tile_hash).await, Some(tile_svg.clone()));

    let (_, source_read) = source
        .call(OWNER, "chariox.appearance_read", json!({}))
        .await;
    let (_, target_read) = target
        .call(OWNER, "chariox.appearance_read", json!({}))
        .await;
    assert_eq!(
        target_read["themes"]["own"]["aurora"],
        source_read["themes"]["own"]["aurora"]
    );

    // Importing again into the same kernel allocates a non-colliding slug ("aurora-2").
    let (ok, second) = target
        .call(
            OWNER,
            "chariox.appearance_import",
            json!({"path": export_path.to_string_lossy()}),
        )
        .await;
    assert!(ok, "{second}");
    assert_eq!(second["id"], "aurora-2");

    // Exporting a built-in theme ("nord") and importing it allocates a non-colliding own slug ("nord-2").
    let nord_path = source._root.path().join("nord.chariox-theme");
    let (ok, nord_exported) = source
        .call(
            OWNER,
            "chariox.appearance_export",
            json!({"path": nord_path.to_string_lossy(), "theme_id": "nord"}),
        )
        .await;
    assert!(ok, "{nord_exported}");
    let (ok, nord_imported) = target
        .call(
            OWNER,
            "chariox.appearance_import",
            json!({"path": nord_path.to_string_lossy()}),
        )
        .await;
    assert!(ok, "{nord_imported}");
    assert_eq!(nord_imported["id"], "nord-2");
}

#[tokio::test]
async fn appearance_export_fails_clearly_naming_missing_asset_hashes() {
    let kernel = kernel();
    let missing_hash = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    kernel
        .sync(vec![
            json!({"by": "you", "op": "add", "path": "themes.missing", "stamp": {"ms": 1000, "n": 0, "r": "00000000000000aa"}}),
            by_person("themes.missing.name", json!("Missing"), 1001),
            by_person("themes.missing.base", json!("dark"), 1002),
            by_person(
                "themes.missing.assets.tiles.files",
                json!({"sha256": missing_hash, "size": 128, "type": "image/svg+xml"}),
                1003,
            ),
        ])
        .await;
    let export_path = kernel._root.path().join("missing.chariox-theme");
    let (ok, refused) = kernel
        .call(
            OWNER,
            "chariox.appearance_export",
            json!({"path": export_path.to_string_lossy(), "theme_id": "missing"}),
        )
        .await;
    assert!(!ok, "{refused}");
    let joined = format!("{refused}");
    assert!(joined.contains(missing_hash), "{refused}");
    assert!(!export_path.exists(), "failed export must write no zip");
}

#[tokio::test]
async fn appearance_import_from_url_downloads_once_and_stores_no_address() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    let tile_svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><circle cx="4" cy="4" r="3"/></svg>"#;
    let theme_json = serde_json::to_vec(&json!({
        "schema": 1,
        "id": "sunset",
        "name": "Sunset",
        "base": "light",
        "tokens": { "global": { "accent": "#e07a5f" } },
        "assets": { "tiles": { "files": "tiles/files.svg" } }
    }))
    .unwrap();
    let zip = build_test_zip(&[
        ("theme.json", &theme_json, None),
        ("tiles/files.svg", tile_svg, None),
    ]);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = zip.clone();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 1024];
        let _ = socket.read(&mut buf).await;
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            served.len()
        );
        socket.write_all(header.as_bytes()).await.unwrap();
        socket.write_all(&served).await.unwrap();
    });

    let kernel = kernel();
    let url = format!("http://{addr}/sunset.chariox-theme");
    let (ok, imported) = kernel
        .call(OWNER, "chariox.appearance_import", json!({"url": url}))
        .await;
    server.await.unwrap();
    assert!(ok, "{imported}");
    assert_eq!(imported["id"], "sunset");
    assert!(imported["note"].as_str().unwrap().ends_with(SAVED));

    let entries = kernel.entries().await;
    let serialized = serde_json::to_string(&entries).unwrap();
    assert!(
        !serialized.contains("http://") && !serialized.contains("127.0.0.1"),
        "no web address may remain in the person doc: {serialized}"
    );
    let tile_hash = {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(tile_svg))
    };
    assert_eq!(kernel.read_asset(&tile_hash).await, Some(tile_svg.to_vec()));
}

#[tokio::test]
async fn appearance_import_atomically_refuses_bad_theme_listing_every_problem() {
    let kernel = kernel();
    let good_png = vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d,
    ];
    let good_png_hash = {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(&good_png))
    };
    let fake_exe_as_png = vec![0x4d, 0x5a, 0x90, 0x00, 0x03, 0x00, 0x00, 0x00];
    let bad_svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#;
    let oversized_len = (crate::local::PERSON_ASSET_MAX_BYTES + 1) as u32;

    let theme_json = serde_json::to_vec(&json!({
        "schema": 1,
        "id": "bad-theme",
        "name": "Bad Theme",
        "base": "dark",
        "tokens": {
            "global": {
                "sparkle": "#ffffff",
                "accent": "url(https://evil.example/a.png)",
                "background-image": "background.png"
            }
        },
        "assets": {
            "tiles": {
                "good": "tiles/good.png",
                "evil": "tiles/evil.svg",
                "huge": "tiles/huge.png"
            }
        }
    }))
    .unwrap();
    let bad_zip = build_test_zip(&[
        ("theme.json", &theme_json, None),
        ("background.png", &fake_exe_as_png, None),
        ("tiles/good.png", &good_png, None),
        ("tiles/evil.svg", bad_svg, None),
        ("tiles/huge.png", &good_png, Some(oversized_len)),
    ]);
    let bad_path = kernel._root.path().join("bad.chariox-theme");
    std::fs::write(&bad_path, &bad_zip).unwrap();

    let (ok, refused) = kernel
        .call(
            OWNER,
            "chariox.appearance_import",
            json!({"path": bad_path.to_string_lossy()}),
        )
        .await;
    assert!(!ok, "{refused}");
    assert_eq!(refused["code"], "refused");
    let problems: Vec<&str> = refused["problems"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let joined = problems.join("\n");
    assert!(
        joined.contains("sparkle"),
        "must name unknown token: {joined}"
    );
    assert!(joined.contains("accent"), "must name url() token: {joined}");
    assert!(
        joined.contains("Windows executable"),
        "must name renamed .exe as .png: {joined}"
    );
    assert!(
        joined.to_lowercase().contains("script"),
        "must name SVG <script>: {joined}"
    );
    assert!(
        joined.contains("64 MiB") || joined.contains(&oversized_len.to_string()),
        "must name >64 MiB asset: {joined}"
    );
    // Atomic: NOTHING written to person doc or PersonAssetStore (even the valid good.png!).
    assert!(kernel.entries().await.is_empty());
    assert!(
        kernel.read_asset(&good_png_hash).await.is_none(),
        "valid sibling asset must not be stored when import is refused"
    );
}

#[tokio::test]
async fn appearance_export_and_import_are_deferred_not_upfront_for_claude() {
    let kernel = kernel();
    let tools = rpc(&kernel.router, OWNER, "tools/list", json!({})).await["result"]["tools"]
        .as_array()
        .unwrap()
        .clone();
    for name in ["chariox.appearance_export", "chariox.appearance_import"] {
        assert!(
            tools.iter().all(|tool| tool["name"] != name),
            "{name} must not be listed upfront for Claude"
        );
    }
    let found = super::tool_loading::call_text(
        &kernel.router,
        OWNER,
        "chariox.tools.find",
        json!({
            "names": ["chariox.appearance_export", "chariox.appearance_import"]
        }),
    )
    .await;
    assert!(
        found.contains("notifications/tools/list_changed")
            && found.contains("chariox.appearance_export")
            && found.contains("chariox.appearance_import"),
        "chariox.tools.find should load appearance tools for owner: {found}"
    );
    let after = rpc(&kernel.router, OWNER, "tools/list", json!({})).await["result"]["tools"]
        .as_array()
        .unwrap()
        .clone();
    for name in ["chariox.appearance_export", "chariox.appearance_import"] {
        assert!(
            after.iter().any(|tool| tool["name"] == name),
            "{name} should be listed after chariox.tools.find"
        );
    }
}

#[tokio::test]
async fn appearance_export_routes_service_image_overrides_keeps_none_builtin_and_drops_superseded_assets(
) {
    let source = kernel();
    let superseded_png_hash = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let mut webp = b"RIFF".to_vec();
    webp.extend_from_slice(&[0x24, 0x00, 0x00, 0x00]);
    webp.extend_from_slice(b"WEBP");
    webp.extend_from_slice(b"VP8 ");
    let webp_hash = source.write_asset(&webp).await;

    // Own theme has a PNG global background whose blob is intentionally absent from the store,
    // overridden to "none", plus a service image override (WebP) and a service "builtin:" override.
    source
        .sync(vec![
            json!({"by": "you", "op": "add", "path": "themes.aurora", "stamp": {"ms": 1000, "n": 0, "r": "00000000000000aa"}}),
            by_person("themes.aurora.name", json!("Aurora"), 1001),
            by_person("themes.aurora.base", json!("dark"), 1002),
            by_person(
                "themes.aurora.tokens.global.background-image",
                json!({"sha256": superseded_png_hash, "size": 12, "type": "image/png"}),
                1003,
            ),
            by_person(
                "themes.aurora.tokens.services.panes.background-image",
                json!({"sha256": superseded_png_hash, "size": 12, "type": "image/png"}),
                1004,
            ),
            by_person(
                "appearance.overrides.aurora.background-image",
                json!("none"),
                1005,
            ),
            by_person(
                "appearance.overrides.aurora.pane-background-image",
                json!({"sha256": webp_hash, "size": webp.len(), "type": "image/webp"}),
                1006,
            ),
            by_person(
                "appearance.overrides.aurora.ap-background-image",
                json!("builtin:grid"),
                1007,
            ),
            by_person("appearance.active", json!("aurora"), 1008),
        ])
        .await;

    let export_path = source._root.path().join("aurora-overrides.chariox-theme");
    let (ok, exported) = source
        .call(
            OWNER,
            "chariox.appearance_export",
            json!({"path": export_path.to_string_lossy()}),
        )
        .await;
    assert!(
        ok,
        "export should ignore superseded missing PNG: {exported}"
    );
    assert_eq!(
        exported["assets"], 1,
        "only the active WebP should be packed"
    );

    // Re-import onto a fresh kernel and verify the effective tokens round-trip into the right layers.
    let dest = kernel();
    let (ok, imported) = dest
        .call(
            OWNER,
            "chariox.appearance_import",
            json!({"path": export_path.to_string_lossy()}),
        )
        .await;
    assert!(ok, "re-import must succeed cleanly: {imported}");
    let entries = dest.entries().await;
    let by_path = |path: &str| {
        entries
            .iter()
            .rev()
            .find(|e| e["path"] == path)
            .and_then(|e| e.get("value"))
            .cloned()
    };
    assert_eq!(
        by_path("themes.aurora.tokens.global.background-image"),
        Some(json!("none"))
    );
    assert_eq!(
        by_path("themes.aurora.tokens.global.pane-background-image"),
        None,
        "service image override must not leak into tokens.global"
    );
    assert_eq!(
        by_path("themes.aurora.tokens.services.panes.background-image"),
        Some(json!({"sha256": webp_hash, "size": webp.len(), "type": "image/webp"}))
    );
    assert_eq!(
        by_path("themes.aurora.tokens.services.agent-pane.background-image"),
        Some(json!("builtin:grid"))
    );
}

#[tokio::test]
async fn appearance_import_does_not_reuse_previously_removed_theme_id() {
    let kernel = kernel();
    kernel
        .sync(vec![
            json!({"by": "you", "op": "add", "path": "themes.sunset", "stamp": {"ms": 1000, "n": 0, "r": "00000000000000aa"}}),
            by_person("themes.sunset.name", json!("Old Sunset"), 1001),
            by_person("themes.sunset.base", json!("dark"), 1002),
            by_person("themes.sunset.tokens.global.accent", json!("#ff00aa"), 1003),
            by_person("appearance.overrides.sunset.accent", json!("#112233"), 1004),
            json!({"by": "you", "op": "remove", "path": "themes.sunset", "seen": [{"ms": 1000, "n": 0, "r": "00000000000000aa"}], "stamp": {"ms": 1005, "n": 0, "r": "00000000000000aa"}}),
        ])
        .await;

    let theme_json = serde_json::to_vec(&json!({
        "schema": 1,
        "id": "sunset",
        "name": "Fresh Sunset",
        "base": "light",
        "tokens": { "global": {} }
    }))
    .unwrap();
    let zip = build_test_zip(&[("theme.json", &theme_json, None)]);
    let path = kernel._root.path().join("sunset.chariox-theme");
    std::fs::write(&path, &zip).unwrap();

    let (ok, imported) = kernel
        .call(
            OWNER,
            "chariox.appearance_import",
            json!({"path": path.to_string_lossy()}),
        )
        .await;
    assert!(ok, "{imported}");
    assert_eq!(
        imported["id"], "sunset-2",
        "must allocate a fresh slug instead of resurrecting deleted theme's historical entries"
    );
}

#[tokio::test]
async fn appearance_import_refuses_unregistered_image_token_names_and_unsafe_cursor_hotspots() {
    let kernel = kernel();
    let png = vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d,
    ];
    let theme_json = serde_json::to_vec(&json!({
        "schema": 1,
        "id": "bad-keys",
        "name": "Bad Keys",
        "base": "dark",
        "tokens": {
            "global": {
                "bad.key-background-image": "none",
                "foo-background-image": "none"
            },
            "services": {
                "panes": {
                    "extra-background-image": "none"
                }
            }
        },
        "assets": {
            "cursors": {
                "pointer": {
                    "file": "c.png",
                    "hotspot": [9007199254740992u64, 0]
                }
            }
        }
    }))
    .unwrap();
    let zip = build_test_zip(&[("theme.json", &theme_json, None), ("c.png", &png, None)]);
    let path = kernel._root.path().join("bad-keys.chariox-theme");
    std::fs::write(&path, &zip).unwrap();

    let (ok, refused) = kernel
        .call(
            OWNER,
            "chariox.appearance_import",
            json!({"path": path.to_string_lossy()}),
        )
        .await;
    assert!(!ok, "{refused}");
    assert_eq!(
        refused["code"], "refused",
        "must be structured refusal, not internal error: {refused}"
    );
    let joined = refused["problems"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("bad.key-background-image"), "{joined}");
    assert!(joined.contains("foo-background-image"), "{joined}");
    assert!(joined.contains("extra-background-image"), "{joined}");
    assert!(joined.contains("hotspot"), "{joined}");
}

#[tokio::test]
async fn appearance_export_and_import_resolve_relative_workspace_and_tilde_paths() {
    let workspace = crate::test_temp_dir::TestTempDir::new("appearance-rel-workspace");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let ws_str = workspace.path().to_string_lossy().to_string();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(ws_str.clone(), ws_str))
        .expect("session should be created");

    let run_with_cwd = "appearance-rel-cwd-token";
    let launch_cwd = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "claude",
        "claude",
        "default",
        "sonnet",
    )
    .with_agent_id(agent.id())
    .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
        "http://127.0.0.1:1/mcp",
        run_with_cwd,
    ));
    let mut run = crate::provider::RuntimeProviderRun::new(
        "run-rel-cwd",
        &launch_cwd,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "claude:stream-json".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: Some(workspace.path().to_path_buf()),
            structured_endpoint: Some("stdio://claude".to_string()),
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run);

    let run_no_cwd = "appearance-rel-nocwd-token";
    let launch_nocwd = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "claude",
        "claude",
        "default",
        "sonnet",
    )
    .with_agent_id(agent.id())
    .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
        "http://127.0.0.1:1/mcp",
        run_no_cwd,
    ));
    let mut run2 = crate::provider::RuntimeProviderRun::new(
        "run-rel-nocwd",
        &launch_nocwd,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "claude:stream-json".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("stdio://claude".to_string()),
        },
    );
    run2.mark_running();
    app.providers_mut().insert_run_for_test(run2);

    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        8,
    ));
    let k = Kernel {
        router,
        agent: agent.alias().unwrap_or(agent.agent_ref()).to_owned(),
        _root: workspace,
    };

    // 1. Relative export resolves against the run's working_directory (not kernel cwd).
    let expected_file = k._root.path().join("my-theme.chariox-theme");
    let (ok, exported) = k
        .call(
            run_with_cwd,
            "chariox.appearance_export",
            json!({"path": "my-theme.chariox-theme"}),
        )
        .await;
    assert!(ok, "relative export should succeed: {exported}");
    assert!(
        expected_file.is_file(),
        "archive must be written inside workspace {}: {exported}",
        expected_file.display()
    );
    assert_eq!(
        exported["path"].as_str(),
        Some(expected_file.to_string_lossy().as_ref()),
        "returned path should be the resolved workspace path: {exported}"
    );

    // 2. Relative import resolves against the same working_directory.
    let (ok, imported) = k
        .call(
            run_with_cwd,
            "chariox.appearance_import",
            json!({"path": "my-theme.chariox-theme"}),
        )
        .await;
    assert!(ok, "relative import should succeed: {imported}");
    assert_eq!(imported["id"].as_str(), Some("original-2"), "{imported}");

    // 2b. Tilde path ~/ resolves against HOME (not a literal "~" folder).
    let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("HOME set in test"));
    let tilde_file = home.join("appearance-tilde-test.chariox-theme");
    let _ = std::fs::remove_file(&tilde_file);
    let (ok, exported_tilde) = k
        .call(
            run_with_cwd,
            "chariox.appearance_export",
            json!({"path": "~/appearance-tilde-test.chariox-theme"}),
        )
        .await;
    assert!(ok, "tilde export should succeed: {exported_tilde}");
    assert!(
        tilde_file.is_file(),
        "tilde export must write to {}",
        tilde_file.display()
    );
    let (ok, imported_tilde) = k
        .call(
            run_with_cwd,
            "chariox.appearance_import",
            json!({"path": "~/appearance-tilde-test.chariox-theme"}),
        )
        .await;
    let _ = std::fs::remove_file(&tilde_file);
    assert!(ok, "tilde import should succeed: {imported_tilde}");
    assert!(imported_tilde["id"].as_str().is_some(), "{imported_tilde}");

    // 3. Relative path without a working_directory fails clearly instead of using kernel cwd.
    let (ok, refused) = k
        .call(
            run_no_cwd,
            "chariox.appearance_export",
            json!({"path": "orphan.chariox-theme"}),
        )
        .await;
    assert!(
        !ok,
        "relative export without cwd must be refused: {refused}"
    );
    assert_eq!(refused["code"], "invalid_arguments");

    // 4. Unsupported ~user syntax is refused clearly.
    let (ok, refused_tilde) = k
        .call(
            run_with_cwd,
            "chariox.appearance_import",
            json!({"path": "~other/theme.chariox-theme"}),
        )
        .await;
    assert!(!ok, "~other path must be refused: {refused_tilde}");
    assert_eq!(refused_tilde["code"], "invalid_arguments");
}

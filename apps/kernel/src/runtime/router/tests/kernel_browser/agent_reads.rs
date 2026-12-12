//! Agent-only kernel_browser operations reach the host through the real tool dispatch.
use super::*;
use base64::Engine;

async fn tool(
    router: &CommandRouter,
    token: &str,
    arguments: Value,
) -> Result<crate::transport::runtime_tools::RuntimeToolResult, crate::DaemonError> {
    router
        .dispatch_authenticated_runtime_tool_call(token, "chariox.kernel_browser", arguments)
        .await
}

/// Host requests of one operation, in order, as the fixture controller received them.
fn host_requests(root: &std::path::Path, op: &str) -> Vec<Value> {
    std::fs::read_to_string(root.join("requests.log"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|request| request["params"]["op"] == op)
        .map(|request| request["params"].clone())
        .collect()
}

struct Browser {
    router: CommandRouter,
    token: String,
    root: std::path::PathBuf,
    generation: u64,
    workspace: crate::test_support::TestWorktree,
    owner_user: String,
}

impl Browser {
    async fn new(name: &str) -> Self {
        Self::start(name, false).await
    }

    /// `real`: the kernel's own browser host and a real Chromium instead of the fixture controller.
    async fn start(name: &str, real: bool) -> Self {
        let workspace = crate::test_support::TestWorktree::new(name);
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(workspace.session_request())
            .unwrap();
        let run = launch_test_provider(
            &mut app,
            session.id(),
            agent.id(),
            "dev-stub",
            "dev-stub",
            "default",
        );
        let token = run.runtime_mcp_auth_token().unwrap().to_string();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
        let root = std::env::temp_dir().join(format!(
            "chariox-browsertools-{:032x}",
            rand::random::<u128>()
        ));
        std::fs::create_dir(&root).unwrap();
        if !real {
            router
                .runtime_state()
                .install_kernel_browser_fixture(agent.owner_user_id(), &root);
            let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nfixture");
            std::fs::write(root.join("screenshot.b64"), png).unwrap();
        }
        focus(&router, session.id(), agent.id()).await;
        tool_named(&router, &token, "chariox.load_kernel_browser", json!({}))
            .await
            .unwrap();
        let state = tool(&router, &token, json!({"command":{"op":"state"}}))
            .await
            .unwrap()
            .payload;
        Self {
            generation: state["generation"].as_u64().unwrap(),
            router,
            token,
            root,
            workspace,
            owner_user: agent.owner_user_id().to_string(),
        }
    }

    async fn call(&self, mut command: Value) -> Result<Value, crate::DaemonError> {
        command["tab_id"] = "host-tab-fixture".into();
        command["generation"] = self.generation.into();
        tool(&self.router, &self.token, json!({"command":command}))
            .await
            .map(|result| result.payload)
    }

    async fn finish(self) {
        self.router
            .runtime_state()
            .shutdown_cleanup()
            .await
            .unwrap();
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}

#[test]
#[ignore = "needs native Chromium; run with CHARIOX_KERNEL_BROWSER_EXECUTABLE and HEADLESS=1"]
fn find_reaches_fields_beyond_a_large_snapshot_without_exposing_protected_values() {
    run_test(|| {
        Box::pin(async {
            use std::io::{Read, Write};
            let browser = Browser::start("browsertools-find-long-page", true).await;
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let mut html = "<!doctype html><title>Long checkout</title>".to_string();
            for i in 0..100 {
                html.push_str(&format!(
                    "<p>Public article {i} {}</p>",
                    "ordinary text ".repeat(30)
                ));
            }
            html.push_str("<label>Card number find-protected-sentinel<input id=number></label><label>Card expiry<input id=expiry></label><label>Card security code<input id=cvc></label><button>Pay</button><p>find-protected-sentinel</p>");
            std::thread::spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    let mut request = [0; 4096];
                    let _ = stream.read(&mut request);
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", html.len(), html);
                }
            });
            let opened = tool(
                &browser.router,
                &browser.token,
                json!({"command":{"op":"open","url":format!("http://127.0.0.1:{port}/")}}),
            )
            .await
            .unwrap()
            .payload;
            let call = |op: &str, extra: Value| {
                let mut command =
                    json!({"op":op,"tab_id":opened["tab_id"],"generation":opened["generation"]});
                for (key, value) in extra.as_object().unwrap() {
                    command[key] = value.clone();
                }
                tool(&browser.router, &browser.token, json!({"command":command}))
            };
            browser
                .router
                .runtime_state()
                .register_kernel_browser_fixture_value(
                    &browser.owner_user,
                    "find-protected-sentinel",
                );
            let snapshot = call("snapshot", json!({})).await.unwrap().payload;
            let (_, bounded) =
                crate::transport::mcp_server::runtime_tool_content_for_test(snapshot.clone());
            assert_eq!(
                bounded["chariox_truncated"], true,
                "fixture must exceed the actual MCP cap"
            );
            let found = call("find", json!({"query":"card","kind":"field"}))
                .await
                .unwrap()
                .payload;
            assert_eq!(found["tab_id"], opened["tab_id"]);
            assert_eq!(found["matches"].as_array().unwrap().len(), 3);
            assert!(!found.to_string().contains("find-protected-sentinel"));
            assert!(bounded["chariox_guidance"]
                .as_str()
                .unwrap()
                .contains("find"));
            assert_eq!(found["document_id"], snapshot["snapshot"]["document_id"]);
            for id in ["number", "expiry", "cvc"] {
                let reference = node_ref(&snapshot, id);
                assert!(found["matches"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|node| node["node_ref"] == reference));
            }
            let (content, bounded) =
                crate::transport::mcp_server::runtime_tool_content_for_test(found);
            assert!(bounded.get("chariox_truncated").is_none());
            assert!(content[0]["text"].as_str().unwrap().len() < 16 * 1024);
            let all = call("find", json!({"query":"","kind":"any"}))
                .await
                .unwrap()
                .payload;
            assert!(!all.to_string().contains("find-protected-sentinel"));
            browser.finish().await;
        })
    });
}

async fn tool_named(
    router: &CommandRouter,
    token: &str,
    name: &str,
    arguments: Value,
) -> Result<crate::transport::runtime_tools::RuntimeToolResult, crate::DaemonError> {
    router
        .dispatch_authenticated_runtime_tool_call(token, name, arguments)
        .await
}

#[test]
fn a_screenshot_of_an_element_a_region_or_the_page_reaches_the_host_and_returns_an_image() {
    run_test(|| {
        Box::pin(async {
            let browser = Browser::new("browsertools-screenshot-region").await;
            for region in [
                json!({"node_ref":"backend:7"}),
                json!({"clip":{"x":1,"y":2,"width":30,"height":40}}),
                json!({"full_page":true}),
            ] {
                let mut command = json!({"op":"screenshot"});
                for (key, value) in region.as_object().unwrap() {
                    command[key] = value.clone();
                }
                let payload = browser.call(command).await.unwrap();
                let (content, _) =
                    crate::transport::mcp_server::runtime_tool_content_for_test(payload);
                assert_eq!(content[0]["type"], "image", "{region}");
            }
            let sent = host_requests(&browser.root, "screenshot");
            assert_eq!(sent.len(), 3);
            assert_eq!(sent[0]["node_ref"], "backend:7");
            assert_eq!(sent[1]["clip"], json!({"x":1,"y":2,"width":30,"height":40}));
            assert_eq!(sent[2]["full_page"], true);
            assert!(sent.iter().all(|params| params["focused_agent"] == true));
            for bad in [
                json!({"op":"screenshot","node_ref":"backend:7","full_page":true}),
                json!({"op":"screenshot","clip":{"x":0,"y":0,"width":0,"height":9}}),
                json!({"op":"screenshot","node_ref":"not-a-ref"}),
            ] {
                assert!(browser.call(bad.clone()).await.is_err(), "{bad}");
            }
            assert_eq!(
                host_requests(&browser.root, "screenshot").len(),
                3,
                "refused before the host"
            );
            browser.finish().await;
        })
    });
}

#[test]
fn a_save_reaches_the_host_with_the_room_workspace_as_its_only_root() {
    run_test(|| {
        Box::pin(async {
            let browser = Browser::new("browsertools-save").await;
            let saved = browser
                .call(json!({"op":"save","node_ref":"backend:7","path":"images/logo.png"}))
                .await
                .unwrap();
            assert_eq!(saved["path"], "images/logo.png");
            assert_eq!(saved["bytes"], 4);
            let sent = host_requests(&browser.root, "save");
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0]["node_ref"], "backend:7");
            assert_eq!(sent[0]["path"], "images/logo.png");
            assert_eq!(
                sent[0]["_save_roots"],
                json!([browser.workspace.path().display().to_string()]),
                "the kernel names the root; the agent never does"
            );
            for bad in [
                json!({"op":"save","path":"x.png"}),
                json!({"op":"save","url":"https://a.example/x.png","node_ref":"backend:7","path":"x.png"}),
                json!({"op":"save","url":"https://a.example/x.png","path":"x.png","_save_roots":["/"]}),
            ] {
                assert!(browser.call(bad.clone()).await.is_err(), "{bad}");
            }
            assert_eq!(
                host_requests(&browser.root, "save").len(),
                1,
                "refused before the host"
            );
            browser.finish().await;
        })
    });
}

#[test]
fn a_scroll_to_a_node_reaches_the_host_as_an_observed_document_input() {
    run_test(|| {
        Box::pin(async {
            let browser = Browser::new("browsertools-scroll-node").await;
            let scroll = |input: Value| json!({"document_id":"document","command":{"op":"input","tab_id":"host-tab-fixture","generation":browser.generation,"input":input}});
            tool(
                &browser.router,
                &browser.token,
                scroll(json!({"kind":"scroll","target":"backend:7"})),
            )
            .await
            .unwrap();
            let sent = host_requests(&browser.root, "input");
            assert_eq!(sent.len(), 1);
            assert_eq!(
                sent[0]["input"],
                json!({"kind":"scroll","target":"backend:7"})
            );
            assert_eq!(sent[0]["document_id"], "document");
            assert_eq!(sent[0]["focused_agent"], true);
            let mut no_document = scroll(json!({"kind":"scroll","target":"backend:7"}));
            no_document.as_object_mut().unwrap().remove("document_id");
            for bad in [
                no_document,
                scroll(json!({"kind":"scroll","target":"backend:7","delta_y":50})),
                scroll(json!({"kind":"scroll","target":"x"})),
            ] {
                assert!(
                    tool(&browser.router, &browser.token, bad.clone())
                        .await
                        .is_err(),
                    "{bad}"
                );
            }
            assert_eq!(
                host_requests(&browser.root, "input").len(),
                1,
                "refused before the host"
            );
            // The coordinate wheel is unchanged.
            tool(
                &browser.router,
                &browser.token,
                scroll(json!({"kind":"scroll","x":5,"y":6,"delta_x":0,"delta_y":120})),
            )
            .await
            .unwrap();
            assert_eq!(host_requests(&browser.root, "input").len(), 2);
            browser.finish().await;
        })
    });
}

#[test]
fn a_wait_is_joined_from_short_host_slices_and_answers_matched() {
    run_test(|| {
        Box::pin(async {
            let browser = Browser::new("browsertools-wait").await;
            let missed = browser
                .call(json!({"op":"wait","text":"Done","timeout_ms":3100}))
                .await
                .unwrap();
            assert_eq!(missed["matched"], false);
            assert!(missed["waited_ms"].as_u64().unwrap() >= 3100);
            assert!(
                missed["tab"]["tab_id"] == "host-tab-fixture"
                    && missed.get("tabs").is_none()
                    && missed.get("tab_count").is_none(),
                "the final state comes with the answer as the acted tab without repeating an unchanged tab_count"
            );
            let slices: Vec<u64> = host_requests(&browser.root, "wait")
                .iter()
                .map(|params| params["timeout_ms"].as_u64().unwrap())
                .collect();
            assert!(slices.len() >= 3, "{slices:?}");
            assert_eq!(slices[0], 1500, "no host call is held longer than a slice");
            assert!(slices.iter().all(|slice| *slice <= 1500), "{slices:?}");
            std::fs::write(browser.root.join("matched"), "").unwrap();
            let before = host_requests(&browser.root, "wait").len();
            let hit = browser
                .call(json!({"op":"wait","url_contains":"/done","timeout_ms":30000}))
                .await
                .unwrap();
            assert_eq!(hit["matched"], true);
            assert_eq!(
                host_requests(&browser.root, "wait").len(),
                before + 1,
                "a match ends the wait at once"
            );
            for bad in [
                json!({"op":"wait"}),
                json!({"op":"wait","text":"a","node_ref":"backend:1"}),
                json!({"op":"wait","text":"a","timeout_ms":30001}),
            ] {
                assert!(browser.call(bad.clone()).await.is_err(), "{bad}");
            }
            assert_eq!(
                host_requests(&browser.root, "wait").len(),
                before + 1,
                "refused before the host"
            );
            browser.finish().await;
        })
    });
}

#[test]
fn a_save_and_a_wait_never_start_a_stopped_browser() {
    run_test(|| {
        Box::pin(async {
            let browser = Browser::new("browsertools-stopped").await;
            let starts = |root: &std::path::Path| {
                std::fs::read_to_string(root.join("starts")).map_or(0, |text| text.lines().count())
            };
            let started = starts(&browser.root);
            tool(
                &browser.router,
                &browser.token,
                json!({"command":{"op":"stop"}}),
            )
            .await
            .unwrap();
            for command in [
                json!({"op":"save","url":"https://a.example/x.png","path":"x.png"}),
                json!({"op":"wait","text":"Done","timeout_ms":100}),
            ] {
                let error = browser.call(command.clone()).await.unwrap_err().to_string();
                assert!(error.contains("explicitly start"), "{command}: {error}");
            }
            assert_eq!(
                starts(&browser.root),
                started,
                "a read does not undo a stop"
            );
            assert!(host_requests(&browser.root, "save").is_empty());
            assert!(host_requests(&browser.root, "wait").is_empty());
            browser.finish().await;
        })
    });
}

#[test]
fn the_tool_schema_and_description_offer_the_four_reads_in_product_words() {
    run_test(|| {
        Box::pin(async {
            let browser = Browser::new("browsertools-schema").await;
            let spec = browser
                .router
                .runtime_tool_specs_for_auth_token(&browser.token)
                .into_iter()
                .find(|spec| spec.name == "chariox.kernel_browser")
                .unwrap();
            let command = &spec.input_schema["properties"]["command"]["properties"];
            let ops: Vec<&str> = command["op"]["enum"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .collect();
            for op in ["screenshot", "save", "wait", "input"] {
                assert!(ops.contains(&op), "{op} is not an op of the tool: {ops:?}");
            }
            for field in [
                "node_ref",
                "clip",
                "full_page",
                "path",
                "text",
                "url_contains",
                "timeout_ms",
                "url",
            ] {
                assert!(command.get(field).is_some(), "{field} is not in the schema");
            }
            assert!(command["input"]["properties"]["target"]["description"]
                .as_str()
                .unwrap()
                .contains("Scroll"));
            for word in [
                "full_page",
                "save writes",
                "wait ends",
                "scroll with target",
            ] {
                assert!(
                    spec.description.contains(word),
                    "no {word} in the description"
                );
            }
            for name in [
                "Codex",
                "Claude",
                "OpenAI",
                "Chrome",
                "Chromium",
                "computer-use",
            ] {
                assert!(
                    !spec.description.contains(name),
                    "{name} in the agent description"
                );
            }
            browser.finish().await;
        })
    });
}

const LOGO_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

/// A page on loopback: a tall document, an image served only to a request that carries the page's cookie,
/// text that appears later and an address that changes later.
fn serve_page() -> u16 {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let logo = base64::engine::general_purpose::STANDARD
        .decode(LOGO_PNG)
        .unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut request = [0u8; 4096];
            let read = stream.read(&mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..read]).to_string();
            let (head, body): (String, Vec<u8>) = if request.starts_with("GET /logo.png") {
                if request.contains("session=abc") {
                    ("200 OK\r\nContent-Type: image/png".into(), logo.clone())
                } else {
                    (
                        "403 Forbidden\r\nContent-Type: text/plain".into(),
                        b"no session".to_vec(),
                    )
                }
            } else if request.starts_with("GET / ") {
                (
                    "200 OK\r\nContent-Type: text/html\r\nSet-Cookie: session=abc; Path=/".into(),
                    concat!(
                        "<!doctype html><title>reads</title><body style=\"margin:0\">",
                        "<h1 id=\"top\" style=\"margin:0;height:120px\">Top</h1>",
                        "<img id=\"logo\" src=\"/logo.png\" width=\"40\" height=\"30\">",
                        "<div style=\"height:2400px\"></div>",
                        "<p id=\"far\" style=\"margin:0;height:80px;background:#fdc\">Far down</p>",
                        "<div style=\"height:600px\"></div>",
                        "<script>setTimeout(()=>{const p=document.createElement('p');p.textContent='Appeared later';document.body.append(p)},600);",
                        "setTimeout(()=>history.pushState({},'','/pushed/state'),900)</script>"
                    )
                    .as_bytes()
                    .to_vec(),
                )
            } else {
                (
                    "404 Not Found\r\nContent-Type: text/plain".into(),
                    b"none".to_vec(),
                )
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(&body);
        }
    });
    port
}

fn node_ref(snapshot: &Value, id: &str) -> String {
    snapshot["snapshot"]["dom_nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["attributes"]["id"] == id)
        .unwrap_or_else(|| panic!("no node with id {id}"))["node_ref"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Opt-in: the kernel's own host process and a real Chromium (`CHARIOX_KERNEL_BROWSER_EXECUTABLE`,
/// `CHARIOX_KERNEL_BROWSER_HEADLESS=1`, a disposable `TMPDIR` outside `/root`), through the real tool dispatch.
#[test]
#[ignore = "needs a native Chromium and node: see the test's doc comment"]
fn the_agent_reads_work_through_the_kernel_on_a_real_chromium() {
    run_test(|| {
        Box::pin(async {
            let browser = Browser::start("browsertools-real", true).await;
            let port = serve_page();
            let url = format!("http://127.0.0.1:{port}/");
            let opened = tool(
                &browser.router,
                &browser.token,
                json!({"command":{"op":"open","url":url}}),
            )
            .await
            .unwrap()
            .payload;
            let tab = opened["tab_id"].as_str().unwrap().to_string();
            let generation = opened["generation"].as_u64().unwrap();
            let call = |extra: Value| {
                let mut command = json!({"tab_id":tab,"generation":generation});
                for (key, value) in extra.as_object().unwrap() {
                    command[key] = value.clone();
                }
                tool(&browser.router, &browser.token, json!({"command":command}))
            };
            let mut snapshot = Value::Null;
            for _ in 0..50 {
                snapshot = call(json!({"op":"snapshot"})).await.unwrap().payload;
                if snapshot["snapshot"]["dom_nodes"]
                    .as_array()
                    .is_some_and(|nodes| nodes.iter().any(|node| node["attributes"]["id"] == "far"))
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            let (far, logo) = (node_ref(&snapshot, "far"), node_ref(&snapshot, "logo"));
            let image = |payload: Value| {
                let (content, structured) =
                    crate::transport::mcp_server::runtime_tool_content_for_test(payload);
                assert_eq!(content[0]["type"], "image");
                structured
            };
            let clip = image(
                call(json!({"op":"screenshot","clip":{"x":0,"y":0,"width":200,"height":100}}))
                    .await
                    .unwrap()
                    .payload,
            );
            // A screenshot never moves the page: the off-screen node is refused until the agent's admitted scroll.
            assert!(call(json!({"op":"screenshot","node_ref":far}))
                .await
                .is_err());
            let document = snapshot["snapshot"]["document_id"].as_str().unwrap();
            tool(
                &browser.router,
                &browser.token,
                json!({"document_id":document,"command":{"op":"input","tab_id":tab,"generation":generation,"input":{"kind":"scroll","target":far}}}),
            )
            .await
            .unwrap();
            let element = image(
                call(json!({"op":"screenshot","node_ref":far}))
                    .await
                    .unwrap()
                    .payload,
            );
            let page = image(
                call(json!({"op":"screenshot","full_page":true}))
                    .await
                    .unwrap()
                    .payload,
            );
            assert_eq!(element["clip"]["height"], 80);
            assert!(page["page_height"].as_u64().unwrap() >= 3100);
            let saved = call(json!({"op":"save","node_ref":logo,"path":"saved/logo.png"}))
                .await
                .unwrap()
                .payload;
            let by_url =
                call(json!({"op":"save","url":format!("{url}logo.png"),"path":"saved/again.png"}))
                    .await
                    .unwrap()
                    .payload;
            let expected = base64::engine::general_purpose::STANDARD
                .decode(LOGO_PNG)
                .unwrap();
            for (answer, file) in [(&saved, "saved/logo.png"), (&by_url, "saved/again.png")] {
                assert_eq!(answer["path"], file);
                assert_eq!(answer["bytes"], expected.len());
                assert_eq!(answer["mime_type"], "image/png");
                assert_eq!(
                    std::fs::read(browser.workspace.path().join(file)).unwrap(),
                    expected
                );
            }
            assert!(call(
                json!({"op":"save","url":format!("{url}logo.png"),"path":"../escape.png"})
            )
            .await
            .is_err());
            let later = call(json!({"op":"wait","text":"appeared LATER","timeout_ms":5000}))
                .await
                .unwrap()
                .payload;
            let pushed = call(json!({"op":"wait","url_contains":"/pushed/","timeout_ms":5000}))
                .await
                .unwrap()
                .payload;
            let never = call(json!({"op":"wait","text":"never on this page","timeout_ms":1800}))
                .await
                .unwrap()
                .payload;
            assert_eq!(
                (
                    later["matched"].clone(),
                    pushed["matched"].clone(),
                    never["matched"].clone()
                ),
                (json!(true), json!(true), json!(false))
            );
            println!(
                "agent reads through the kernel: {}",
                json!({"clip":[clip["width"],clip["height"]],"element":element["clip"],"page":[page["width"],page["height"],page["page_height"]],
                    "saved":[saved["bytes"],by_url["bytes"]],"waited_ms":[later["waited_ms"],pushed["waited_ms"],never["waited_ms"]]})
            );
            browser.finish().await;
        })
    });
}

#[test]
fn row_552_find_reports_acted_tab_and_unchanged_action_omits_tab_count() {
    run_test(|| {
        Box::pin(async {
            let browser = Browser::new("browsertools-row552").await;
            let found = browser
                .call(json!({"op":"find","query":"","kind":"any"}))
                .await
                .unwrap();
            assert_eq!(
                found["tab_id"], "host-tab-fixture",
                "find must report the acted tab_id: {found}"
            );
            std::fs::write(browser.root.join("matched"), "").unwrap();
            let unchanged = browser
                .call(json!({"op":"wait","text":"fixture","timeout_ms":1000}))
                .await
                .unwrap();
            assert_eq!(unchanged["tab"]["tab_id"], "host-tab-fixture");
            assert!(
                unchanged.get("tab_count").is_none(),
                "unchanged tab count after state baseline must omit tab_count: {unchanged}"
            );
            let opened = tool(
                &browser.router,
                &browser.token,
                json!({"command":{"op":"open","url":"https://example.com/"}}),
            )
            .await
            .unwrap()
            .payload;
            assert_eq!(opened["tab"]["tab_id"], "host-tab-new");
            assert_eq!(opened["tab_count"], 2, "tab count change reports tab_count");
            assert_eq!(
                opened["tabs_changed"]["opened"].as_array().unwrap().len(),
                1
            );
            browser.finish().await;
        })
    });
}

#[test]
fn kernel_browser_tool_guidance_teaches_tab_reuse_and_explicit_new_tab() {
    run_test(|| {
        Box::pin(async {
            let browser = Browser::new("row755-guidance").await;
            let spec = browser
                .router
                .runtime_tool_specs_for_auth_token(&browser.token)
                .into_iter()
                .find(|spec| spec.name == "chariox.kernel_browser")
                .unwrap();
            for phrase in ["Stay in one tab", "navigate", "new_tab:true"] {
                assert!(
                    spec.description.contains(phrase),
                    "missing tab-reuse guidance {phrase:?} in: {}",
                    spec.description
                );
            }
            let command = &spec.input_schema["properties"]["command"]["properties"];
            assert_eq!(command["new_tab"]["type"], "boolean");
            assert!(command["new_tab"]["description"]
                .as_str()
                .unwrap_or("")
                .contains("new tab"));
            browser.finish().await;
        })
    });
}
#[test]
fn agent_open_reuses_its_tab_for_the_same_task_and_honors_explicit_new_tab() {
    run_test(|| {
        Box::pin(async {
            let workspace = crate::test_support::TestWorktree::new("row755-tab-reuse");
            let mut config = DaemonConfig::for_tests();
            config.room_agent_tools = true;
            let mut app = DaemonApp::bootstrap(config).unwrap();
            let (session, agent_a) = crate::app::KernelSessionService::new(&mut app)
                .create_session(workspace.session_request())
                .unwrap();
            let agent_b = spawn_test_agent(&mut app, session.id(), "peer", "dev-stub");
            let token_a = launch_test_provider(
                &mut app,
                session.id(),
                agent_a.id(),
                "dev-stub",
                "dev-stub",
                "default",
            )
            .runtime_mcp_auth_token()
            .unwrap()
            .to_string();
            let token_b = launch_test_provider(
                &mut app,
                session.id(),
                agent_b.id(),
                "dev-stub",
                "dev-stub",
                "default",
            )
            .runtime_mcp_auth_token()
            .unwrap()
            .to_string();
            let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
            let root = std::env::temp_dir().join(format!(
                "chariox-row755-reuse-{:032x}",
                rand::random::<u128>()
            ));
            std::fs::create_dir(&root).unwrap();
            let script = root.join("stateful-controller.sh");
            std::fs::write(
                &script,
                r##"set -eu
root=$1
mkdir -p "$root/tabs"
if [ ! -f "$root/order" ]; then
  printf 'host-tab-owner\n' > "$root/order"
  printf 'https://mail.example/|doc-owner\n' > "$root/tabs/host-tab-owner"
  printf '0\n' > "$root/seq"
fi
next_seq() {
  n=$(cat "$root/seq")
  n=$((n + 1))
  printf '%s\n' "$n" > "$root/seq"
  printf '%s' "$n"
}
tabs_json() {
  out=""
  while IFS= read -r tid; do
    [ -n "$tid" ] || continue
    [ -f "$root/tabs/$tid" ] || continue
    line=$(cat "$root/tabs/$tid")
    url=${line%%|*}
    doc=${line#*|}
    item=$(printf '{"tab_id":"%s","document_id":"%s","url":"%s"}' "$tid" "$doc" "$url")
    if [ -n "$out" ]; then out="$out,$item"; else out="$item"; fi
  done < "$root/order"
  printf '[%s]' "$out"
}
field() {
  rest=${1##*\"$2\":\"}
  if [ "$rest" = "$1" ]; then printf ''; else printf '%s' "${rest%%\"*}"; fi
}
while IFS= read -r request; do
  printf '%s\n' "$request" >> "$root/requests.log"
  id=${request#*:}; id=${id%%,*}
  case "$request" in
    *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
    *'"method":"host.protect"'*|*'"method":"host.downloads.cleanup"'*|*'"method":"host.browser.retire_input"'*|*'"method":"host.revoke_subscriptions"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
    *'"op":"start"'*|*'"op":"state"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":%s}}\n' "$id" "$(tabs_json)" ;;
    *'"op":"open"'*)
      url=$(field "$request" url)
      n=$(next_seq)
      tid="host-tab-$n"
      printf '%s\n' "$tid" >> "$root/order"
      printf '%s|doc-%s\n' "$url" "$n" > "$root/tabs/$tid"
      printf '{"id":%s,"ok":true,"result":{"generation":1,"tab_id":"%s","tabs":%s}}\n' "$id" "$tid" "$(tabs_json)" ;;
    *'"op":"navigate"'*)
      tid=$(field "$request" tab_id)
      url=$(field "$request" url)
      n=$(next_seq)
      printf '%s|doc-nav-%s\n' "$url" "$n" > "$root/tabs/$tid"
      printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":%s}}\n' "$id" "$(tabs_json)" ;;
    *'"op":"close"'*)
      tid=$(field "$request" tab_id)
      rm -f "$root/tabs/$tid"
      grep -vx "$tid" "$root/order" > "$root/order.tmp" || true
      mv "$root/order.tmp" "$root/order"
      printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":%s}}\n' "$id" "$(tabs_json)" ;;
    *'"op":"input"'*)
      act=$(field "$request" _action_id)
      n=$(next_seq)
      tid="host-tab-popup-$n"
      printf '%s\n' "$tid" >> "$root/order"
      printf 'https://site.example/oauth-popup|doc-popup-%s\n' "$n" > "$root/tabs/$tid"
      printf '{"id":%s,"ok":true,"result":{"generation":1,"_tab_creation_actions":{"%s":"%s"},"tabs":%s}}\n' "$id" "$tid" "$act" "$(tabs_json)" ;;
    *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
  esac
done
"##,
            )
            .unwrap();
            let owner = agent_a.owner_user_id().to_string();
            let runtime_state = router.runtime_state();
            let host = runtime_state.kernel_browser_host_for_test();
            host.install_fixture_backend(&owner, &script, &root);
            host.protected_request(
                &owner,
                None,
                "host.browser",
                json!({"op":"start"}),
                json!({"unknown":false,"values":[],"targets":[]}),
            )
            .unwrap();

            tool_named(&router, &token_a, "chariox.load_kernel_browser", json!({}))
                .await
                .unwrap();
            tool_named(&router, &token_b, "chariox.load_kernel_browser", json!({}))
                .await
                .unwrap();

            // Start: 1 pre-existing owner tab.
            let initial = tool(&router, &token_a, json!({"command":{"op":"state"}}))
                .await
                .unwrap()
                .payload;
            let start_tabs = initial["tabs"].as_array().unwrap().len();
            assert_eq!(start_tabs, 1);

            // Step A: sign in to site -> agent opens 1 tab of its own, leaving the owner's tab alone.
            let login = tool(
                &router,
                &token_a,
                json!({"command":{"op":"open","url":"https://site.example/login"}}),
            )
            .await
            .unwrap()
            .payload;
            let agent_tab = login["tab_id"].as_str().unwrap().to_string();
            assert_eq!(agent_tab, "host-tab-1");
            assert_eq!(login["tab_count"], start_tabs + 1);

            // Step B: go to token settings via open -> reuses the agent's tab instead of spawning another.
            let tokens = tool(
                &router,
                &token_a,
                json!({"command":{"op":"open","url":"https://site.example/settings/tokens"}}),
            )
            .await
            .unwrap()
            .payload;
            assert_eq!(tokens["tab_id"], agent_tab);
            assert_eq!(tokens["tab"]["tab_id"], agent_tab);
            assert_eq!(tokens["tab"]["url"], "https://site.example/settings/tokens");
            assert!(
                tokens.get("tab_count").is_none(),
                "reusing the tab leaves tab_count unchanged and omitted: {tokens}"
            );
            assert!(
                tokens.get("tabs_changed").is_none(),
                "reusing the tab opens no extra tab: {tokens}"
            );

            // Step C: create token page via open -> STILL reuses the same tab (started + 1 at most).
            let create = tool(
                &router,
                &token_a,
                json!({"command":{"op":"open","url":"https://site.example/settings/tokens/new"}}),
            )
            .await
            .unwrap()
            .payload;
            assert_eq!(create["tab_id"], agent_tab);
            assert!(
                create.get("tab_count").is_none(),
                "reusing the tab leaves tab_count unchanged and omitted: {create}"
            );

            // Owner's original tab is untouched; total tabs = start_tabs + 1.
            let mid = tool(&router, &token_a, json!({"command":{"op":"state"}}))
                .await
                .unwrap()
                .payload;
            let mid_tabs = mid["tabs"].as_array().unwrap();
            assert_eq!(mid_tabs.len(), start_tabs + 1);
            assert_eq!(mid_tabs[0]["tab_id"], "host-tab-owner");
            assert_eq!(mid_tabs[0]["url"], "https://mail.example/");
            assert_eq!(mid_tabs[1]["tab_id"], agent_tab);
            assert_eq!(
                mid_tabs[1]["url"],
                "https://site.example/settings/tokens/new"
            );

            // Explicit new_tab:true DOES open a second tab when requested.
            let extra = tool(
                &router,
                &token_a,
                json!({"command":{"op":"open","url":"https://docs.example/","new_tab":true}}),
            )
            .await
            .unwrap()
            .payload;
            let second_tab = extra["tab_id"].as_str().unwrap().to_string();
            assert_ne!(second_tab, agent_tab);
            assert_eq!(extra["tab_count"], start_tabs + 2);

            // A subsequent plain open reuses the agent's latest tab (second_tab), not opening a 3rd.
            let reused_second = tool(
                &router,
                &token_a,
                json!({"command":{"op":"open","url":"https://docs.example/api"}}),
            )
            .await
            .unwrap()
            .payload;
            assert_eq!(reused_second["tab_id"], second_tab);
            assert_eq!(reused_second["tab"]["url"], "https://docs.example/api");
            assert!(
                reused_second.get("tab_count").is_none(),
                "reusing second_tab leaves tab_count unchanged and omitted: {reused_second}"
            );

            // Closing second_tab makes the next plain open fall back to agent_tab.
            tool(
                &router,
                &token_a,
                json!({"command":{"op":"close","tab_id":second_tab,"generation":1}}),
            )
            .await
            .unwrap();
            let fallback = tool(
                &router,
                &token_a,
                json!({"command":{"op":"open","url":"https://site.example/done"}}),
            )
            .await
            .unwrap()
            .payload;
            assert_eq!(fallback["tab_id"], agent_tab);
            assert!(
                fallback.get("tab_count").is_none(),
                "falling back to agent_tab leaves tab_count unchanged and omitted: {fallback}"
            );

            // A popup link clicked via input still opens a new tab normally.
            let doc_id = fallback["tab"]["document_id"].as_str().unwrap().to_string();
            let clicked = tool(
                &router,
                &token_a,
                json!({"document_id":doc_id,"command":{"op":"input","tab_id":agent_tab,"generation":1,"input":{"kind":"click","x":10,"y":10}}}),
            )
            .await
            .unwrap()
            .payload;
            assert_eq!(clicked["tab_count"], start_tabs + 2);

            // A different agent (agent B) gets its own tab instead of overwriting agent A's tab.
            let peer_open = tool(
                &router,
                &token_b,
                json!({"command":{"op":"open","url":"https://peer.example/"}}),
            )
            .await
            .unwrap()
            .payload;
            assert_ne!(peer_open["tab_id"], agent_tab);
            assert_eq!(peer_open["tab_count"], start_tabs + 3);

            // A human/terminal open still opens a new tab unconditionally.
            let human_open = host
                .protected_request(
                    &owner,
                    None,
                    "host.browser",
                    json!({"op":"open","url":"https://human.example/"}),
                    json!({"unknown":false,"values":[],"targets":[]}),
                )
                .unwrap();
            assert_eq!(human_open["tabs"].as_array().unwrap().len(), start_tabs + 4);

            // Verify the host controller received `navigate` (not `open`) for the reused calls.
            let host_navs = host_requests(&root, "navigate");
            let nav_urls: Vec<&str> = host_navs
                .iter()
                .filter_map(|req| req["url"].as_str())
                .collect();
            assert_eq!(
                nav_urls,
                vec![
                    "https://site.example/settings/tokens",
                    "https://site.example/settings/tokens/new",
                    "https://docs.example/api",
                    "https://site.example/done",
                ]
            );
            // Controller never receives the agent-only `new_tab` field.
            for req in host_requests(&root, "open") {
                assert!(
                    req.get("new_tab").is_none(),
                    "new_tab must stay kernel-side: {req}"
                );
            }

            router.runtime_state().shutdown_cleanup().await.unwrap();
            std::fs::remove_dir_all(&root).unwrap();
        })
    });
}

#[test]
fn agent_open_after_its_tab_closed_outside_the_kernel_opens_the_page() {
    run_test(|| {
        Box::pin(async {
            let workspace = crate::test_support::TestWorktree::new("row755-tab-closed-outside");
            let mut config = DaemonConfig::for_tests();
            config.room_agent_tools = true;
            let mut app = DaemonApp::bootstrap(config).unwrap();
            let (session, agent) = crate::app::KernelSessionService::new(&mut app)
                .create_session(workspace.session_request())
                .unwrap();
            let token = launch_test_provider(
                &mut app,
                session.id(),
                agent.id(),
                "dev-stub",
                "dev-stub",
                "default",
            )
            .runtime_mcp_auth_token()
            .unwrap()
            .to_string();
            let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
            let root = std::env::temp_dir().join(format!(
                "chariox-row755-closed-{:032x}",
                rand::random::<u128>()
            ));
            std::fs::create_dir(&root).unwrap();
            let script = root.join("stateful-controller.sh");
            // The controller refuses a navigate to a Tab it no longer has, as the real one does.
            std::fs::write(
                &script,
                r##"set -eu
root=$1
mkdir -p "$root/tabs"
if [ ! -f "$root/order" ]; then
  printf 'host-tab-owner\n' > "$root/order"
  printf 'https://mail.example/|doc-owner\n' > "$root/tabs/host-tab-owner"
  printf '0\n' > "$root/seq"
fi
next_seq() {
  n=$(cat "$root/seq")
  n=$((n + 1))
  printf '%s\n' "$n" > "$root/seq"
  printf '%s' "$n"
}
tabs_json() {
  out=""
  while IFS= read -r tid; do
    [ -n "$tid" ] || continue
    [ -f "$root/tabs/$tid" ] || continue
    line=$(cat "$root/tabs/$tid")
    url=${line%%|*}
    doc=${line#*|}
    item=$(printf '{"tab_id":"%s","document_id":"%s","url":"%s"}' "$tid" "$doc" "$url")
    if [ -n "$out" ]; then out="$out,$item"; else out="$item"; fi
  done < "$root/order"
  printf '[%s]' "$out"
}
field() {
  rest=${1##*\"$2\":\"}
  if [ "$rest" = "$1" ]; then printf ''; else printf '%s' "${rest%%\"*}"; fi
}
while IFS= read -r request; do
  printf '%s\n' "$request" >> "$root/requests.log"
  id=${request#*:}; id=${id%%,*}
  case "$request" in
    *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
    *'"method":"host.protect"'*|*'"method":"host.downloads.cleanup"'*|*'"method":"host.browser.retire_input"'*|*'"method":"host.revoke_subscriptions"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
    *'"op":"start"'*|*'"op":"state"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":%s}}\n' "$id" "$(tabs_json)" ;;
    *'"op":"open"'*)
      url=$(field "$request" url)
      n=$(next_seq)
      tid="host-tab-$n"
      printf '%s\n' "$tid" >> "$root/order"
      printf '%s|doc-%s\n' "$url" "$n" > "$root/tabs/$tid"
      printf '{"id":%s,"ok":true,"result":{"generation":1,"tab_id":"%s","tabs":%s}}\n' "$id" "$tid" "$(tabs_json)" ;;
    *'"op":"navigate"'*)
      tid=$(field "$request" tab_id)
      if [ ! -f "$root/tabs/$tid" ]; then
        printf '{"id":%s,"ok":false,"error":{"code":"stale_reference","message":"User-domain request refused (reason=stale_reference)"}}\n' "$id"
        continue
      fi
      url=$(field "$request" url)
      n=$(next_seq)
      printf '%s|doc-nav-%s\n' "$url" "$n" > "$root/tabs/$tid"
      printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":%s}}\n' "$id" "$(tabs_json)" ;;
    *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
  esac
done
"##,
            )
            .unwrap();
            let owner = agent.owner_user_id().to_string();
            let runtime_state = router.runtime_state();
            let host = runtime_state.kernel_browser_host_for_test();
            host.install_fixture_backend(&owner, &script, &root);
            host.protected_request(
                &owner,
                None,
                "host.browser",
                json!({"op":"start"}),
                json!({"unknown":false,"values":[],"targets":[]}),
            )
            .unwrap();
            tool_named(&router, &token, "chariox.load_kernel_browser", json!({}))
                .await
                .unwrap();

            let login = tool(
                &router,
                &token,
                json!({"command":{"op":"open","url":"https://site.example/login"}}),
            )
            .await
            .unwrap()
            .payload;
            let agent_tab = login["tab_id"].as_str().unwrap().to_string();
            assert_eq!(agent_tab, "host-tab-1");

            // The person closes the agent's Tab in Chrome: no kernel reply sees it go.
            std::fs::remove_file(root.join("tabs").join(&agent_tab)).unwrap();

            // The agent's next open still opens its page, in a new Tab.
            let next = tool(
                &router,
                &token,
                json!({"command":{"op":"open","url":"https://site.example/settings/tokens"}}),
            )
            .await
            .expect("an open after the agent's Tab closed outside the kernel opens the page")
            .payload;
            assert_ne!(next["tab_id"], agent_tab);
            assert_eq!(next["tab"]["url"], "https://site.example/settings/tokens");
            assert!(
                next.get("tab_count").is_none(),
                "replacing the closed tab keeps the total count at 2 (omitted): {next}"
            );
            assert_eq!(next["tabs_changed"]["closed"], json!([agent_tab]));
            assert_eq!(next["tabs_changed"]["opened"].as_array().unwrap().len(), 1);
            assert!(
                host_requests(&root, "navigate").is_empty(),
                "the closed Tab is never navigated"
            );

            // With its Tab live again, a later open still reuses it.
            let again = tool(
                &router,
                &token,
                json!({"command":{"op":"open","url":"https://site.example/settings/tokens/new"}}),
            )
            .await
            .unwrap()
            .payload;
            assert_eq!(again["tab_id"], next["tab_id"]);
            assert!(
                again.get("tab_count").is_none(),
                "reusing the replacement tab keeps tab_count unchanged and omitted: {again}"
            );
            let final_state = tool(&router, &token, json!({"command":{"op":"state"}}))
                .await
                .unwrap()
                .payload;
            assert_eq!(final_state["tabs"].as_array().unwrap().len(), 2);

            router.runtime_state().shutdown_cleanup().await.unwrap();
            std::fs::remove_dir_all(&root).unwrap();
        })
    });
}

#[test]
fn agent_open_skips_tabs_with_pending_or_claimed_owner_handoff() {
    run_test(|| {
        Box::pin(async {
            let workspace = crate::test_support::TestWorktree::new("row755-handoff-reuse");
            let mut config = DaemonConfig::for_tests();
            config.room_agent_tools = true;
            let mut app = DaemonApp::bootstrap(config).unwrap();
            let (session, agent_a) = crate::app::KernelSessionService::new(&mut app)
                .create_session(workspace.session_request())
                .unwrap();
            let token_a = launch_test_provider(
                &mut app,
                session.id(),
                agent_a.id(),
                "dev-stub",
                "dev-stub",
                "default",
            )
            .runtime_mcp_auth_token()
            .unwrap()
            .to_string();
            let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
            let root = std::env::temp_dir().join(format!(
                "chariox-row755-handoff-{:032x}",
                rand::random::<u128>()
            ));
            std::fs::create_dir(&root).unwrap();
            let script = root.join("stateful-controller.sh");
            std::fs::write(
                &script,
                r##"set -eu
root=$1
mkdir -p "$root/tabs"
if [ ! -f "$root/order" ]; then
  printf 'host-tab-owner\n' > "$root/order"
  printf 'https://mail.example/|doc-owner\n' > "$root/tabs/host-tab-owner"
  printf '0\n' > "$root/seq"
fi
next_seq() {
  n=$(cat "$root/seq")
  n=$((n + 1))
  printf '%s\n' "$n" > "$root/seq"
  printf '%s' "$n"
}
tabs_json() {
  out=""
  while IFS= read -r tid; do
    [ -n "$tid" ] || continue
    [ -f "$root/tabs/$tid" ] || continue
    line=$(cat "$root/tabs/$tid")
    url=${line%%|*}
    doc=${line#*|}
    item=$(printf '{"tab_id":"%s","document_id":"%s","url":"%s"}' "$tid" "$doc" "$url")
    if [ -n "$out" ]; then out="$out,$item"; else out="$item"; fi
  done < "$root/order"
  printf '[%s]' "$out"
}
field() {
  rest=${1##*\"$2\":\"}
  if [ "$rest" = "$1" ]; then printf ''; else printf '%s' "${rest%%\"*}"; fi
}
while IFS= read -r request; do
  printf '%s\n' "$request" >> "$root/requests.log"
  id=${request#*:}; id=${id%%,*}
  case "$request" in
    *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
    *'"method":"host.protect"'*|*'"method":"host.downloads.cleanup"'*|*'"method":"host.browser.retire_input"'*|*'"method":"host.revoke_subscriptions"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
    *'"op":"start"'*|*'"op":"state"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":%s}}\n' "$id" "$(tabs_json)" ;;
    *'"op":"open"'*)
      url=$(field "$request" url)
      n=$(next_seq)
      tid="host-tab-$n"
      printf '%s\n' "$tid" >> "$root/order"
      printf '%s|doc-%s\n' "$url" "$n" > "$root/tabs/$tid"
      printf '{"id":%s,"ok":true,"result":{"generation":1,"tab_id":"%s","tabs":%s}}\n' "$id" "$tid" "$(tabs_json)" ;;
    *'"op":"navigate"'*)
      tid=$(field "$request" tab_id)
      url=$(field "$request" url)
      n=$(next_seq)
      printf '%s|doc-nav-%s\n' "$url" "$n" > "$root/tabs/$tid"
      printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":%s}}\n' "$id" "$(tabs_json)" ;;
    *'"op":"close"'*)
      tid=$(field "$request" tab_id)
      rm -f "$root/tabs/$tid"
      grep -vx "$tid" "$root/order" > "$root/order.tmp" || true
      mv "$root/order.tmp" "$root/order"
      printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":%s}}\n' "$id" "$(tabs_json)" ;;
    *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
  esac
done
"##,
            )
            .unwrap();
            let owner = agent_a.owner_user_id().to_string();
            let runtime_state = router.runtime_state();
            let host = runtime_state.kernel_browser_host_for_test();
            host.install_fixture_backend(&owner, &script, &root);
            host.protected_request(
                &owner,
                None,
                "host.browser",
                json!({"op":"start"}),
                json!({"unknown":false,"values":[],"targets":[]}),
            )
            .unwrap();
            tool_named(&router, &token_a, "chariox.load_kernel_browser", json!({}))
                .await
                .unwrap();

            let make_handoff = |tab_id: &str| crate::session::RuntimeHandoff {
                kind: crate::session::HandoffKind::Click,
                reason: crate::session::HandoffReason::HumanVerification,
                agent_id: agent_a.id().to_string(),
                task_id: "task-row755".into(),
                obligation_id: format!("obligation-{:016x}", rand::random::<u64>()),
                explanation: "Complete human verification".into(),
                target: crate::session::HandoffTarget {
                    tab_id: tab_id.into(),
                    generation: 1,
                    document_id: "doc-1".into(),
                    node_ref: "backend:7".into(),
                    origin: "https://site.example".into(),
                    path: "/verify".into(),
                    label: "Continue".into(),
                },
                change: vec![],
                expires_at_ms: crate::session::unix_epoch_ms() + 900_000,
                save_to_vault_offered: false,
            };

            // 1. Agent opens its first tab (host-tab-1) and registers a PENDING owner hand-off on it.
            let first = tool(
                &router,
                &token_a,
                json!({"command":{"op":"open","url":"https://site.example/verify"}}),
            )
            .await
            .unwrap()
            .payload;
            let handoff_tab = first["tab_id"].as_str().unwrap().to_string();
            assert_eq!(handoff_tab, "host-tab-1");

            let handoff_id = runtime_state
                .register_handoff_for_test(session.id(), &owner, make_handoff(&handoff_tab))
                .await;

            // Agent calls `open` without `new_tab`: must NOT reuse/navigate the pending hand-off tab;
            // since it owns no other tab, it must open a fresh tab instead.
            let second = tool(
                &router,
                &token_a,
                json!({"command":{"op":"open","url":"https://docs.example/a"}}),
            )
            .await
            .unwrap()
            .payload;
            let free_tab = second["tab_id"].as_str().unwrap().to_string();
            assert_ne!(
                free_tab, handoff_tab,
                "open without new_tab must not reuse a tab with a pending owner hand-off"
            );
            assert!(
                host_requests(&root, "navigate").is_empty(),
                "pending hand-off tab must never be navigated by open reuse"
            );

            // 2. Owner CLAIMS the hand-off (in-flight). `pending_handoff_tabs` no longer lists
            // handoff_tab, yet MP-11 A07 still reserves it while the claim guard is held.
            let claim_guard =
                runtime_state.claim_handoff_for_test(session.id(), &handoff_id, &owner);
            assert!(
                !runtime_state
                    .pending_handoff_tabs_for_test(&owner)
                    .contains(&handoff_tab),
                "claimed hand-off leaves pending_handoff_tabs"
            );

            // Make handoff_tab the agent's ONLY tab by closing free_tab, then call `open` without
            // `new_tab`: must STILL skip the claimed hand-off tab and open a new tab.
            tool(
                &router,
                &token_a,
                json!({"command":{"op":"close","tab_id":free_tab,"generation":1}}),
            )
            .await
            .unwrap();
            let during_claim = tool(
                &router,
                &token_a,
                json!({"command":{"op":"open","url":"https://docs.example/during-claim"}}),
            )
            .await
            .unwrap()
            .payload;
            let claim_fallback_tab = during_claim["tab_id"].as_str().unwrap().to_string();
            assert_ne!(
                claim_fallback_tab, handoff_tab,
                "open without new_tab must not reuse a tab with a claimed owner hand-off"
            );
            assert!(
                host_requests(&root, "navigate").is_empty(),
                "claimed hand-off tab must never be navigated by open reuse"
            );

            // 3. With a pending hand-off on the agent's LATEST tab (claim_fallback_tab) and
            // handoff_tab unreserved, open falls back to handoff_tab.
            drop(claim_guard);
            let _latest_handoff_id = runtime_state
                .register_handoff_for_test(session.id(), &owner, make_handoff(&claim_fallback_tab))
                .await;
            let fallback = tool(
                &router,
                &token_a,
                json!({"command":{"op":"open","url":"https://site.example/fallback"}}),
            )
            .await
            .unwrap()
            .payload;
            assert_eq!(
                fallback["tab_id"], handoff_tab,
                "when the latest tab has a pending hand-off, open falls back to another unreserved agent tab"
            );

            // 4. Now handoff_tab is the agent's LATEST tab. Open a second unreserved tab, make
            // handoff_tab latest again, then register & CLAIM a hand-off on handoff_tab: open
            // without new_tab must skip the claimed latest tab and fall back to the unreserved tab.
            let unreserved_open = tool(
                &router,
                &token_a,
                json!({"command":{"op":"open","url":"https://site.example/spare","new_tab":true}}),
            )
            .await
            .unwrap()
            .payload;
            let spare_tab = unreserved_open["tab_id"].as_str().unwrap().to_string();
            tool(
                &router,
                &token_a,
                json!({"command":{"op":"navigate","tab_id":handoff_tab,"generation":1,"url":"https://site.example/before-claim"}}),
            )
            .await
            .unwrap();
            let claimed_latest_id = runtime_state
                .register_handoff_for_test(session.id(), &owner, make_handoff(&handoff_tab))
                .await;
            let claimed_latest_guard =
                runtime_state.claim_handoff_for_test(session.id(), &claimed_latest_id, &owner);
            assert!(
                !runtime_state
                    .pending_handoff_tabs_for_test(&owner)
                    .contains(&handoff_tab),
                "claimed latest hand-off leaves pending_handoff_tabs"
            );
            let fallback_during_claim = tool(
                &router,
                &token_a,
                json!({"command":{"op":"open","url":"https://site.example/fallback-claim"}}),
            )
            .await
            .unwrap()
            .payload;
            assert_eq!(
                fallback_during_claim["tab_id"], spare_tab,
                "when the latest tab has a claimed hand-off, open falls back to another unreserved agent tab"
            );
            drop(claimed_latest_guard);

            // Verify both reserved tabs were never mutated while reserved.
            let final_state = tool(&router, &token_a, json!({"command":{"op":"state"}}))
                .await
                .unwrap()
                .payload;
            let tabs = final_state["tabs"].as_array().unwrap();
            let preserved_pending = tabs
                .iter()
                .find(|tab| tab["tab_id"] == claim_fallback_tab)
                .unwrap();
            assert_eq!(
                preserved_pending["url"],
                "https://docs.example/during-claim"
            );
            let preserved_claimed = tabs
                .iter()
                .find(|tab| tab["tab_id"] == handoff_tab)
                .unwrap();
            assert_eq!(
                preserved_claimed["url"],
                "https://site.example/before-claim"
            );

            router.runtime_state().shutdown_cleanup().await.unwrap();
            std::fs::remove_dir_all(&root).unwrap();
        })
    });
}

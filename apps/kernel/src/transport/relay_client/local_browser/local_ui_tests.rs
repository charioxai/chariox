// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::local::{ListSessionsRequest, LocalDaemonRequest, LocalDaemonResponse};
use crate::transport::relay_client::local_browser::tests::{large_stack, Browser, Kernel};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

#[path = "local_ui_sign_in_tests.rs"]
mod sign_in;

fn make_ui_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("ui tempdir");
    std::fs::write(
        dir.path().join("index.html"),
        "<!doctype html><html lang=\"en\"><body>chariox-local-ui</body></html>",
    )
    .expect("write index.html");
    std::fs::create_dir_all(dir.path().join("assets").join("app-view-host"))
        .expect("mkdir app-view-host");
    std::fs::create_dir_all(dir.path().join("assets").join("visual-host"))
        .expect("mkdir visual-host");
    std::fs::write(
        dir.path().join("assets").join("app.js"),
        "console.log('local-ui');",
    )
    .expect("write app.js");
    std::fs::write(
        dir.path()
            .join("assets")
            .join("app-view-host")
            .join("host.html"),
        "<!doctype html><html><head><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'\"></head><body>app-view-host</body></html>",
    )
    .expect("write app-view-host/host.html");
    std::fs::write(
        dir.path()
            .join("assets")
            .join("app-view-host")
            .join("trusted-host.html"),
        "<!doctype html><html><body>trusted-app-view-host</body></html>",
    )
    .expect("write app-view-host/trusted-host.html");
    std::fs::write(
        dir.path()
            .join("assets")
            .join("visual-host")
            .join("host.html"),
        "<!doctype html><html><body>visual-host</body></html>",
    )
    .expect("write visual-host/host.html");
    dir
}

async fn raw_http(port: u16, request: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect loopback");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .await
        .expect("read response");
    String::from_utf8(response).expect("utf8 response")
}

fn parse_http_status(raw: &str) -> u16 {
    raw.lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .expect("status line")
}

fn parse_http_body(raw: &str) -> &str {
    raw.split_once("\r\n\r\n")
        .map(|(_, body)| body)
        .expect("http body separator")
}

fn parse_cookie(raw: &str) -> String {
    for line in raw.lines() {
        if let Some(rest) = line
            .strip_prefix("set-cookie:")
            .or_else(|| line.strip_prefix("Set-Cookie:"))
        {
            return rest.trim().split(';').next().expect("cookie kv").to_owned();
        }
    }
    panic!("missing set-cookie header in:\n{raw}");
}

async fn mint_ticket(port: u16, secret: &str) -> String {
    let req = format!(
        "POST {LOCAL_UI_TICKET_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{LOCAL_UI_OWNER_HEADER}: {secret}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let resp = raw_http(port, &req).await;
    assert_eq!(parse_http_status(&resp), 200, "{resp}");
    let body: serde_json::Value = serde_json::from_str(parse_http_body(&resp)).expect("json");
    body["ticket"].as_str().expect("ticket").to_owned()
}

/// Sends a boot ticket as the page does.
async fn post_ticket(port: u16, ticket: &str) -> String {
    let body = serde_json::json!({ "ticket": ticket }).to_string();
    raw_http(
        port,
        &format!(
            "POST {LOCAL_UI_SESSION_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    )
    .await
}

async fn redeem_ticket(port: u16, ticket: &str) -> (String, serde_json::Value) {
    let body = serde_json::json!({ "ticket": ticket }).to_string();
    let req = format!(
        "POST {LOCAL_UI_SESSION_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let resp = raw_http(port, &req).await;
    assert_eq!(parse_http_status(&resp), 200, "{resp}");
    assert!(
        resp.to_ascii_lowercase().contains("httponly")
            && resp.to_ascii_lowercase().contains("samesite=strict"),
        "expected HttpOnly; SameSite=Strict cookie in:\n{resp}"
    );
    let cookie = parse_cookie(&resp);
    let payload: serde_json::Value = serde_json::from_str(parse_http_body(&resp)).expect("json");
    (cookie, payload)
}

async fn connect_mode_a_ws(
    port: u16,
    cookie: &str,
    ws_nonce: &str,
    browser: &Browser,
    kernel_public_key: &str,
) -> (
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    serde_json::Value,
) {
    let ws_url = format!("ws://127.0.0.1:{port}{LOCAL_BROWSER_PATH}");
    let mut request = ws_url.into_client_request().expect("ws request");
    request.headers_mut().insert(
        "Origin",
        HeaderValue::from_str(&format!("http://127.0.0.1:{port}")).unwrap(),
    );
    request
        .headers_mut()
        .insert("Cookie", HeaderValue::from_str(cookie).unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("mode A ws upgrade");
    let challenge_text = match socket.next().await.expect("challenge").expect("ws ok") {
        Message::Text(text) => text,
        other => panic!("unexpected challenge frame: {other:?}"),
    };
    let challenge: serde_json::Value = serde_json::from_str(&challenge_text).unwrap();
    assert_eq!(challenge["kind"], "local_challenge", "{challenge}");
    let proof_plain = serde_json::to_vec(&serde_json::json!({
        "grant": ws_nonce,
        "challenge": challenge["challenge"],
        "origin": format!("http://127.0.0.1:{port}"),
        "kernel_id": challenge["kernel_id"],
        "endpoint_epoch": challenge["endpoint_epoch"],
    }))
    .unwrap();
    let encrypted = relay_crypto::encrypt_payload_for_peer(
        &browser.private_key,
        kernel_public_key,
        &proof_plain,
    )
    .unwrap();
    let connect_frame = serde_json::json!({
        "kind": "local_connect",
        "proof": encrypted,
    });
    socket
        .send(Message::Text(connect_frame.to_string().into()))
        .await
        .unwrap();
    let verdict_text = match socket.next().await.expect("verdict").expect("ws ok") {
        Message::Text(text) => text,
        other => panic!("unexpected verdict frame: {other:?}"),
    };
    let verdict: serde_json::Value = serde_json::from_str(&verdict_text).unwrap();
    (socket, verdict)
}

#[test]
fn unified_mode_a_works_with_zero_cloud_enrollment_and_supports_reload() {
    large_stack(async {
        let kernel = Kernel::new();
        // Remove Cloud pairing completely so Mode A proves zero-Cloud operation.
        kernel.clear_cloud_pairing();
        let ui_dir = make_ui_dir();
        let endpoint_dir = tempfile::tempdir().expect("endpoint tempdir");
        let endpoint_path = endpoint_dir.path().join("local-ui.json");
        let handle = kernel
            .direct
            .enable_local_ui(ui_dir.path().to_path_buf(), endpoint_path.clone())
            .await
            .expect("enable local ui");
        let port = handle.port();

        // 0600 endpoint file exists and works with CLI ticket helper.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = std::fs::symlink_metadata(&endpoint_path).unwrap();
            assert_eq!(meta.mode() & 0o777, 0o600);
        }
        let cli_ticket =
            mint_local_ui_ticket_from_endpoint(Some(&endpoint_path)).expect("cli ticket mint");
        assert!(cli_ticket["ticket"].as_str().is_some_and(|t| !t.is_empty()));

        // Static HTML carries strict CSP locked to this loopback port.
        let index_resp = raw_http(
            port,
            &format!(
                "GET /terminal HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(parse_http_status(&index_resp), 200, "{index_resp}");
        assert!(index_resp.contains("chariox-local-ui"));
        assert!(
            index_resp
                .to_ascii_lowercase()
                .contains(&format!("connect-src 'self' ws://127.0.0.1:{port}")),
            "expected loopback CSP in:\n{index_resp}"
        );

        // GET /v1/local-ui/session without cookie -> 401.
        let unauth = raw_http(
            port,
            &format!("GET {LOCAL_UI_SESSION_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert_eq!(parse_http_status(&unauth), 401, "{unauth}");

        // Mint + redeem single-use boot ticket -> cookie + ws_nonce pointing at /v1/browser.
        let ticket = mint_ticket(port, handle.owner_secret()).await;
        let (cookie, bootstrap) = redeem_ticket(port, &ticket).await;
        assert_eq!(
            bootstrap["ws_url"],
            format!("ws://127.0.0.1:{port}{LOCAL_BROWSER_PATH}")
        );
        let ws_nonce = bootstrap["ws_nonce"].as_str().unwrap().to_owned();
        let daemon_pub = bootstrap["daemon_public_key"].as_str().unwrap().to_owned();
        let kernel_id = bootstrap["kernel_id"].as_str().unwrap().to_owned();

        // Page reload check: GET /v1/local-ui/session with cookie succeeds.
        let reload_resp = raw_http(
            port,
            &format!(
                "GET {LOCAL_UI_SESSION_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nSec-Fetch-Site: same-origin\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(parse_http_status(&reload_resp), 200, "{reload_resp}");
        let reload_json: serde_json::Value =
            serde_json::from_str(parse_http_body(&reload_resp)).unwrap();
        assert_eq!(reload_json["kernel_id"], kernel_id);

        // Ticket cannot be reused: the page has its session.
        let reuse_body = serde_json::json!({ "ticket": ticket }).to_string();
        let reuse_resp = raw_http(
            port,
            &format!(
                "POST {LOCAL_UI_SESSION_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reuse_body}",
                reuse_body.len()
            ),
        )
        .await;
        assert_eq!(parse_http_status(&reuse_resp), 403, "{reuse_resp}");

        // Upgrade ws://127.0.0.1:<port>/v1/browser and dispatch an encrypted ListSessions RPC.
        let browser = Browser::new();
        let (mut socket, verdict) =
            connect_mode_a_ws(port, &cookie, &ws_nonce, &browser, &daemon_pub).await;
        assert_eq!(verdict["kind"], "local_connected", "{verdict}");

        let rpc_plain =
            serde_json::to_vec(&LocalDaemonRequest::ListSessions(ListSessionsRequest)).unwrap();
        let rpc_enc =
            relay_crypto::encrypt_payload_for_peer(&browser.private_key, &daemon_pub, &rpc_plain)
                .unwrap();
        let frame = RelayEnvelope::ClientRequest {
            request_id: "mode-a-list".to_owned(),
            target: ClientTarget {
                daemon_id: Some(kernel_id.clone()),
                daemon_alias: None,
            },
            encrypted_request: rpc_enc,
        };
        socket
            .send(Message::Text(serde_json::to_string(&frame).unwrap().into()))
            .await
            .unwrap();
        let reply_text = match socket.next().await.expect("reply").expect("ws ok") {
            Message::Text(text) => text,
            other => panic!("unexpected reply: {other:?}"),
        };
        let reply: RelayEnvelope = serde_json::from_str(&reply_text).unwrap();
        let RelayEnvelope::ClientResponse {
            request_id,
            encrypted_response: Some(enc_resp),
            error: None,
        } = reply
        else {
            panic!("expected successful ClientResponse, got {reply:?}");
        };
        assert_eq!(request_id, "mode-a-list");
        let dec =
            relay_crypto::decrypt_payload_for_private_key(&browser.private_key, &enc_resp).unwrap();
        let parsed: LocalDaemonResponse = serde_json::from_slice(&dec.plaintext).unwrap();
        assert!(matches!(parsed, LocalDaemonResponse::SessionsListed { .. }));

        // Dropping handle removes the 0600 endpoint file.
        drop(handle);
        assert!(!endpoint_path.exists());
    });
}

#[test]
fn unified_listener_serves_mode_a_and_mode_b_on_same_port_and_path() {
    large_stack(async {
        let kernel = Kernel::new();
        let ui_dir = make_ui_dir();
        let endpoint_dir = tempfile::tempdir().expect("endpoint tempdir");
        let handle = kernel
            .direct
            .enable_local_ui(
                ui_dir.path().to_path_buf(),
                endpoint_dir.path().join("local-ui.json"),
            )
            .await
            .expect("enable local ui");
        let port = handle.port();

        // Mode B (paired Cloud origin) mints a grant on the EXACT SAME port and /v1/browser path.
        let cloud_browser = Browser::new();
        let grant = kernel
            .mint(&cloud_browser, cloud_browser.identity())
            .await
            .expect("mode B grant");
        assert_eq!(
            grant.endpoint,
            format!("ws://127.0.0.1:{port}{LOCAL_BROWSER_PATH}")
        );

        // Connect Mode A client (self-origin + cookie) on /v1/browser.
        let local_browser = Browser::new();
        let ticket = mint_ticket(port, handle.owner_secret()).await;
        let (cookie, bootstrap) = redeem_ticket(port, &ticket).await;
        let ws_nonce = bootstrap["ws_nonce"].as_str().unwrap();
        let daemon_pub = bootstrap["daemon_public_key"].as_str().unwrap();
        let (_local_ws, local_verdict) =
            connect_mode_a_ws(port, &cookie, ws_nonce, &local_browser, daemon_pub).await;
        assert_eq!(local_verdict["kind"], "local_connected", "{local_verdict}");

        // Simultaneously connect Mode B client (paired Cloud Origin, NO cookie) on the same port.
        let mut req = grant.endpoint.as_str().into_client_request().unwrap();
        req.headers_mut().insert(
            "Origin",
            HeaderValue::from_static("https://cloud.example.test"),
        );
        let (mut cloud_ws, _) = tokio_tungstenite::connect_async(req)
            .await
            .expect("mode B ws upgrade on shared listener");
        let challenge_text = match cloud_ws.next().await.expect("challenge").expect("ws ok") {
            Message::Text(text) => text,
            other => panic!("unexpected challenge: {other:?}"),
        };
        let challenge: serde_json::Value = serde_json::from_str(&challenge_text).unwrap();
        let proof_plain = serde_json::to_vec(&serde_json::json!({
            "grant": grant.grant,
            "challenge": challenge["challenge"],
            "origin": "https://cloud.example.test",
            "kernel_id": challenge["kernel_id"],
            "endpoint_epoch": challenge["endpoint_epoch"],
        }))
        .unwrap();
        let encrypted = relay_crypto::encrypt_payload_for_peer(
            &cloud_browser.private_key,
            daemon_pub,
            &proof_plain,
        )
        .unwrap();
        cloud_ws
            .send(Message::Text(
                serde_json::json!({ "kind": "local_connect", "proof": encrypted })
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        let cloud_verdict_text = match cloud_ws.next().await.expect("verdict").expect("ws ok") {
            Message::Text(text) => text,
            other => panic!("unexpected verdict: {other:?}"),
        };
        let cloud_verdict: serde_json::Value = serde_json::from_str(&cloud_verdict_text).unwrap();
        assert_eq!(cloud_verdict["kind"], "local_connected", "{cloud_verdict}");
    });
}

#[test]
fn unified_mode_a_refuses_foreign_origin_dns_rebinding_proxy_headers_traversal_and_missing_cookie()
{
    large_stack(async {
        let kernel = Kernel::new();
        let ui_dir = make_ui_dir();
        let endpoint_dir = tempfile::tempdir().expect("endpoint tempdir");
        let handle = kernel
            .direct
            .enable_local_ui(
                ui_dir.path().to_path_buf(),
                endpoint_dir.path().join("local-ui.json"),
            )
            .await
            .expect("enable local ui");
        let port = handle.port();

        // DNS rebinding / non-literal loopback Host -> 403.
        let bad_host = raw_http(
            port,
            &format!("GET / HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert_eq!(parse_http_status(&bad_host), 403, "{bad_host}");

        // Proxy headers -> 403.
        let proxy_hdr = raw_http(
            port,
            &format!(
                "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Forwarded-For: 1.2.3.4\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(parse_http_status(&proxy_hdr), 403, "{proxy_hdr}");

        // Path traversal -> 403.
        let traversal = raw_http(
            port,
            &format!(
                "GET /assets/%2e%2e/%2e%2e/etc/passwd HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(parse_http_status(&traversal), 403, "{traversal}");

        // Browser Origin on ticket mint -> 403.
        let browser_ticket = raw_http(
            port,
            &format!(
                "POST {LOCAL_UI_TICKET_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n{LOCAL_UI_OWNER_HEADER}: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                handle.owner_secret()
            ),
        )
        .await;
        assert_eq!(parse_http_status(&browser_ticket), 403, "{browser_ticket}");

        // Foreign Origin on session redeem -> 403.
        let ticket = mint_ticket(port, handle.owner_secret()).await;
        let body = serde_json::json!({ "ticket": ticket }).to_string();
        let foreign_redeem = raw_http(
            port,
            &format!(
                "POST {LOCAL_UI_SESSION_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example.test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
        .await;
        assert_eq!(parse_http_status(&foreign_redeem), 403, "{foreign_redeem}");

        // Mode A WS upgrade without cookie -> 403.
        let ws_url = format!("ws://127.0.0.1:{port}{LOCAL_BROWSER_PATH}");
        let mut req = ws_url.as_str().into_client_request().unwrap();
        req.headers_mut().insert(
            "Origin",
            HeaderValue::from_str(&format!("http://127.0.0.1:{port}")).unwrap(),
        );
        let err = tokio_tungstenite::connect_async(req).await.unwrap_err();
        let tokio_tungstenite::tungstenite::Error::Http(resp) = err else {
            panic!("expected HTTP 403, got {err:?}");
        };
        assert_eq!(resp.status().as_u16(), 403);
    });
}

fn parse_header_value(raw: &str, name: &str) -> Option<String> {
    let head = raw.split_once("\r\n\r\n").map(|(h, _)| h).unwrap_or(raw);
    let prefix = format!("{}:", name.to_ascii_lowercase());
    for line in head.lines().skip(1) {
        if line.to_ascii_lowercase().starts_with(&prefix) {
            return Some(line[prefix.len()..].trim().to_owned());
        }
    }
    None
}

#[test]
fn local_ui_stamps_html_marker_on_spa_and_allows_same_origin_iframe_hosts() {
    large_stack(async {
        let kernel = Kernel::new();
        let ui_dir = make_ui_dir();
        let endpoint_dir = tempfile::tempdir().expect("endpoint tempdir");
        let handle = kernel
            .direct
            .enable_local_ui(
                ui_dir.path().to_path_buf(),
                endpoint_dir.path().join("local-ui.json"),
            )
            .await
            .expect("enable local ui");
        let port = handle.port();

        // Top-level SPA routes (/ and /terminal) carry data-chariox-local-ui="1" and frame-ancestors 'none'.
        for path in ["/", "/terminal"] {
            let resp = raw_http(
                port,
                &format!(
                    "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
                ),
            )
            .await;
            assert_eq!(parse_http_status(&resp), 200, "{path}: {resp}");
            let body = parse_http_body(&resp);
            assert!(
                body.contains("<html data-chariox-local-ui=\"1\" lang=\"en\">"),
                "expected local-ui marker in {path} body: {body}"
            );
            let csp = parse_header_value(&resp, "content-security-policy")
                .expect("SPA index must send CSP");
            assert!(csp.contains("frame-ancestors 'none'"), "{path}: {csp}");
            assert!(
                csp.contains(&format!("connect-src 'self' ws://127.0.0.1:{port}")),
                "{path}: {csp}"
            );
        }

        // Sandboxed app-view and visual host iframes get ONLY `frame-ancestors 'self'` and no local-ui SPA marker.
        for path in [
            "/assets/app-view-host/host.html",
            "/assets/app-view-host/trusted-host.html",
            "/assets/visual-host/host.html",
        ] {
            let resp = raw_http(
                port,
                &format!(
                    "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
                ),
            )
            .await;
            assert_eq!(parse_http_status(&resp), 200, "{path}: {resp}");
            let csp = parse_header_value(&resp, "content-security-policy")
                .expect("iframe host must send frame-ancestors CSP");
            assert_eq!(csp, "frame-ancestors 'self'", "{path}: {csp}");
            assert_eq!(
                parse_header_value(&resp, "cache-control").as_deref(),
                Some("no-store"),
                "{path}: html host must not be cached immutable"
            );
            let body = parse_http_body(&resp);
            assert!(
                !body.contains("data-chariox-local-ui="),
                "{path} must not receive SPA marker: {body}"
            );
        }
    });
}

#[test]
fn unified_mode_a_rpc_and_subscription_succeed_with_self_hosted_relay_configured() {
    large_stack(async {
        let kernel = Kernel::new();
        kernel.configure_self_hosted_relay();
        assert!(
            kernel.direct.router.self_host_terminal_pairing_required(),
            "self-hosted relay must require paired terminal keys"
        );
        let ui_dir = make_ui_dir();
        let endpoint_dir = tempfile::tempdir().expect("endpoint tempdir");
        let handle = kernel
            .direct
            .enable_local_ui(
                ui_dir.path().to_path_buf(),
                endpoint_dir.path().join("local-ui.json"),
            )
            .await
            .expect("enable local ui");
        let port = handle.port();

        let ticket = mint_ticket(port, handle.owner_secret()).await;
        let (cookie, bootstrap) = redeem_ticket(port, &ticket).await;
        let ws_nonce = bootstrap["ws_nonce"].as_str().unwrap().to_owned();
        let daemon_pub = bootstrap["daemon_public_key"].as_str().unwrap().to_owned();
        let kernel_id = bootstrap["kernel_id"].as_str().unwrap().to_owned();

        let browser = Browser::new();
        let (mut socket, verdict) =
            connect_mode_a_ws(port, &cookie, &ws_nonce, &browser, &daemon_pub).await;
        assert_eq!(verdict["kind"], "local_connected", "{verdict}");

        // 1. Ordinary RPC (ListSessions) must succeed instead of failing unpaired.
        let rpc_plain =
            serde_json::to_vec(&LocalDaemonRequest::ListSessions(ListSessionsRequest)).unwrap();
        let rpc_enc =
            relay_crypto::encrypt_payload_for_peer(&browser.private_key, &daemon_pub, &rpc_plain)
                .unwrap();
        let rpc_frame = RelayEnvelope::ClientRequest {
            request_id: "selfhost-mode-a-rpc".to_owned(),
            target: ClientTarget {
                daemon_id: Some(kernel_id.clone()),
                daemon_alias: None,
            },
            encrypted_request: rpc_enc,
        };
        socket
            .send(Message::Text(
                serde_json::to_string(&rpc_frame).unwrap().into(),
            ))
            .await
            .unwrap();
        let rpc_reply_text = match socket.next().await.expect("rpc reply").expect("ws ok") {
            Message::Text(text) => text,
            other => panic!("unexpected rpc reply: {other:?}"),
        };
        let rpc_reply: RelayEnvelope = serde_json::from_str(&rpc_reply_text).unwrap();
        let RelayEnvelope::ClientResponse {
            request_id,
            encrypted_response: Some(enc_resp),
            error: None,
        } = rpc_reply
        else {
            panic!("expected admitted ClientResponse under self-hosted relay, got {rpc_reply:?}");
        };
        assert_eq!(request_id, "selfhost-mode-a-rpc");
        let dec =
            relay_crypto::decrypt_payload_for_private_key(&browser.private_key, &enc_resp).unwrap();
        let parsed: LocalDaemonResponse = serde_json::from_slice(&dec.plaintext).unwrap();
        assert!(matches!(parsed, LocalDaemonResponse::SessionsListed { .. }));

        // 2. Event subscription (kernel_resources) must also be admitted under self-hosted relay.
        let sub_frame = RelayEnvelope::ClientSubscribe {
            request_id: "selfhost-mode-a-sub".to_owned(),
            subscription_id: "sub-local-ui-1".to_owned(),
            target: ClientTarget {
                daemon_id: Some(kernel_id.clone()),
                daemon_alias: None,
            },
            session_id: "kernel-resources".to_owned(),
            attachment_id: "attach-local-ui-1".to_owned(),
            client_public_key: browser.public_key.clone(),
            subscription_scope: Some(
                crate::transport::kernel_resource_feed::KERNEL_RESOURCES_SUBSCRIPTION_SCOPE
                    .to_owned(),
            ),
            resume_from_event_id: None,
            heartbeat_interval_ms: Some(10_000),
        };
        socket
            .send(Message::Text(
                serde_json::to_string(&sub_frame).unwrap().into(),
            ))
            .await
            .unwrap();
        let mut saw_sub_ack = false;
        for _ in 0..4 {
            let text = match socket.next().await.expect("sub reply").expect("ws ok") {
                Message::Text(text) => text,
                other => panic!("unexpected sub reply: {other:?}"),
            };
            let env: RelayEnvelope = serde_json::from_str(&text).unwrap();
            match env {
                RelayEnvelope::DaemonResponse {
                    relay_request_id,
                    error,
                    ..
                } if relay_request_id == "selfhost-mode-a-sub" => {
                    assert!(
                        error.is_none(),
                        "expected admitted subscription under self-hosted relay, got {error:?}"
                    );
                    saw_sub_ack = true;
                    break;
                }
                RelayEnvelope::ClientResponse {
                    request_id, error, ..
                } if request_id == "selfhost-mode-a-sub" => {
                    assert!(
                        error.is_none(),
                        "expected admitted subscription under self-hosted relay, got {error:?}"
                    );
                    saw_sub_ack = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(saw_sub_ack, "expected subscription ack frame");

        // 3. Closing the Mode A socket drops the ephemeral admission.
        let _ = socket.close(None).await;
        drop(socket);
        let mut revoked = false;
        for _ in 0..40 {
            if kernel
                .direct
                .router
                .admit_self_host_terminal(&browser.public_key, None)
                .is_err()
            {
                revoked = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            revoked,
            "closing Mode A socket must drop ephemeral self-host admission"
        );
    });
}

async fn get_session_without_cookie(port: u16) -> String {
    raw_http(
        port,
        &format!(
            "GET {LOCAL_UI_SESSION_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nSec-Fetch-Site: same-origin\r\nConnection: close\r\n\r\n"
        ),
    )
    .await
}

async fn get_session_with_cookie(port: u16, cookie: &str) -> String {
    raw_http(
        port,
        &format!(
            "GET {LOCAL_UI_SESSION_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nSec-Fetch-Site: same-origin\r\nConnection: close\r\n\r\n"
        ),
    )
    .await
}

fn bootstrap_field(answer: &str, name: &str) -> String {
    let bootstrap: serde_json::Value =
        serde_json::from_str(parse_http_body(answer)).expect("bootstrap json");
    bootstrap[name].as_str().expect(name).to_owned()
}

async fn arm_launch(port: u16, extra_headers: &str) -> String {
    raw_http(
        port,
        &format!(
            "POST /v1/local-ui/launch HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{extra_headers}Content-Length: 0\r\nConnection: close\r\n\r\n"
        ),
    )
    .await
}

// A browser started by the launcher gets no secret on its command line (world-readable
// /proc/<pid>/cmdline): the owner arms one launch, and the page's cookie-less session GET claims it.
#[cfg(target_os = "linux")]
#[test]
fn armed_launch_signs_in_a_same_user_page_once_with_no_secret_in_the_url() {
    large_stack(async {
        let kernel = Kernel::new();
        kernel.clear_cloud_pairing();
        let ui_dir = make_ui_dir();
        let endpoint_dir = tempfile::tempdir().expect("endpoint tempdir");
        let handle = kernel
            .direct
            .enable_local_ui(
                ui_dir.path().to_path_buf(),
                endpoint_dir.path().join("local-ui.json"),
            )
            .await
            .expect("enable local ui");
        let port = handle.port();
        let secret = handle.owner_secret().to_owned();

        // Nothing armed: a cookie-less page is refused.
        let before = get_session_without_cookie(port).await;
        assert_eq!(parse_http_status(&before), 401, "{before}");

        // Only the owner (secret, no browser Origin) can arm a launch.
        let no_secret = arm_launch(port, "").await;
        assert_eq!(parse_http_status(&no_secret), 403, "{no_secret}");
        let from_page = arm_launch(
            port,
            &format!("Origin: http://127.0.0.1:{port}\r\n{LOCAL_UI_OWNER_HEADER}: {secret}\r\n"),
        )
        .await;
        assert_eq!(parse_http_status(&from_page), 403, "{from_page}");
        let still_refused = get_session_without_cookie(port).await;
        assert_eq!(parse_http_status(&still_refused), 401, "{still_refused}");

        let armed = arm_launch(port, &format!("{LOCAL_UI_OWNER_HEADER}: {secret}\r\n")).await;
        assert_eq!(parse_http_status(&armed), 200, "{armed}");
        let armed_json: serde_json::Value =
            serde_json::from_str(parse_http_body(&armed)).expect("launch json");
        assert!(armed_json.get("ticket").is_none(), "{armed_json}");
        assert_eq!(armed_json["url"], format!("http://127.0.0.1:{port}"));

        // This test process is the kernel's own OS user: its cookie-less GET claims the launch.
        let claimed = get_session_without_cookie(port).await;
        assert_eq!(parse_http_status(&claimed), 200, "{claimed}");
        assert!(
            claimed.to_ascii_lowercase().contains("httponly")
                && claimed.to_ascii_lowercase().contains("samesite=strict"),
            "expected HttpOnly; SameSite=Strict cookie in:\n{claimed}"
        );
        let cookie = parse_cookie(&claimed);
        let bootstrap: serde_json::Value =
            serde_json::from_str(parse_http_body(&claimed)).expect("bootstrap json");
        let ws_nonce = bootstrap["ws_nonce"].as_str().expect("ws_nonce").to_owned();
        let daemon_pub = bootstrap["daemon_public_key"]
            .as_str()
            .expect("daemon key")
            .to_owned();

        // The claimed session reloads and connects like a redeemed ticket.
        let reload = raw_http(
            port,
            &format!(
                "GET {LOCAL_UI_SESSION_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nSec-Fetch-Site: same-origin\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(parse_http_status(&reload), 200, "{reload}");

        // Single use: the page has its session, so a second cookie-less page gets nothing.
        let again = get_session_without_cookie(port).await;
        assert_eq!(parse_http_status(&again), 401, "{again}");
        let browser = Browser::new();
        let (_socket, verdict) =
            connect_mode_a_ws(port, &cookie, &ws_nonce, &browser, &daemon_pub).await;
        assert_eq!(verdict["kind"], "local_connected", "{verdict}");

        // A cross-site fetch never claims a launch.
        let rearmed = arm_launch(port, &format!("{LOCAL_UI_OWNER_HEADER}: {secret}\r\n")).await;
        assert_eq!(parse_http_status(&rearmed), 200, "{rearmed}");
        let cross_site = raw_http(
            port,
            &format!(
                "GET {LOCAL_UI_SESSION_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nSec-Fetch-Site: cross-site\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(parse_http_status(&cross_site), 403, "{cross_site}");
        let same_site_after = get_session_without_cookie(port).await;
        assert_eq!(
            parse_http_status(&same_site_after),
            200,
            "{same_site_after}"
        );
    });
}

#[cfg(target_os = "linux")]
#[test]
fn cli_launch_url_carries_no_ticket_and_signs_in_once() {
    large_stack(async {
        let kernel = Kernel::new();
        kernel.clear_cloud_pairing();
        let ui_dir = make_ui_dir();
        let endpoint_dir = tempfile::tempdir().expect("endpoint tempdir");
        let endpoint_path = endpoint_dir.path().join("local-ui.json");
        let handle = kernel
            .direct
            .enable_local_ui(ui_dir.path().to_path_buf(), endpoint_path.clone())
            .await
            .expect("enable local ui");
        let port = handle.port();

        let endpoint_for_cli = endpoint_path.clone();
        let armed = tokio::task::spawn_blocking(move || {
            arm_local_ui_launch_from_endpoint(Some(&endpoint_for_cli))
        })
        .await
        .expect("join")
        .expect("arm launch from endpoint file");
        let url = local_ui_launch_url(&armed, true, Some("32")).expect("launch url");
        assert!(
            url.starts_with(&format!(
                "http://127.0.0.1:{port}/terminal?local_ui=1&kiosk=1&top_inset=32"
            )),
            "{url}"
        );
        assert!(
            !url.contains('#') && !url.contains("ticket"),
            "launch URL must carry no secret: {url}"
        );

        let claimed = get_session_without_cookie(port).await;
        assert_eq!(parse_http_status(&claimed), 200, "{claimed}");
        let used = get_session_with_cookie(port, &parse_cookie(&claimed)).await;
        assert_eq!(parse_http_status(&used), 200, "{used}");
        let again = get_session_without_cookie(port).await;
        assert_eq!(parse_http_status(&again), 401, "{again}");
    });
}

// Row 1626: the network can cut off the answer to the page's first sign-in. The page reloads and
// asks again without a cookie; before, the launch was gone and the screen stayed on an error.
#[cfg(target_os = "linux")]
#[test]
fn a_page_whose_first_sign_in_answer_was_lost_signs_in_when_it_asks_again() {
    large_stack(async {
        let kernel = Kernel::new();
        kernel.clear_cloud_pairing();
        let ui_dir = make_ui_dir();
        let endpoint_dir = tempfile::tempdir().expect("endpoint tempdir");
        let handle = kernel
            .direct
            .enable_local_ui(
                ui_dir.path().to_path_buf(),
                endpoint_dir.path().join("local-ui.json"),
            )
            .await
            .expect("enable local ui");
        let port = handle.port();
        let owner = format!("{LOCAL_UI_OWNER_HEADER}: {}\r\n", handle.owner_secret());
        let armed = arm_launch(port, &owner).await;
        assert_eq!(parse_http_status(&armed), 200, "{armed}");

        // The kernel answers, the page never sees it.
        let lost = get_session_without_cookie(port).await;
        assert_eq!(parse_http_status(&lost), 200, "{lost}");
        let lost_cookie = parse_cookie(&lost);
        let lost_nonce = bootstrap_field(&lost, "ws_nonce");

        let second = get_session_without_cookie(port).await;
        assert_eq!(parse_http_status(&second), 200, "{second}");
        let cookie = parse_cookie(&second);
        assert_ne!(cookie, lost_cookie);

        // One launch, one live session: the lost one opens nothing any more, with its nonce or without.
        let browser = Browser::new();
        let daemon_pub = bootstrap_field(&second, "daemon_public_key");
        let (_socket, stolen) =
            connect_mode_a_ws(port, &cookie, &lost_nonce, &browser, &daemon_pub).await;
        assert_ne!(stolen["kind"], "local_connected", "{stolen}");
        let after_use = get_session_without_cookie(port).await;
        assert_eq!(parse_http_status(&after_use), 401, "{after_use}");
        let revoked = get_session_with_cookie(port, &lost_cookie).await;
        assert_eq!(parse_http_status(&revoked), 401, "{revoked}");

        let nonce = bootstrap_field(&second, "ws_nonce");
        let (_socket, verdict) =
            connect_mode_a_ws(port, &cookie, &nonce, &browser, &daemon_pub).await;
        assert_eq!(verdict["kind"], "local_connected", "{verdict}");
    });
}

// Row 1708: the desktop app opens the page with a boot ticket. The network can cut off the answer to
// it; before, the ticket was gone and the app stayed on an error until it was opened again.
#[test]
fn a_page_whose_ticket_answer_was_lost_signs_in_when_it_sends_the_ticket_again() {
    large_stack(async {
        let kernel = Kernel::new();
        kernel.clear_cloud_pairing();
        let ui_dir = make_ui_dir();
        let endpoint_dir = tempfile::tempdir().expect("endpoint tempdir");
        let handle = kernel
            .direct
            .enable_local_ui(
                ui_dir.path().to_path_buf(),
                endpoint_dir.path().join("local-ui.json"),
            )
            .await
            .expect("enable local ui");
        let port = handle.port();
        let ticket = mint_ticket(port, handle.owner_secret()).await;

        // The kernel answers, the page never sees it.
        let lost = post_ticket(port, &ticket).await;
        assert_eq!(parse_http_status(&lost), 200, "{lost}");
        let lost_cookie = parse_cookie(&lost);
        let lost_nonce = bootstrap_field(&lost, "ws_nonce");

        let second = post_ticket(port, &ticket).await;
        assert_eq!(parse_http_status(&second), 200, "{second}");
        let cookie = parse_cookie(&second);
        assert_ne!(cookie, lost_cookie);

        // One ticket, one live session: the lost one opens nothing any more.
        let revoked = get_session_with_cookie(port, &lost_cookie).await;
        assert_eq!(parse_http_status(&revoked), 401, "{revoked}");
        let browser = Browser::new();
        let daemon_pub = bootstrap_field(&second, "daemon_public_key");
        let (_socket, stolen) =
            connect_mode_a_ws(port, &cookie, &lost_nonce, &browser, &daemon_pub).await;
        assert_ne!(stolen["kind"], "local_connected", "{stolen}");

        // The page's first request with its session used the ticket up; the session itself stays.
        let after_use = post_ticket(port, &ticket).await;
        assert_eq!(parse_http_status(&after_use), 403, "{after_use}");
        let nonce = bootstrap_field(&second, "ws_nonce");
        let (_socket, verdict) =
            connect_mode_a_ws(port, &cookie, &nonce, &browser, &daemon_pub).await;
        assert_eq!(verdict["kind"], "local_connected", "{verdict}");
    });
}

#[test]
fn a_ticket_stays_open_until_its_session_is_used_and_never_longer_than_its_time() {
    let state = LocalUiState::new(PathBuf::from("/nonexistent"), 9, "epoch".to_owned());
    let now_ms = 1_000_000;
    let end_ms = now_ms + TICKET_TTL_MS;
    let offer = |ticket: &str| {
        let mut tickets = state.tickets.lock().unwrap();
        tickets.insert(ticket.to_owned(), armed_until(end_ms));
    };
    offer("one");
    offer("two");
    assert!(super::redeem_ticket(&state, "unknown", now_ms).is_none());

    // Sending it again takes the place of the unused session before it, and does not buy more time.
    let first = super::redeem_ticket(&state, "one", now_ms).expect("first");
    let second = super::redeem_ticket(&state, "one", end_ms - 1).expect("second");
    assert!(!state.accept_session(&first));
    // The session's first request uses up its own ticket and no other.
    assert!(state.accept_session(&second));
    assert!(super::redeem_ticket(&state, "one", end_ms - 1).is_none());
    assert!(state.accept_session(&second));
    let other = super::redeem_ticket(&state, "two", end_ms - 1).expect("other ticket");
    assert!(super::redeem_ticket(&state, "two", end_ms).is_none());
    // The time ended the ticket, not the session it had already opened.
    assert!(state.accept_session(&other));
}

// Launches need loopback peer owners (/proc/net/tcp): elsewhere arming is refused and nothing is claimable.
#[cfg(not(target_os = "linux"))]
#[test]
fn launch_is_refused_without_loopback_peer_owners() {
    large_stack(async {
        let kernel = Kernel::new();
        kernel.clear_cloud_pairing();
        let ui_dir = make_ui_dir();
        let endpoint_dir = tempfile::tempdir().expect("endpoint tempdir");
        let handle = kernel
            .direct
            .enable_local_ui(
                ui_dir.path().to_path_buf(),
                endpoint_dir.path().join("local-ui.json"),
            )
            .await
            .expect("enable local ui");
        let port = handle.port();
        let secret = handle.owner_secret().to_owned();
        let armed = arm_launch(port, &format!("{LOCAL_UI_OWNER_HEADER}: {secret}\r\n")).await;
        assert_eq!(parse_http_status(&armed), 501, "{armed}");
        let claimed = get_session_without_cookie(port).await;
        assert_eq!(parse_http_status(&claimed), 401, "{claimed}");
    });
}

#[test]
fn launch_claim_expires_and_ignores_sockets_of_other_users() {
    let state = LocalUiState::new(PathBuf::from("/nonexistent"), 9, "epoch".to_owned());
    let now_ms = 1_000_000;
    // A peer socket that is not in this machine's TCP tables (no owner) never claims, nor spends.
    let unknown_peer = std::net::SocketAddr::from(([127, 0, 0, 1], 1));
    *state.launch.lock().unwrap() = Some(armed_until(now_ms + TICKET_TTL_MS));
    assert!(claim_launch(&state, unknown_peer, now_ms).is_none());
    assert!(state.launch.lock().unwrap().is_some());
    // Expired: cleared, nothing claimed.
    assert!(claim_launch(&state, unknown_peer, now_ms + TICKET_TTL_MS).is_none());
    assert!(state.launch.lock().unwrap().is_none());
}

fn armed_until(expires_at_ms: u64) -> ArmedLaunch {
    ArmedLaunch::until(expires_at_ms)
}

#[test]
fn a_launch_stays_open_until_its_session_is_used_and_never_longer_than_its_time() {
    let state = LocalUiState::new(PathBuf::from("/nonexistent"), 9, "epoch".to_owned());
    let now_ms = 1_000_000;
    let end_ms = now_ms + TICKET_TTL_MS;
    let sessions = || state.sessions.lock().unwrap().len();
    *state.launch.lock().unwrap() = Some(armed_until(end_ms));

    // Each claim takes the place of the unused session before it, and does not buy more time.
    let first = claim_launch_as(&state, now_ms, || true).expect("first claim");
    let second = claim_launch_as(&state, end_ms - 1, || true).expect("second claim");
    assert_eq!(sessions(), 1);
    assert!(!state.accept_session(&first));
    // Another OS user neither gets a session nor ends the one that is waiting for its page.
    assert!(claim_launch_as(&state, end_ms - 1, || false).is_none());
    assert_eq!(sessions(), 1);
    assert!(claim_launch_as(&state, end_ms, || true).is_none());
    // The time ended the launch, not the session it had already opened.
    assert!(state.accept_session(&second));

    // The session's first request uses the launch up; the session itself stays.
    *state.launch.lock().unwrap() = Some(armed_until(end_ms));
    let used = claim_launch_as(&state, now_ms, || true).expect("claim");
    // Another live session says nothing about this launch.
    assert!(state.accept_session(&second));
    assert!(state.launch.lock().unwrap().is_some());
    assert!(state.accept_session(&used));
    assert!(claim_launch_as(&state, now_ms, || true).is_none());
    assert!(state.accept_session(&used));
}

/// The page opens the account's other machines over the account's relay, and only that relay,
/// while an account is linked: not before, not after sign-out, not beside a private relay.
#[test]
fn local_ui_page_may_open_the_account_relay_only_while_linked() {
    large_stack(async {
        let kernel = Kernel::new();
        let ui_dir = make_ui_dir();
        let endpoint_dir = tempfile::tempdir().expect("endpoint tempdir");
        let handle = kernel
            .direct
            .enable_local_ui(
                ui_dir.path().to_path_buf(),
                endpoint_dir.path().join("local-ui.json"),
            )
            .await
            .expect("enable local ui");
        let port = handle.port();
        let connect_sources = || async {
            let resp = raw_http(
                port,
                &format!(
                    "GET /terminal HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
                ),
            )
            .await;
            let csp = parse_header_value(&resp, "content-security-policy").expect("page CSP");
            csp.split(';')
                .find_map(|part| part.trim().strip_prefix("connect-src ").map(str::to_owned))
                .expect("connect-src")
        };
        let own = format!("'self' ws://127.0.0.1:{port}");
        kernel.link_account_relay("wss://relay.example.test:8443/socket?x=1", false);
        assert_eq!(
            connect_sources().await,
            format!("{own} wss://relay.example.test:8443")
        );
        for refused in [
            "http://relay.example.test",
            "ws://relay.example.test",
            "wss:",
        ] {
            kernel.link_account_relay(refused, false);
            assert_eq!(connect_sources().await, own, "{refused}");
        }
        kernel.link_account_relay("wss://relay.example.test/", true);
        assert_eq!(connect_sources().await, own, "removed from the account");
        kernel.link_account_relay("wss://relay.example.test/", false);
        kernel.clear_cloud_pairing();
        assert_eq!(connect_sources().await, own, "signed out");
        kernel.configure_self_hosted_relay();
        assert_eq!(connect_sources().await, own, "private relay");
    });
}

#[test]
fn peer_uid_is_read_from_the_peer_socket_row_only() {
    // 127.0.0.1:50000 -> 127.0.0.1:8080 owned by uid 1000; the kernel's own accepted socket
    // (reverse direction) is uid 0; a listener row and a different peer belong to uid 1001.
    let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 1 1 0 100 0 0 10 0\n\
   1: 0100007F:C350 0100007F:1F90 01 00000000:00000000 00:00000000 00000000  1000        0 2 1 0 20 4 30 10 -1\n\
   2: 0100007F:1F90 0100007F:C350 01 00000000:00000000 00:00000000 00000000     0        0 3 1 0 20 4 30 10 -1\n\
   3: 0100007F:C351 0100007F:1F90 01 00000000:00000000 00:00000000 00000000  1001        0 4 1 0 20 4 30 10 -1\n";
    let local = std::net::SocketAddr::from(([127, 0, 0, 1], 8080));
    let peer = std::net::SocketAddr::from(([127, 0, 0, 1], 50000));
    assert_eq!(peer_uid_in_tcp_table(table, peer, local), Some(1000));
    let other = std::net::SocketAddr::from(([127, 0, 0, 1], 50001));
    assert_eq!(peer_uid_in_tcp_table(table, other, local), Some(1001));
    let absent = std::net::SocketAddr::from(([127, 0, 0, 1], 50002));
    assert_eq!(peer_uid_in_tcp_table(table, absent, local), None);
    // A v4-mapped tcp6 row of the same pair resolves too.
    let table6 = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0000000000000000FFFF00000100007F:C350 0000000000000000FFFF00000100007F:1F90 01 00000000:00000000 00:00000000 00000000  1000        0 5 1 0 20 4 30 10 -1\n";
    assert_eq!(peer_uid_in_tcp_table(table6, peer, local), Some(1000));
}

#[test]
fn local_ui_html_csp_allows_blob_fonts_and_pdf_frames_without_remote_sources() {
    large_stack(async {
        let kernel = Kernel::new();
        // Without an account; the linked account's relay has its own test.
        kernel.clear_cloud_pairing();
        let ui_dir = make_ui_dir();
        let endpoint_dir = tempfile::tempdir().expect("endpoint tempdir");
        let handle = kernel
            .direct
            .enable_local_ui(
                ui_dir.path().to_path_buf(),
                endpoint_dir.path().join("local-ui.json"),
            )
            .await
            .expect("enable local ui");
        let port = handle.port();
        let expected_connect = format!("'self' ws://127.0.0.1:{port}");

        for path in ["/", "/terminal"] {
            let resp = raw_http(
                port,
                &format!(
                    "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
                ),
            )
            .await;
            assert_eq!(parse_http_status(&resp), 200, "{path}: {resp}");
            let csp = parse_header_value(&resp, "content-security-policy")
                .expect("SPA HTML must send CSP");
            let directives: std::collections::HashMap<&str, &str> = csp
                .split(';')
                .filter_map(|part| {
                    let trimmed = part.trim();
                    let (name, value) = trimmed.split_once(' ')?;
                    Some((name, value.trim()))
                })
                .collect();
            assert_eq!(
                directives.get("default-src").copied(),
                Some("'self'"),
                "{path}: {csp}"
            );
            assert_eq!(
                directives.get("connect-src").copied(),
                Some(expected_connect.as_str()),
                "{path}: {csp}"
            );
            assert_eq!(
                directives.get("font-src").copied(),
                Some("'self' data: blob:"),
                "{path}: Mirror2 webfonts require blob: in font-src: {csp}"
            );
            assert_eq!(
                directives.get("frame-src").copied(),
                Some("'self' blob:"),
                "{path}: Files PDF preview requires blob: in frame-src without remote origins: {csp}"
            );
            assert_eq!(
                directives.get("media-src").copied(),
                Some("'self' blob: data:"),
                "{path}: {csp}"
            );
            assert_eq!(
                directives.get("worker-src").copied(),
                Some("'self' blob:"),
                "{path}: {csp}"
            );
            assert_eq!(
                directives.get("frame-ancestors").copied(),
                Some("'none'"),
                "{path}: {csp}"
            );
        }

        // Sandboxed iframe hosts keep their strict minimal header unchanged.
        let host_resp = raw_http(
            port,
            &format!(
                "GET /assets/app-view-host/host.html HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(parse_http_status(&host_resp), 200, "{host_resp}");
        assert_eq!(
            parse_header_value(&host_resp, "content-security-policy").as_deref(),
            Some("frame-ancestors 'self'"),
            "sandboxed app-view host must not inherit shell CSP"
        );
    });
}

#[test]
fn phone_timing_requires_opt_in_and_an_authenticated_local_session() {
    large_stack(async {
        let kernel = Kernel::new();
        let ui_dir = make_ui_dir();
        let endpoint_dir = tempfile::tempdir().unwrap();
        let handle = kernel
            .direct
            .enable_local_ui(
                ui_dir.path().to_path_buf(),
                endpoint_dir.path().join("local-ui.json"),
            )
            .await
            .unwrap();
        let port = handle.port();
        let get = format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
        let post = |cookie: &str, body: &str| {
            format!(
                "POST /local-ui/v1/phone-timing HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nCookie: {cookie}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len(),
            )
        };
        let (cookie, _) =
            redeem_ticket(port, &mint_ticket(port, handle.owner_secret()).await).await;
        let sample = r#"{"origin_ms":100,"start_ms":42,"first_frame_ms":51,"frame_gaps_us":[16700,33000],"events":[{"kind":"pointerup","start_ms":42,"duration_ms":32}],"long_tasks":0,"layout_shifts":1}"#;
        let set_enabled = |enabled| {
            let mut slot = kernel.direct.local_ui.lock().unwrap();
            Arc::get_mut(slot.as_mut().unwrap()).unwrap().phone_timing = enabled;
        };
        set_enabled(false);
        assert!(!raw_http(port, &get).await.contains("phone-timing"));
        assert_ne!(
            parse_http_status(&raw_http(port, &post(&cookie, sample)).await),
            200
        );
        set_enabled(true);
        assert!(raw_http(port, &get).await.contains("phone-timing"));
        assert_eq!(
            parse_http_status(&raw_http(port, &post("", sample)).await),
            403
        );
        assert_eq!(
            parse_http_status(
                &raw_http(port, &post(&cookie, &sample.replace("pointerup", "text"))).await
            ),
            400
        );
        assert_eq!(
            parse_http_status(&raw_http(port, &post(&cookie, sample)).await),
            200
        );
    });
}

#[test]
fn a_call_screen_report_needs_this_pages_origin_and_session_and_answers_the_same_for_any_card() {
    large_stack(async {
        let kernel = Kernel::new();
        let ui_dir = make_ui_dir();
        let endpoint_dir = tempfile::tempdir().unwrap();
        let handle = kernel
            .direct
            .enable_local_ui(
                ui_dir.path().to_path_buf(),
                endpoint_dir.path().join("local-ui.json"),
            )
            .await
            .unwrap();
        let port = handle.port();
        let (cookie, _) =
            redeem_ticket(port, &mint_ticket(port, handle.owner_secret()).await).await;
        let own = format!("http://127.0.0.1:{port}");
        let report = r#"{"card":"call-ring-none","ago_ms":3}"#;
        for (origin, cookie, body, status) in [
            (own.as_str(), cookie.as_str(), report, 200),
            (own.as_str(), "", report, 403),
            ("http://127.0.0.1:1", cookie.as_str(), report, 403),
            ("https://example.test", cookie.as_str(), report, 403),
            (
                own.as_str(),
                cookie.as_str(),
                r#"{"card":"call-ring-none"}"#,
                400,
            ),
            (
                own.as_str(),
                cookie.as_str(),
                r#"{"card":"c","ago_ms":-1}"#,
                400,
            ),
            (
                own.as_str(),
                cookie.as_str(),
                r#"{"card":"c","ago_ms":1,"number":"1"}"#,
                400,
            ),
        ] {
            let request = format!(
                "POST {LOCAL_UI_CALL_SCREEN_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {origin}\r\nCookie: {cookie}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len(),
            );
            assert_eq!(
                parse_http_status(&raw_http(port, &request).await),
                status,
                "{origin} {body}"
            );
        }
    });
}

/// A page that starts while a call rings: its connection brings the Inbox seconds later.
#[test]
fn a_starting_page_is_told_of_the_ringing_call_and_of_no_other_card() {
    use crate::calls::watcher::ModemSignal;
    large_stack(async {
        let kernel = Kernel::new();
        let ui_dir = make_ui_dir();
        let endpoint_dir = tempfile::tempdir().unwrap();
        let handle = kernel
            .direct
            .enable_local_ui(
                ui_dir.path().to_path_buf(),
                endpoint_dir.path().join("local-ui.json"),
            )
            .await
            .unwrap();
        let port = handle.port();
        let (cookie, quiet) =
            redeem_ticket(port, &mint_ticket(port, handle.owner_secret()).await).await;
        assert_eq!(quiet["ringing_calls"], serde_json::json!([]));
        assert!(quiet.get("screen_lock").is_none(), "{quiet}");

        let runtime = kernel.direct.router.runtime_state();
        runtime.reconcile_calls(ModemSignal::Modems).await;
        let (modem, _) = runtime.calls().test_parts();
        let ring = || async {
            let call = modem.simulate_incoming_call("0", "+491701234567").unwrap();
            runtime.reconcile_calls(ModemSignal::Calls).await;
            call.id
        };
        let first = ring().await;

        // The kernel knows the call, and its card may still be on its way up: the answer waits for it.
        // Reloaded and newly signed in: the same card its Inbox would bring, with the choices of a locked screen.
        let reloaded = get_session_with_cookie(port, &cookie).await;
        assert_eq!(parse_http_status(&reloaded), 200, "{reloaded}");
        let reloaded: serde_json::Value = serde_json::from_str(parse_http_body(&reloaded)).unwrap();
        let (_, opened) =
            redeem_ticket(port, &mint_ticket(port, handle.owner_secret()).await).await;
        let cards =
            |answer: &serde_json::Value| answer["ringing_calls"].as_array().unwrap().clone();
        assert_eq!(cards(&reloaded).len(), 1, "{reloaded}");
        assert_eq!(cards(&reloaded), cards(&opened));
        let interaction = &cards(&reloaded)[0]["body"]["needs_you"]["interaction"];
        assert_eq!(interaction["card_type"], "incoming_call", "{interaction}");
        let choices = interaction["choices"].as_array().unwrap();
        assert!(!choices.is_empty(), "{interaction}");
        for choice in choices {
            let id = choice["id"].as_str().unwrap();
            assert!(["answer", "decline", "agent_answers"].contains(&id), "{id}");
        }

        // Nobody without the page's session learns of the call, and the connection's own request does not repeat it.
        let stranger = get_session_without_cookie(port).await;
        assert_eq!(parse_http_status(&stranger), 401, "{stranger}");
        assert!(!stranger.contains("4567"), "{stranger}");
        let nonce = raw_http(
            port,
            &format!(
                "POST {LOCAL_UI_WS_NONCE_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nCookie: {cookie}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(parse_http_status(&nonce), 200, "{nonce}");
        assert!(!nonce.contains("ringing_calls"), "{nonce}");
        assert!(!nonce.contains("screen_lock"), "{nonce}");

        // Locked: the page gets its lock with the call, before it draws anything.
        for lock in [
            crate::local::LockCommand::SetPin {
                current_pin: None,
                new_pin: crate::local::DevicePin::new("2580"),
            },
            crate::local::LockCommand::Lock,
        ] {
            use crate::runtime::command::{KernelCommand, KernelCommandSource};
            let request = crate::local::LocalDaemonRequest::Device(crate::local::DeviceRequest {
                command: crate::local::DeviceCommand::Lock(lock),
            });
            let router = &kernel.direct.router;
            let terminal = router
                .local_terminal_caller(KernelCommandSource::LocalCli, "phone-terminal")
                .await;
            let command = KernelCommand::from_local_request_with_caller(
                "lock",
                KernelCommandSource::LocalCli,
                terminal,
                None,
                None,
                &request,
            );
            router.dispatch(command, request).await.unwrap();
        }
        let locked = get_session_with_cookie(port, &cookie).await;
        let locked: serde_json::Value = serde_json::from_str(parse_http_body(&locked)).unwrap();
        let lock = &locked["screen_lock"];
        for held in [
            "locked",
            "chariox_locked",
            "pin_configured",
            "enforced_for_client",
        ] {
            assert_eq!(lock[held], true, "{held}: {locked}");
        }
        // What waits behind the lock comes only with the live state.
        assert!(lock.get("cards").is_none(), "{locked}");
        assert!(lock.get("notifications").is_none(), "{locked}");
        assert_eq!(cards(&locked), cards(&reloaded));

        // The caller gives up: a missed call waits in the Inbox, and a starting page hears of no call.
        modem.remote_hangup("0", &first).unwrap();
        runtime.reconcile_calls(ModemSignal::Calls).await;
        let ended = get_session_with_cookie(port, &cookie).await;
        let ended: serde_json::Value = serde_json::from_str(parse_http_body(&ended)).unwrap();
        assert_eq!(ended["ringing_calls"], serde_json::json!([]), "{ended}");
        let caller = crate::runtime::command::KernelCaller::from_relay_identity(
            page_identity(&kernel.direct, "test").0,
        );
        let LocalDaemonResponse::PersonInbox { cards: inbox, .. } =
            crate::runtime::person_inbox::execute_person_inbox_request(&runtime, &caller).unwrap()
        else {
            panic!("no inbox");
        };
        assert!(
            !inbox.is_empty(),
            "the missed call is a card of another kind"
        );
    });
}

/// Sends one request on an open page and returns the kernel's answer.
async fn page_request(
    socket: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    browser: &Browser,
    kernel: (&str, &str),
    request_id: &str,
    request: &LocalDaemonRequest,
) -> Result<LocalDaemonResponse, RelayError> {
    let (kernel_id, public_key) = kernel;
    let frame = RelayEnvelope::ClientRequest {
        request_id: request_id.to_owned(),
        target: ClientTarget {
            daemon_id: Some(kernel_id.to_owned()),
            daemon_alias: None,
        },
        encrypted_request: relay_crypto::encrypt_payload_for_peer(
            &browser.private_key,
            public_key,
            &serde_json::to_vec(request).unwrap(),
        )
        .unwrap(),
    };
    socket
        .send(Message::Text(serde_json::to_string(&frame).unwrap().into()))
        .await
        .unwrap();
    loop {
        let Message::Text(text) = socket.next().await.expect("page answer").expect("ws ok") else {
            continue;
        };
        if let RelayEnvelope::ClientResponse {
            request_id: answered,
            encrypted_response,
            error,
        } = serde_json::from_str(&text).unwrap()
        {
            assert_eq!(answered, request_id);
            return match error {
                Some(error) => Err(error),
                None => Ok(serde_json::from_slice(
                    &relay_crypto::decrypt_payload_for_private_key(
                        &browser.private_key,
                        &encrypted_response.unwrap(),
                    )
                    .unwrap()
                    .plaintext,
                )
                .unwrap()),
            };
        }
    }
}

// Row 1128: the page opened after a sign-out shows the Rooms the person made while linked.
#[test]
fn the_page_opened_after_a_sign_out_shows_the_rooms_made_while_linked() {
    large_stack(async {
        let kernel = Kernel::new();
        let linked = kernel.projection.snapshot().cloud_relay;
        let ui_dir = make_ui_dir();
        let endpoint_dir = tempfile::tempdir().expect("endpoint tempdir");
        let handle = kernel
            .direct
            .enable_local_ui(
                ui_dir.path().to_path_buf(),
                endpoint_dir.path().join("local-ui.json"),
            )
            .await
            .expect("enable local ui");
        let port = handle.port();
        let folder = tempfile::tempdir().expect("room folder");
        let folder = folder.path().to_str().unwrap();
        let mut create = crate::session::CreateSessionRequest::new(folder, folder);
        create.no_default_agent = true;
        let mut room = None;
        for (step, profile, signed_out) in [
            ("linked", linked.clone(), None),
            ("signed out", None, Some("user-1")),
            ("linked again", linked, None),
        ] {
            let mut config = kernel.projection.snapshot();
            config.cloud_relay = profile;
            config.signed_out_owner_user_id = signed_out.map(str::to_owned);
            kernel.projection.update(config);
            kernel.direct.refresh_authority();
            let ticket = mint_ticket(port, handle.owner_secret()).await;
            let (cookie, bootstrap) = redeem_ticket(port, &ticket).await;
            let text = |key: &str| bootstrap[key].as_str().unwrap().to_owned();
            let (kernel_id, public_key) = (text("kernel_id"), text("daemon_public_key"));
            let browser = Browser::new();
            let (mut socket, verdict) =
                connect_mode_a_ws(port, &cookie, &text("ws_nonce"), &browser, &public_key).await;
            assert_eq!(verdict["kind"], "local_connected", "{step}: {verdict}");
            let kernel_key = (kernel_id.as_str(), public_key.as_str());
            if room.is_none() {
                let create = LocalDaemonRequest::CreateSession(create.clone());
                let created =
                    page_request(&mut socket, &browser, kernel_key, "create", &create).await;
                let Ok(LocalDaemonResponse::SessionCreated { session, .. }) = created else {
                    panic!("expected a new Room: {created:?}");
                };
                room = Some(session.id().to_owned());
            }
            let list = LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest);
            let listed = page_request(&mut socket, &browser, kernel_key, "list", &list).await;
            let Ok(LocalDaemonResponse::SessionsListed { sessions }) = listed else {
                panic!("{step}: expected the Room list: {listed:?}");
            };
            let listed: Vec<_> = sessions.iter().map(|room| room.id()).collect();
            assert_eq!(listed, [room.as_deref().unwrap()], "{step}");
        }
    });
}

#[cfg(unix)]
#[test]
fn hot_reload_hands_over_local_ui_session_cookie_while_normal_stop_does_not() {
    large_stack(async {
        let kernel = Kernel::new();
        let ui_dir = make_ui_dir();
        let endpoint_dir = tempfile::tempdir().expect("endpoint tempdir");
        let endpoint_path = endpoint_dir.path().join("local-ui.json");

        // 1. Open a session cookie and record its original timestamp.
        let handle = kernel
            .direct
            .enable_local_ui(ui_dir.path().to_path_buf(), endpoint_path.clone())
            .await
            .expect("enable local ui");
        let port = handle.port();
        let ticket = mint_ticket(port, handle.owner_secret()).await;
        let (cookie, _) = redeem_ticket(port, &ticket).await;
        let cookie_value = cookie
            .strip_prefix(&format!("{LOCAL_UI_COOKIE_NAME}="))
            .expect("cookie value")
            .to_owned();
        let original_ts = *kernel
            .direct
            .local_ui_state()
            .expect("local ui state")
            .sessions
            .lock()
            .unwrap()
            .get(&cookie_value)
            .expect("session recorded");

        // 2. Drop during a prepared hot reload -> in-memory handover keeps cookie + timestamp.
        let prepared = crate::hot_reload::PreparedForTests::new();
        drop(handle);
        crate::hot_reload::pass_prepared_to_next_program_for_tests(prepared);

        let reloaded = kernel
            .direct
            .enable_local_ui(ui_dir.path().to_path_buf(), endpoint_path.clone())
            .await
            .expect("re-enable local ui after hot reload");
        let reloaded_port = reloaded.port();
        let adopted_ts = *kernel
            .direct
            .local_ui_state()
            .expect("reloaded local ui state")
            .sessions
            .lock()
            .unwrap()
            .get(&cookie_value)
            .expect("cookie must survive hot reload");
        assert_eq!(
            adopted_ts, original_ts,
            "session timestamp must stay unchanged"
        );

        let ws_nonce_req = format!(
            "POST {LOCAL_UI_WS_NONCE_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{reloaded_port}\r\nOrigin: http://127.0.0.1:{reloaded_port}\r\nCookie: {cookie}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let resp = raw_http(reloaded_port, &ws_nonce_req).await;
        assert_eq!(
            parse_http_status(&resp),
            200,
            "handed-over cookie must mint a fresh ws nonce after hot reload: {resp}"
        );

        // 3. Drop during a normal stop (no prepared swap) -> nothing handed over.
        drop(reloaded);
        let cold_started = kernel
            .direct
            .enable_local_ui(ui_dir.path().to_path_buf(), endpoint_path)
            .await
            .expect("re-enable local ui after normal stop");
        let cold_port = cold_started.port();
        let cold_req = format!(
            "POST {LOCAL_UI_WS_NONCE_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{cold_port}\r\nOrigin: http://127.0.0.1:{cold_port}\r\nCookie: {cookie}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let cold_resp = raw_http(cold_port, &cold_req).await;
        assert_eq!(
            parse_http_status(&cold_resp),
            403,
            "normal stop must never hand over local UI sessions: {cold_resp}"
        );
    });
}

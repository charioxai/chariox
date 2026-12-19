use super::*;
use crate::local::{ListSessionsRequest, LocalDaemonRequest, LocalDaemonResponse};
use crate::transport::relay_client::local_browser::tests::{large_stack, Browser, Kernel};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

fn make_ui_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("ui tempdir");
    std::fs::write(
        dir.path().join("index.html"),
        "<!doctype html><html><body>chariox-local-ui</body></html>",
    )
    .expect("write index.html");
    std::fs::create_dir_all(dir.path().join("assets")).expect("mkdir assets");
    std::fs::write(
        dir.path().join("assets").join("app.js"),
        "console.log('local-ui');",
    )
    .expect("write app.js");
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

        // Ticket cannot be reused.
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

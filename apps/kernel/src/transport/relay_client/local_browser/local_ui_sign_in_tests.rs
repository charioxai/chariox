// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1128: signing in to Cloud from the kernel's own local page.
use super::*;
use crate::transport::relay_client::local_browser::tests::terminal_request;
use serde_json::{json, Value};

type PageSocket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

const LINKED: &str = "already linked to an account";
const NOT_THE_OWNER: &str = "cannot perform `use this kernel outside a room`";
const OWNER_ONLY: &str = "only this kernel's owner can manage enrollment";

/// Cloud's device sign-in, approved at the first question. Counts every request it receives.
struct Cloud {
    origin: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Cloud {
    fn start(listener: tokio::net::TcpListener, origin: String, kernel: &Kernel) -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let config = kernel.direct.router.relay_config_snapshot();
        let started = json!({
            "deviceCode": "device-1128", "userCode": "LINK-1128",
            "verificationUrl": format!("{origin}/activate?user_code=LINK-1128"),
            "expiresAt": "2099-01-01T00:00:00Z", "intervalSeconds": 1
        });
        let approved = json!({
            "status": "approved", "kernelCredential": "synthetic-credential-1128",
            "profile": {
                "email": "owner@example.test", "accountId": "account-1128", "userId": "owner-1128",
                "accountSlug": "owner-1128", "realmId": "realm-1128",
                "relayUrl": "wss://relay.example.test/", "issuerId": "issuer-1128",
                "kernelId": config.daemon_id, "machineId": config.host_machine_id,
                "publicKeyThumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(
                    &config.relay_public_key,
                ),
            }
        });
        let seen = Arc::clone(&requests);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut raw = Vec::new();
                let mut chunk = [0_u8; 4096];
                let path = loop {
                    let read = stream.read(&mut chunk).await.unwrap();
                    assert_ne!(read, 0, "the request ended early");
                    raw.extend_from_slice(&chunk[..read]);
                    let text = String::from_utf8_lossy(&raw);
                    let Some((head, body)) = text.split_once("\r\n\r\n") else {
                        continue;
                    };
                    let length = head
                        .lines()
                        .filter_map(|line| line.split_once(':'))
                        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if body.len() >= length {
                        break head.split_whitespace().nth(1).unwrap().to_owned();
                    }
                };
                let body = match path.as_str() {
                    "/auth/device/start" => started.to_string(),
                    "/auth/device/poll" => approved.to_string(),
                    other => panic!("unexpected Cloud request {other}"),
                };
                seen.lock().unwrap().push(path);
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        Self { origin, requests }
    }

    fn start_request(&self) -> Value {
        json!({ "StartCloudRelayLogin": { "api_url": self.origin } })
    }

    fn poll_request(&self) -> Value {
        json!({ "PollCloudRelayLogin": { "api_url": self.origin, "device_code": "device-1128" } })
    }

    fn requests(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

struct Page {
    browser: Browser,
    socket: PageSocket,
    bootstrap: Value,
}

impl Page {
    /// Opens the page as a launcher on this device does.
    async fn open(handle: &LocalUiHandle) -> Self {
        let port = handle.port();
        let ticket = mint_ticket(port, handle.owner_secret()).await;
        let (cookie, bootstrap) = redeem_ticket(port, &ticket).await;
        let browser = Browser::new();
        let (socket, verdict) = connect_mode_a_ws(
            port,
            &cookie,
            bootstrap["ws_nonce"].as_str().unwrap(),
            &browser,
            bootstrap["daemon_public_key"].as_str().unwrap(),
        )
        .await;
        assert_eq!(verdict["kind"], "local_connected", "{verdict}");
        Self {
            browser,
            socket,
            bootstrap,
        }
    }

    async fn ask(&mut self, request: Value) -> Result<Value, String> {
        let frame = RelayEnvelope::ClientRequest {
            request_id: random_token(),
            target: ClientTarget {
                daemon_id: Some(self.bootstrap["kernel_id"].as_str().unwrap().to_owned()),
                daemon_alias: None,
            },
            encrypted_request: relay_crypto::encrypt_payload_for_peer(
                &self.browser.private_key,
                self.bootstrap["daemon_public_key"].as_str().unwrap(),
                request.to_string().as_bytes(),
            )
            .unwrap(),
        };
        self.socket
            .send(Message::Text(serde_json::to_string(&frame).unwrap().into()))
            .await
            .unwrap();
        loop {
            let Message::Text(text) = self.socket.next().await.expect("reply").expect("ws ok")
            else {
                continue;
            };
            match serde_json::from_str(&text).unwrap() {
                RelayEnvelope::ClientResponse {
                    error: Some(error), ..
                } => return Err(error.message),
                RelayEnvelope::ClientResponse {
                    encrypted_response: Some(answer),
                    ..
                } => {
                    let plain = relay_crypto::decrypt_payload_for_private_key(
                        &self.browser.private_key,
                        &answer,
                    )
                    .unwrap();
                    return Ok(serde_json::from_slice(&plain.plaintext).unwrap());
                }
                other => panic!("unexpected reply: {other:?}"),
            }
        }
    }

    async fn refused(&mut self, request: Value, reason: &str) {
        let refusal = self
            .ask(request.clone())
            .await
            .expect_err("must be refused");
        assert!(refusal.contains(reason), "{request}: {refusal}");
    }

    fn key_thumbprint(&self) -> String {
        crate::runtime::terminal_pairings::public_key_thumbprint(&self.browser.public_key)
    }
}

/// A kernel no account is linked to, its Cloud, and its own local page.
struct Device {
    kernel: Kernel,
    cloud: Cloud,
    handle: LocalUiHandle,
    _directories: [tempfile::TempDir; 2],
}

impl Device {
    async fn unlinked() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let kernel = Kernel::never_linked(origin.clone());
        let cloud = Cloud::start(listener, origin, &kernel);
        let ui = make_ui_dir();
        let endpoint = tempfile::tempdir().unwrap();
        let handle = kernel
            .direct
            .enable_local_ui(
                ui.path().to_path_buf(),
                endpoint.path().join("local-ui.json"),
            )
            .await
            .unwrap();
        Self {
            kernel,
            cloud,
            handle,
            _directories: [ui, endpoint],
        }
    }
}

#[test]
fn a_local_page_signs_in_only_while_no_account_is_linked() {
    crate::test_support::isolated_env_test!();
    large_stack(async {
        let device = Device::unlinked().await;
        let cloud = &device.cloud;
        let mut page = Page::open(&device.handle).await;
        assert_eq!(page.bootstrap["cloud_origin"], cloud.origin);

        let started = page.ask(cloud.start_request()).await.unwrap();
        assert_eq!(
            started["CloudRelayLoginStarted"]["login"]["user_code"],
            "LINK-1128"
        );
        let polled = page.ask(cloud.poll_request()).await.unwrap();
        assert_eq!(
            polled["CloudRelayLoginPolled"]["result"]["status"],
            "approved"
        );

        // Linked: neither this page nor one opened after linking starts another sign-in.
        let asked = cloud.requests();
        let mut reopened = Page::open(&device.handle).await;
        assert_eq!(reopened.bootstrap["cloud_origin"], cloud.origin);
        // The page that signed in is not the new owner's: this connection may do nothing more.
        for (page, reason) in [(&mut page, NOT_THE_OWNER), (&mut reopened, LINKED)] {
            page.refused(cloud.start_request(), reason).await;
            page.refused(cloud.poll_request(), reason).await;
        }
        assert_eq!(cloud.requests(), asked, "a refusal never reaches Cloud");

        // Signed out: the device can sign in again.
        let state = device.kernel.direct.router.runtime_state();
        state.persist_cloud_relay_profile(None).await.unwrap();
        let mut signed_out = Page::open(&device.handle).await;
        signed_out.ask(cloud.start_request()).await.unwrap();
    });
}

#[test]
fn a_local_page_may_only_start_the_sign_in_and_ask_for_its_result() {
    large_stack(async {
        let device = Device::unlinked().await;
        let mut page = Page::open(&device.handle).await;
        let key = page.key_thumbprint();
        let client = format!("local-ui:{key}");
        for request in [
            json!({ "CloudRelayStatus": null }),
            json!({ "ConnectCloudRelay": null }),
            json!({ "LogoutCloudRelay": {} }),
            json!({ "IssueOwnMachineEnrollment": {} }),
            json!({ "IssueCloudRelayClientToken": {
                "target_daemon_alias": "other", "client_id": client, "public_key_thumbprint": key
            } }),
            json!({ "ResolveKernelClientConnection": {
                "kernel_ref": "other", "client_id": client, "public_key_thumbprint": key
            } }),
        ] {
            page.refused(request, OWNER_ONLY).await;
        }
        assert_eq!(device.cloud.requests(), 0);
    });
}

#[test]
fn only_the_local_page_itself_may_sign_in() {
    large_stack(async {
        let device = Device::unlinked().await;
        let cloud = &device.cloud;
        let page = Page::open(&device.handle).await;
        let other = Browser::new();
        let caller = |browser: &Browser, subject: &str, user: &str| {
            let mut identity = browser.identity();
            identity.subject = subject.into();
            identity.user_id = Some(user.into());
            identity
        };
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;
        let other_key = crate::runtime::terminal_pairings::public_key_thumbprint(&other.public_key);
        for (who, browser, identity) in [
            (
                "a guest",
                &other,
                caller(&other, "browser:guest:tab", "guest"),
            ),
            (
                "a relay client",
                &other,
                caller(&other, "browser:local:tab", owner),
            ),
            (
                "a paired terminal",
                &other,
                caller(&other, "terminal:cli-1", owner),
            ),
            (
                "a client that names itself a local page",
                &other,
                caller(&other, &format!("local-ui:{other_key}"), owner),
            ),
            (
                "another client with the page's key",
                &page.browser,
                caller(&page.browser, "browser:local:tab", owner),
            ),
        ] {
            for request in [cloud.start_request(), cloud.poll_request()] {
                let refusal =
                    terminal_request(&device.kernel, browser, identity.clone(), request, true)
                        .await
                        .expect_err(who);
                let reason = if who == "a guest" {
                    "outside a room"
                } else {
                    OWNER_ONLY
                };
                assert!(
                    refusal.message.contains(reason),
                    "{who}: {}",
                    refusal.message
                );
            }
        }
        assert_eq!(cloud.requests(), 0);
    });
}

#[test]
fn a_local_page_signs_in_only_at_the_address_set_on_this_kernel() {
    large_stack(async {
        let device = Device::unlinked().await;
        let cloud = &device.cloud;
        let mut page = Page::open(&device.handle).await;
        for foreign in ["https://other.example.test", "http://127.0.0.1:1"] {
            page.refused(
                json!({ "StartCloudRelayLogin": { "api_url": foreign } }),
                "signs in only at",
            )
            .await;
            page.refused(
                json!({ "PollCloudRelayLogin": { "api_url": foreign, "device_code": "device-1128" } }),
                "signs in only at",
            )
            .await;
        }

        device
            .kernel
            .update_config(|config| config.cloud_sign_in_origin = None);
        let mut unset = Page::open(&device.handle).await;
        assert_eq!(unset.bootstrap["cloud_origin"], Value::Null);
        unset
            .refused(cloud.start_request(), "set CHARIOX_CLOUD_API_URL")
            .await;
        assert_eq!(cloud.requests(), 0);
    });
}

#[test]
fn a_local_page_offers_no_sign_in_with_a_private_relay() {
    large_stack(async {
        let device = Device::unlinked().await;
        let cloud = &device.cloud;
        device.kernel.configure_self_hosted_relay();
        let mut page = Page::open(&device.handle).await;
        assert_eq!(page.bootstrap["cloud_origin"], Value::Null);
        page.refused(cloud.start_request(), "private relay").await;
        page.refused(cloud.poll_request(), "private relay").await;
        assert_eq!(cloud.requests(), 0);
    });
}

#[test]
fn a_kernel_removed_in_cloud_is_linked_again_by_its_owner() {
    large_stack(async {
        let device = Device::unlinked().await;
        let cloud = &device.cloud;
        let mut stranger = Page::open(&device.handle).await;
        let origin = cloud.origin.clone();
        let mut profile = Kernel::new()
            .direct
            .router
            .relay_config_snapshot()
            .cloud_relay
            .unwrap();
        profile.api_url = origin;
        profile.kernel_unlinked = true;
        device
            .kernel
            .update_config(|config| config.cloud_relay = Some(profile));
        // The first page was admitted before this account owned the kernel.
        assert!(stranger.ask(cloud.start_request()).await.is_err());
        let mut owner = Page::open(&device.handle).await;
        owner.ask(cloud.start_request()).await.unwrap();
        assert_eq!(cloud.requests(), 1);
    });
}

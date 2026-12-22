// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use chariox_relay::protocol::EncryptedRelayPayload;
use ed25519_dalek::{Signer, SigningKey};
use http_body_util::{BodyExt, Full};
use hyper::{header, Request, StatusCode};

async fn post(address: std::net::SocketAddr, origin: &str, body: Vec<u8>) -> (StatusCode, Bytes) {
    let stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let (mut client, connection) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .unwrap();
    tokio::spawn(connection);
    let response = client
        .send_request(
            Request::post(signal::PATH)
                .header(header::HOST, "desk.example")
                .header(header::ORIGIN, origin)
                .body(Full::new(Bytes::from(body)))
                .unwrap(),
        )
        .await
        .unwrap();
    if response.status().is_success() {
        assert_eq!(
            response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            ORIGIN
        );
    }
    (
        response.status(),
        response.into_body().collect().await.unwrap().to_bytes(),
    )
}

fn signed(key: &SigningKey, kernel: &Kernel, browser: &Browser, renewal: bool) -> String {
    let identity = browser.identity();
    let now = crate::session::unix_epoch_ms();
    let (purpose, lifetime, token) = if renewal {
        ("chariox-direct-lease-v1.", 300_000, "renew")
    } else {
        ("chariox-direct-admit-v1.", 30_000, "admit")
    };
    let scope = serde_json::json!({
        "account_id": "account-1", "realm_id": identity.realm_id,
        "user_id": identity.user_id, "subject": identity.subject,
        "target_id": kernel.daemon_id, "public_key_thumbprint": identity.public_key_thumbprint,
        "token_id": token, "issued_at_ms": now, "expires_at_ms": now + lifetime,
    });
    let encoded = URL_SAFE_NO_PAD.encode(scope.to_string());
    let signature = key.sign(format!("{purpose}{encoded}").as_bytes());
    format!("{encoded}.{}", URL_SAFE_NO_PAD.encode(signature.to_bytes()))
}

#[test]
fn screen_signal_opens_and_renews_a_real_data_channel_without_a_relay() {
    crate::test_support::isolated_env_test!();
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let key = SigningKey::from_bytes(&rand::random());
        // The operator set nothing on this machine: its Cloud sent the key with a relay grant.
        let mut config = kernel.projection.snapshot();
        assert!(direct_renew::awaits_issuer_key(&config));
        config.cloud_relay.as_mut().unwrap().direct_lease_public_key =
            Some(URL_SAFE_NO_PAD.encode(key.verifying_key().as_bytes()));
        assert!(!direct_renew::awaits_issuer_key(&config));
        kernel.projection.update(config);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let direct = kernel.direct.clone();
        let server = tokio::spawn(async move { signal::serve(&direct, listener).await });
        let (mut client, offer) = RtcClient::offer();
        let seal = |sender: &Browser, admission: String| {
            let frame = serde_json::json!({"kind":"screen_offer_v1", "ice":"host", "offer":offer, "target":kernel.daemon_id, "admission":admission});
            relay_crypto::encrypt_payload_for_peer(
                &sender.private_key,
                &kernel.daemon_public_key,
                frame.to_string().as_bytes(),
            )
            .unwrap()
        };
        let admission = signed(&key, &kernel, &browser, false);
        let renewal = signed(&key, &kernel, &browser, true);
        let envelope = seal(&browser, admission.clone());
        let body = serde_json::to_vec(&envelope).unwrap();
        for (origin, payload) in [
            ("https://other.example", body.clone()),
            (
                ORIGIN,
                serde_json::to_vec(&seal(&Browser::new(), admission)).unwrap(),
            ),
            (
                ORIGIN,
                serde_json::to_vec(&seal(&browser, renewal.clone())).unwrap(),
            ),
        ] {
            assert_eq!(post(addr, origin, payload).await.0, StatusCode::FORBIDDEN);
        }
        assert!(kernel.direct.grants.lock().unwrap().is_empty());
        let (status, response) = post(addr, ORIGIN, body.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(post(addr, ORIGIN, body).await.0, StatusCode::FORBIDDEN);
        let sealed: EncryptedRelayPayload = serde_json::from_slice(&response).unwrap();
        assert_eq!(sealed.sender_public_key, kernel.daemon_public_key);
        let answer =
            relay_crypto::decrypt_payload_for_private_key(&browser.private_key, &sealed).unwrap();
        let response: serde_json::Value = serde_json::from_slice(&answer.plaintext).unwrap();
        assert_eq!(response["kind"], "screen_answer_v1");
        assert_eq!(response["offer_nonce"], envelope.nonce);
        let grant = &response["LocalBrowserConnectIssued"];
        client.accept(grant["answer"].as_str().unwrap());
        let verdict = rtc_handshake(
            &kernel,
            &browser,
            &mut client,
            grant,
            grant["grant"].as_str().unwrap(),
        )
        .await;
        assert_eq!(verdict["kind"], "local_connected");
        client
            .send_json(serde_json::json!({"kind":"direct_renew", "sequence":1, "proof":renewal}))
            .await;
        assert_eq!(client.next_json().await["kind"], "direct_renewed");
        server.abort();
        let _ = server.await;
    });
}

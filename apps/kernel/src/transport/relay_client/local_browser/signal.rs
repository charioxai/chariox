// SPDX-License-Identifier: AGPL-3.0-only

//! The operator terminates HTTPS and forwards only the signalling path to
//! this loopback listener. No UI, relay tokens or runtime frames cross it.
use super::*;
use crate::runtime::cloud_relay_control::DirectScreenRoute;
use crate::runtime::terminal_pairings::public_key_thumbprint;
use bytes::Bytes;
use chariox_relay::protocol::EncryptedRelayPayload;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{body::Incoming, header, Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use std::convert::Infallible;
use tokio::sync::Semaphore;

pub(super) const PATH: &str = "/direct/v1/signal";
const MAX_BYTES: usize = 16 * 1024;
const MAX_PENDING: usize = 8;
const MAX_RECENT: usize = 512;

#[derive(serde::Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
enum RequestBody {
    #[serde(rename = "screen_offer_v1")]
    Offer {
        target: String,
        admission: String,
        ice: rtc::IcePhase,
        offer: String,
    },
}

#[derive(Default)]
pub(super) struct Recent(std::sync::Mutex<BTreeMap<[u8; 12], u64>>);

impl Recent {
    fn reserve(&self, nonce: &str, expires: u64) -> Option<()> {
        let nonce: [u8; 12] = base64::engine::general_purpose::STANDARD
            .decode(nonce)
            .ok()?
            .try_into()
            .ok()?;
        let mut recent = self.0.lock().expect("direct screen nonce lock");
        let now = crate::session::unix_epoch_ms();
        recent.retain(|_, expiry| *expiry > now);
        if expires <= now || recent.len() >= MAX_RECENT || recent.contains_key(&nonce) {
            return None;
        }
        recent.insert(nonce, expires);
        Some(())
    }
}

fn configured() -> Option<(u16, DirectScreenRoute)> {
    let url = std::env::var("CHARIOX_DIRECT_SCREEN_URL").ok()?;
    let parsed = url::Url::parse(&url).ok()?;
    let port = std::env::var("CHARIOX_DIRECT_SCREEN_PORT")
        .ok()?
        .parse::<u16>()
        .ok()?;
    let network = std::env::var("CHARIOX_DIRECT_SCREEN_NETWORK").unwrap_or_else(|_| "lan".into());
    if port == 0
        || !matches!(network.as_str(), "lan" | "wan")
        || parsed.scheme() != "https"
        || url != format!("{}{PATH}", parsed.origin().ascii_serialization())
    {
        return None;
    }
    Some((port, DirectScreenRoute { url, network }))
}

pub(in crate::transport::relay_client) fn start(direct: Arc<LocalBrowserDirect>) {
    if std::env::var_os("CHARIOX_DIRECT_SCREEN_URL").is_none() {
        return;
    }
    tokio::spawn(async move {
        let Some((port, route)) = configured() else {
            crate::logging::warn_with_fields(
                "daemon.local_browser",
                "check direct screen HTTPS URL, loopback port and network",
                serde_json::json!({}),
            );
            return;
        };
        let listener = match TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await {
            Ok(listener) => listener,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.local_browser",
                    "cannot bind direct screen listener",
                    serde_json::json!({"error": error.to_string()}),
                );
                return;
            }
        };
        let Some(presence) = direct.presence.get() else {
            return;
        };
        presence.advertise(Some(route));
        serve(&direct, listener).await;
        presence.advertise(None);
    });
}

pub(super) async fn serve(direct: &Arc<LocalBrowserDirect>, listener: TcpListener) {
    let health = direct.router.transport_health_store();
    let mut shutdown = direct.shutdown.clone();
    let recent = Arc::new(Recent::default());
    let slots = Arc::new(Semaphore::new(MAX_PENDING));
    while !*shutdown.borrow() {
        let (stream, _) = tokio::select! {
            _ = shutdown.changed() => break,
            accepted = crate::transport::listener_admission::accept_with_backoff(
                &listener, &health, "direct screen signalling",
            ) => accepted,
        };
        let Ok(slot) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let direct = direct.clone();
        let recent = recent.clone();
        tokio::spawn(async move {
            let _slot = slot;
            let service = hyper::service::service_fn(move |request| {
                let direct = direct.clone();
                let recent = recent.clone();
                async move {
                    let response = handle(&direct, &recent, request).await.unwrap_or_else(|| {
                        let mut denied = Response::new(Full::new(Bytes::new()));
                        *denied.status_mut() = StatusCode::FORBIDDEN;
                        denied
                    });
                    Ok::<_, Infallible>(response)
                }
            });
            let connection = hyper::server::conn::http1::Builder::new()
                .keep_alive(false)
                .max_buf_size(MAX_BYTES)
                .serve_connection(TokioIo::new(stream), service);
            let _ = timeout(Duration::from_secs(3), connection).await;
        });
    }
}

async fn handle(
    direct: &Arc<LocalBrowserDirect>,
    recent: &Recent,
    request: Request<Incoming>,
) -> Option<Response<Full<Bytes>>> {
    if request.uri().path_and_query()?.as_str() != PATH
        || request.headers().get_all(header::ORIGIN).iter().count() != 1
        || *direct.shutdown.borrow()
    {
        return None;
    }
    let authority = direct.refresh_authority()?;
    if request.headers().get(header::ORIGIN)?.to_str().ok()? != authority.origin {
        return None;
    }
    // A public HTTPS page can require a private-network preflight even
    // for a simple POST. Respond only for the paired origin and path.
    if request.method() == Method::OPTIONS
        && request
            .headers()
            .get(header::ACCESS_CONTROL_REQUEST_METHOD)?
            == "POST"
    {
        return Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, authority.origin)
            .header(header::ACCESS_CONTROL_ALLOW_METHODS, "POST")
            .header("access-control-allow-private-network", "true")
            .header(header::CACHE_CONTROL, "no-store")
            .body(Full::new(Bytes::new()))
            .ok();
    }
    if request.method() != Method::POST {
        return None;
    }
    let body = Limited::new(request.into_body(), MAX_BYTES)
        .collect()
        .await
        .ok()?
        .to_bytes();
    let envelope: EncryptedRelayPayload = serde_json::from_slice(&body).ok()?;
    let private = direct.router.relay_private_key();
    let plaintext = relay_crypto::decrypt_payload_for_private_key(&private, &envelope).ok()?;
    let RequestBody::Offer {
        target,
        admission,
        ice,
        offer,
    } = serde_json::from_slice(&plaintext.plaintext).ok()?;
    if target != direct.router.relay_daemon_id()
        || direct.refresh_authority().as_ref() != Some(&authority)
    {
        return None;
    }
    let thumbprint = public_key_thumbprint(&plaintext.sender_public_key);
    let identity = direct_renew::screen_identity(
        &direct.router.relay_config_snapshot(),
        &admission,
        &authority,
        &target,
        &thumbprint,
    )?;
    recent.reserve(&envelope.nonce, identity.expires_at_ms)?;
    let mut answer = direct
        .issue_screen_grant(&identity, &offer, ice)
        .await
        .ok()?;
    if *direct.shutdown.borrow() || direct.refresh_authority().as_ref() != Some(&authority) {
        return None;
    }
    answer["kind"] = "screen_answer_v1".into();
    answer["offer_nonce"] = envelope.nonce.into();
    let sealed = relay_crypto::encrypt_payload_for_peer(
        &private,
        &plaintext.sender_public_key,
        &serde_json::to_vec(&answer).ok()?,
    )
    .ok()?;
    let encoded = serde_json::to_vec(&sealed).ok()?;
    if encoded.len() > MAX_BYTES {
        return None;
    }
    Response::builder()
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, authority.origin)
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(encoded)))
        .ok()
}

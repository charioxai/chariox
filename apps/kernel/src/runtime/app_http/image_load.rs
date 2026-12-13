//! Row 961: a person's click in an App view loads the remote images the view
//! keeps blocked (a mail's sender logos and avatars). The kernel fetches each
//! one through the App HTTP transport (public addresses only, no proxy, cookie,
//! referrer or credential), keeps only an `image/*` answer and returns it as a
//! `data:` URL, so the App's frame policy stays `img-src data:` and no App gains
//! network access. The limits are the transport's: every answer travels in one
//! relay reply (1 MiB), so an image whose data: URL cannot fit one reply is
//! answered too large, and images that do not fit this reply are answered
//! deferred for the view to ask again; none is dropped silently.
use super::{
    limits::HttpLimits,
    policy::ApprovedTarget,
    redirect_log,
    transport::{self, Exchange, HttpTransport, ReceivePort},
    Result,
};
use crate::durable_state::DurableKernelStateStore;
use base64::Engine as _;
use std::{future::Future, time::Duration};
use tokio::{sync::watch, time::Instant};

/// The data: URLs one answer may carry, below the 1 MiB relay reply with room
/// for the JSON around them.
pub(crate) const REPLY_BUDGET: usize = 900 * 1024;
/// Largest single image: its base64 data: URL alone fills one answer.
pub(crate) const MAX_IMAGE_BYTES: usize = REPLY_BUDGET / 4 * 3 - 1024;
// One largest image always fits one answer, so a deferred image is never deferred for ever.
const _: () = assert!(MAX_IMAGE_BYTES / 3 * 4 + 64 < REPLY_BUDGET);
/// Most images one call loads (one message's worth).
pub(crate) const MAX_IMAGES: usize = 100;
/// One image, connection to last byte.
const IMAGE_DEADLINE: Duration = Duration::from_secs(60);
/// One answer: images not started by then are deferred, so a hanging host never holds the view.
const CALL_DEADLINE: Duration = Duration::from_secs(45);
/// How long an image waits for a place in the installation's share of the HTTP pool.
const LEASE_WAIT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum ImageOutcome {
    Loaded {
        data_url: String,
    },
    TooLarge {
        limit_bytes: usize,
    },
    /// Fine, but this answer is full: ask again for it.
    Deferred,
    Failed {
        reason: &'static str,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct LoadedImage {
    pub(crate) url: String,
    #[serde(flatten)]
    pub(crate) outcome: ImageOutcome,
}

/// Loads `urls` for one owner's App installation, four at a time (the
/// installation's share of the kernel HTTP pool), until the answer is full.
pub(crate) async fn load_images(
    limits: &HttpLimits,
    store: DurableKernelStateStore,
    owner: &str,
    installation: &str,
    urls: &[String],
) -> Result<Vec<LoadedImage>> {
    let transport = HttpTransport::system()?;
    let redirects = redirect_log::app_log(store, owner.to_owned(), installation.to_owned());
    let answer_by = Instant::now() + CALL_DEADLINE;
    let mut loaded = Vec::with_capacity(urls.len());
    let mut carried = 0usize;
    for batch in urls.chunks(super::MAX_STREAMS_PER_INSTALLATION) {
        if carried >= REPLY_BUDGET || Instant::now() >= answer_by {
            loaded.extend(batch.iter().map(|url| LoadedImage {
                url: url.clone(),
                outcome: ImageOutcome::Deferred,
            }));
            continue;
        }
        let answers = futures_util::future::join_all(batch.iter().map(|url| {
            let transport = &transport;
            let redirects = &redirects;
            async move {
                // Another view or the App's own streams may hold the share for a moment.
                let lease_by = Instant::now() + LEASE_WAIT;
                let lease = loop {
                    match limits.acquire(owner, installation) {
                        Ok(lease) => break lease,
                        Err(_) if Instant::now() < lease_by => {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                        }
                        Err(_) => return ImageOutcome::Deferred,
                    }
                };
                load_one(url, |target, exchange, stopped| {
                    transport.run(target, exchange, stopped, lease, Instant::now(), redirects)
                })
                .await
            }
        }))
        .await;
        for (url, outcome) in batch.iter().zip(answers) {
            let outcome = carry(outcome, &mut carried);
            loaded.push(LoadedImage {
                url: url.clone(),
                outcome,
            });
        }
    }
    Ok(loaded)
}

/// Keeps a loaded image in this answer while it fits, else defers it.
fn carry(outcome: ImageOutcome, carried: &mut usize) -> ImageOutcome {
    match outcome {
        ImageOutcome::Loaded { data_url } if *carried + data_url.len() > REPLY_BUDGET => {
            *carried = REPLY_BUDGET;
            ImageOutcome::Deferred
        }
        ImageOutcome::Loaded { data_url } => {
            *carried += data_url.len();
            ImageOutcome::Loaded { data_url }
        }
        other => other,
    }
}

/// One image: `run` performs the request (the transport in production).
async fn load_one<F, Fut>(url: &str, run: F) -> ImageOutcome
where
    F: FnOnce(ApprovedTarget, Exchange, watch::Receiver<bool>) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    let Ok(target) = ApprovedTarget::person_image(url) else {
        return ImageOutcome::Failed {
            reason: "not_a_web_address",
        };
    };
    let (_upload, receive, exchange) = transport::channels(false);
    let (stop, stopped) = watch::channel(false);
    let exchange_done = run(target, exchange, stopped);
    let read = read_image(receive, &stop);
    match tokio::time::timeout_at(Instant::now() + IMAGE_DEADLINE, async {
        let (_, outcome) = tokio::join!(exchange_done, read);
        outcome
    })
    .await
    {
        Ok(outcome) => outcome,
        Err(_) => ImageOutcome::Failed { reason: "timeout" },
    }
}

async fn read_image(mut receive: ReceivePort, stop: &watch::Sender<bool>) -> ImageOutcome {
    let refuse = |reason| {
        stop.send_replace(true);
        ImageOutcome::Failed { reason }
    };
    let head = match (&mut receive.headers).await {
        Ok(Ok(head)) => head,
        _ => {
            return ImageOutcome::Failed {
                reason: "unreachable",
            }
        }
    };
    if !(200..300).contains(&head.status) {
        return refuse("server_refused");
    }
    let header = |name: &str| {
        head.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    };
    let Some(mime) = header("content-type").and_then(image_type) else {
        return refuse("not_an_image");
    };
    let too_large = || {
        stop.send_replace(true);
        ImageOutcome::TooLarge {
            limit_bytes: MAX_IMAGE_BYTES,
        }
    };
    if header("content-length")
        .and_then(|length| length.trim().parse::<u64>().ok())
        .is_some_and(|length| length > MAX_IMAGE_BYTES as u64)
    {
        return too_large();
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = receive.chunks.recv().await {
        let Ok(chunk) = chunk else {
            return ImageOutcome::Failed {
                reason: "interrupted",
            };
        };
        if bytes.len() + chunk.len() > MAX_IMAGE_BYTES {
            return too_large();
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() {
        return ImageOutcome::Failed { reason: "empty" };
    }
    ImageOutcome::Loaded {
        data_url: format!(
            "data:{mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        ),
    }
}

/// `image/<subtype>` from a Content-Type, lowercased and without parameters.
fn image_type(content_type: &str) -> Option<String> {
    let mime = content_type.split(';').next()?.trim().to_ascii_lowercase();
    let subtype = mime.strip_prefix("image/")?;
    (!subtype.is_empty()
        && subtype
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
    .then_some(mime)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::app_http::{transport::ResponseHead, HttpError};
    use bytes::Bytes;

    type Answer = std::pin::Pin<Box<dyn Future<Output = Result<()>>>>;

    /// Answers the exchange the way the transport would, without a socket.
    fn answering(
        status: u16,
        headers: &[(&str, &str)],
        chunks: Vec<Vec<u8>>,
    ) -> impl FnOnce(ApprovedTarget, Exchange, watch::Receiver<bool>) -> Answer {
        let headers: Vec<(String, String)> = headers
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |target, exchange, stopped| {
            assert_eq!(target.method(), &hyper::Method::GET);
            assert_eq!(
                target.headers().get("accept").unwrap(),
                "image/*",
                "the request asks for an image and carries no App header"
            );
            assert_eq!(
                target.headers().get("user-agent").unwrap(),
                "Mozilla/5.0 (compatible; Chariox image loader)"
            );
            assert_eq!(target.headers().len(), 2);
            Box::pin(async move {
                let (_upload, head, sender) = exchange.fixture_parts();
                let _ = head.send(Ok(ResponseHead {
                    status,
                    headers,
                    url: target.url().to_string(),
                }));
                for chunk in chunks {
                    if *stopped.borrow() || sender.send(Ok(Bytes::from(chunk))).await.is_err() {
                        break;
                    }
                }
                Ok(())
            })
        }
    }

    #[tokio::test]
    async fn an_image_answer_becomes_a_data_url() {
        let png = vec![0x89, b'P', b'N', b'G', 1, 2, 3];
        let outcome = load_one(
            "https://www.gstatic.com/images/branding/googlelogo/2x/googlelogo_color_74x24dp.png",
            answering(
                200,
                &[("content-type", "image/PNG; charset=binary")],
                vec![png[..4].to_vec(), png[4..].to_vec()],
            ),
        )
        .await;
        assert_eq!(
            outcome,
            ImageOutcome::Loaded {
                data_url: format!(
                    "data:image/png;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(&png)
                )
            }
        );
    }

    #[tokio::test]
    async fn a_non_image_a_missing_one_or_a_non_web_address_is_refused() {
        let html = load_one(
            "https://tracker.example/pixel",
            answering(
                200,
                &[("content-type", "text/html")],
                vec![b"<script>".to_vec()],
            ),
        )
        .await;
        assert_eq!(
            html,
            ImageOutcome::Failed {
                reason: "not_an_image"
            }
        );
        let missing = load_one(
            "https://cdn.example/gone.png",
            answering(404, &[("content-type", "image/png")], vec![]),
        )
        .await;
        assert_eq!(
            missing,
            ImageOutcome::Failed {
                reason: "server_refused"
            }
        );
        for url in [
            "file:///etc/passwd",
            "data:image/png;base64,AA",
            "https://user:pw@cdn.example/x.png",
            "cid:logo@x",
        ] {
            let refused = load_one(url, |_, _, _| async { Err(HttpError::Invalid) }).await;
            assert_eq!(
                refused,
                ImageOutcome::Failed {
                    reason: "not_a_web_address"
                },
                "{url}"
            );
        }
        let unreachable = load_one("https://down.example/x.png", |_, exchange, _| async move {
            drop(exchange);
            Err(HttpError::Network)
        })
        .await;
        assert_eq!(
            unreachable,
            ImageOutcome::Failed {
                reason: "unreachable"
            }
        );
    }

    #[test]
    fn images_that_do_not_fit_this_answer_are_deferred_not_dropped() {
        let image = |bytes: usize| ImageOutcome::Loaded {
            data_url: "x".repeat(bytes),
        };
        let mut carried = 0;
        assert_eq!(carry(image(600 * 1024), &mut carried), image(600 * 1024));
        assert_eq!(
            carry(image(400 * 1024), &mut carried),
            ImageOutcome::Deferred
        );
        // Once one image is deferred the answer is closed, so the view asks again in order.
        assert_eq!(carry(image(10), &mut carried), ImageOutcome::Deferred);
        let refused = ImageOutcome::Failed {
            reason: "not_an_image",
        };
        assert_eq!(carry(refused.clone(), &mut carried), refused);
    }

    #[tokio::test]
    async fn an_image_over_the_limit_is_answered_too_large_and_its_transfer_stops() {
        let declared = load_one(
            "https://cdn.example/huge.jpg",
            answering(
                200,
                &[
                    ("content-type", "image/jpeg"),
                    ("content-length", &(MAX_IMAGE_BYTES + 1).to_string()),
                ],
                vec![],
            ),
        )
        .await;
        assert_eq!(
            declared,
            ImageOutcome::TooLarge {
                limit_bytes: MAX_IMAGE_BYTES
            }
        );
        let chunk = vec![0u8; 1024 * 1024];
        let streamed = load_one(
            "https://cdn.example/huge-undeclared.jpg",
            answering(200, &[("content-type", "image/jpeg")], vec![chunk; 11]),
        )
        .await;
        assert_eq!(
            streamed,
            ImageOutcome::TooLarge {
                limit_bytes: MAX_IMAGE_BYTES
            }
        );
    }
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Who waits for whose Cloud question: the kernel list and the metadata grants. A Cloud that needs
//! 8 s answers the list (20 s) and never a grant (two tries of 6 s).

use super::authorization::{self, GrantedKernels};
use super::authorization_tests::hosted_config;
use super::{find_kernel_or_machine, get_live_kernel};
use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::runtime::cloud_api_client::{
    relay_metadata_discovery_config_for, relay_metadata_discovery_config_granting,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::{advance, pause, timeout, Instant};

#[derive(Clone, Debug)]
struct Question {
    /// The kernels a grant is asked for; `None` asks for the list.
    grant: Option<Vec<String>>,
    /// How many questions of this kind Cloud had before.
    before: usize,
    /// How many questions of both kinds Cloud had before.
    before_both: usize,
}

enum Answer {
    Good,
    Status(&'static str, &'static str),
    /// The caller's time runs out: the connection closes without an answer.
    Nothing,
}

type Asked = Arc<Mutex<Vec<Question>>>;

/// A Cloud whose answers take their time on the test's paused clock.
async fn cloud(answer: fn(&Question) -> (u64, Answer)) -> (DaemonConfig, Asked) {
    cloud_with_online_targets(answer, 1).await
}

async fn cloud_with_online_targets(
    answer: fn(&Question) -> (u64, Answer),
    online_count: usize,
) -> (DaemonConfig, Asked) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = hosted_config(
        format!("http://{}", listener.local_addr().unwrap()),
        "ws://127.0.0.1:1".into(),
    );
    let profile = config.cloud_relay.as_mut().unwrap();
    profile.kernel_credential = Some("synthetic-enrollment".into());
    profile.kernel_public_key_thumbprint = Some("synthetic-pin".into());
    let asked = Asked::default();
    let seen = asked.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            let body = loop {
                let n = stream.read(&mut chunk).await.unwrap();
                assert_ne!(n, 0);
                request.extend_from_slice(&chunk[..n]);
                let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
                    continue;
                };
                let length: usize = String::from_utf8_lossy(&request[..end])
                    .to_ascii_lowercase()
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .map_or(0, |s| s.trim().parse().unwrap());
                if request.len() >= end + 4 + length {
                    break request[end + 4..].to_vec();
                }
            };
            let grant = (!request.starts_with(b"GET /relay/targets?")).then(|| {
                assert!(request.starts_with(b"POST /relay/token "));
                let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let targets = body["allowedTargets"].clone();
                // No limit on the kernels is not the same as no kernel.
                serde_json::from_value(targets).unwrap_or_else(|_| vec!["every".to_string()])
            });
            let question = {
                let mut seen = seen.lock().unwrap();
                let before = seen
                    .iter()
                    .filter(|other| other.grant.is_some() == grant.is_some())
                    .count();
                let question = Question {
                    grant,
                    before,
                    before_both: seen.len(),
                };
                seen.push(question.clone());
                question
            };
            // Everyone else reaches the place where they wait before time passes.
            tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(20)))
                .await
                .unwrap();
            let (seconds, answer) = answer(&question);
            advance(Duration::from_secs(seconds)).await;
            let good = match &question.grant {
                None => {
                    let mut entries: Vec<_> = if online_count == 1 {
                        vec![serde_json::json!({"daemonId": "one", "status": "ONLINE"})]
                    } else {
                        (0..online_count)
                            .map(|i| {
                                serde_json::json!({
                                    "daemonId": format!("online-{i:02}"),
                                    "status": "ONLINE"
                                })
                            })
                            .collect()
                    };
                    entries.push(serde_json::json!({"daemonId": "two", "status": "OFFLINE"}));
                    serde_json::json!({"targets": entries}).to_string()
                }
                Some(targets) => serde_json::json!({
                    "token": targets.join("+"),
                    "expiresAt": "2099-01-01T00:00:00Z",
                })
                .to_string(),
            };
            let (status, body) = match answer {
                Answer::Good => ("200 OK", good.as_str()),
                Answer::Status(status, body) => (status, body),
                Answer::Nothing => continue,
            };
            let reply = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            stream.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    pause();
    (config, asked)
}

fn lists(asked: &Asked) -> usize {
    let asked = asked.lock().unwrap();
    asked.iter().filter(|q| q.grant.is_none()).count()
}

/// The requests for a grant of exactly these kernels.
fn grants_for(asked: &Asked, targets: &[&str]) -> usize {
    let asked = asked.lock().unwrap();
    asked
        .iter()
        .filter(|q| {
            q.grant
                .as_ref()
                .is_some_and(|got| got.iter().eq(targets.iter()))
        })
        .count()
}

fn grants(asked: &Asked) -> usize {
    let all = asked.lock().unwrap().len();
    all - lists(asked)
}

type Granted = Result<Option<String>, String>;

/// What a caller gets, and after how long. A caller that hangs fails here.
async fn after<F>(asking: F) -> (Duration, Granted)
where
    F: std::future::Future<Output = Result<DaemonConfig, DaemonError>>,
{
    let from = Instant::now();
    let granted = timeout(Duration::from_secs(600), asking)
        .await
        .expect("the caller hangs")
        .map(|config| config.relay_token)
        .map_err(|error| error.to_string());
    (from.elapsed(), granted)
}

/// A message to, and a borrow from, the kernel `one`.
async fn message(config: &DaemonConfig) -> (Duration, Granted) {
    after(relay_metadata_discovery_config_for(config, "one")).await
}

async fn machine_list(config: &DaemonConfig) -> (Duration, Granted) {
    after(relay_metadata_discovery_config_granting(
        config,
        GrantedKernels::Linked,
    ))
    .await
}

async fn grant(config: &DaemonConfig, targets: &[&str]) -> Result<String, DaemonError> {
    let targets = targets.iter().map(|target| target.to_string()).collect();
    timeout(
        Duration::from_secs(600),
        authorization::cloud_metadata_token_for_targets(config, Some(targets)),
    )
    .await
    .expect("the caller hangs")
}

fn too_slow_for_a_grant(question: &Question) -> (u64, Answer) {
    match question.grant {
        None => (8, Answer::Good),
        Some(_) => (6, Answer::Nothing),
    }
}

/// One failed grant question is two requests.
const TRIES: usize = 2;

// The home has just started, a message, a borrow and the machine list ask at the same time. The
// message looks at the list twice; the grant question of the machine list came between its looks,
// and the message waited 12 s for it, found the list too old and began again.
#[tokio::test]
async fn a_message_does_not_wait_for_one_grant_question_after_another() {
    let mut seen = Vec::new();
    for order in 0..3 {
        let (config, asked) = cloud(too_slow_for_a_grant).await;
        let (message, borrow, list) = match order {
            0 => {
                let (list, message, borrow) =
                    tokio::join!(machine_list(&config), message(&config), message(&config));
                (message, borrow, list)
            }
            1 => tokio::join!(message(&config), message(&config), machine_list(&config)),
            _ => {
                let (message, list, borrow) =
                    tokio::join!(message(&config), machine_list(&config), message(&config));
                (message, borrow, list)
            }
        };
        for (_, granted) in [&message, &borrow, &list] {
            let error = granted.as_ref().unwrap_err();
            assert!(error.contains("`cloud relay request` failed"), "{error}");
        }
        seen.push((
            message.0.as_secs(),
            borrow.0.as_secs(),
            list.0.as_secs(),
            lists(&asked),
            grants(&asked),
        ));
        tokio::time::resume();
    }
    println!("message s, borrow s, machine list s, list requests, grant requests: {seen:?}");
    for (message, borrow, list, lists, grants) in seen {
        assert!(message <= 21 && borrow <= 21 && list <= 21);
        assert_eq!((lists, grants), (1, TRIES));
    }
}

// What a real start looks like: the provider catalog reads the machine list twice, one message
// follows. It took 53 s: list 8, grant 12, grant 12, list again 8, its own grant 12.
#[tokio::test]
async fn a_message_right_after_a_start_waits_for_one_list_and_one_grant() {
    let (config, asked) = cloud(too_slow_for_a_grant).await;
    let (_, _, (waited, granted)) = tokio::join!(
        machine_list(&config),
        machine_list(&config),
        message(&config)
    );
    granted.unwrap_err();
    println!(
        "message {} s, {} list requests, {} grant requests",
        waited.as_secs(),
        lists(&asked),
        grants(&asked)
    );
    assert!(waited <= Duration::from_secs(21));
    assert_eq!((lists(&asked), grants(&asked)), (1, TRIES));
}

#[tokio::test]
async fn one_message_alone_asks_for_one_grant() {
    let (config, asked) = cloud(too_slow_for_a_grant).await;
    let profile = config.cloud_relay.as_ref().unwrap();
    authorization::routing_directory(profile).await.unwrap();
    let (waited, granted) = message(&config).await;
    granted.unwrap_err();
    assert_eq!(waited.as_secs(), 12, "the list is kept already");
    assert_eq!((lists(&asked), grants(&asked)), (1, TRIES));
}

#[tokio::test]
async fn a_cloud_that_does_not_answer_fails_everyone_who_waited_and_nobody_later() {
    let (config, asked) = cloud(|question| match question.grant {
        Some(_) if question.before < TRIES => (6, Answer::Nothing),
        _ => (0, Answer::Good),
    })
    .await;
    // Also other targets: no answer says nothing about any of them.
    let waited = tokio::join!(
        grant(&config, &["one"]),
        grant(&config, &["one"]),
        grant(&config, &["one", "two"])
    );
    for failed in [waited.0, waited.1, waited.2] {
        assert!(matches!(
            failed,
            Err(DaemonError::LocalTransport {
                operation: "cloud relay request",
                ..
            })
        ));
    }
    assert_eq!(grants(&asked), TRIES, "one question for all three");
    advance(Duration::from_millis(1)).await;
    assert_eq!(grant(&config, &["one"]).await.unwrap(), "one");
    assert_eq!(grants(&asked), TRIES + 1, "whoever comes later asks Cloud");
}

#[tokio::test]
async fn a_refused_grant_is_refused_only_to_those_who_asked_for_the_same() {
    let (config, asked) = cloud(|question| match &question.grant {
        Some(targets) if targets == &["one"] => (1, Answer::Status("403 Forbidden", "{}")),
        _ => (1, Answer::Good),
    })
    .await;
    // The third asker waited too: the grant for "two" in between does not end its refusal.
    let (first, one_more, same, other) = tokio::join!(
        grant(&config, &["one"]),
        grant(&config, &["two"]),
        grant(&config, &["one"]),
        grant(&config, &["one", "two"])
    );
    for refused in [first, same] {
        assert!(refused.unwrap_err().to_string().contains("403"));
    }
    assert_eq!(grants_for(&asked, &["one"]), 1);
    assert_eq!(other.unwrap(), "one+two");
    assert_eq!(one_more.unwrap(), "two");
}

#[tokio::test]
async fn a_refusal_reaches_no_other_daemon_and_no_question_without_a_limit() {
    let (config, asked) = cloud(|question| match question.before {
        0 => (1, Answer::Status("403 Forbidden", "{}")),
        _ => (1, Answer::Good),
    })
    .await;
    let mut other = config.clone();
    other.daemon_id = "another-daemon".into();
    let (refused, granted, every) = tokio::join!(
        grant(&config, &[]),
        grant(&other, &[]),
        authorization::cloud_metadata_token_for_targets(&config, None)
    );
    assert!(refused.unwrap_err().to_string().contains("403"));
    assert_eq!(granted.unwrap(), "", "it asked for itself");
    assert_eq!(every.unwrap(), "every", "it asked for itself");
    assert_eq!(grants(&asked), 3);
}

#[tokio::test]
async fn a_grant_reaches_only_those_who_asked_for_the_same_kernels() {
    let (config, asked) = cloud(|_| (1, Answer::Good)).await;
    let (first, other, same, one_more) = tokio::join!(
        grant(&config, &["one"]),
        grant(&config, &["one", "two"]),
        grant(&config, &["one"]),
        grant(&config, &["two"])
    );
    let got = [first, other, same, one_more].map(Result::unwrap);
    assert_eq!(got, ["one", "one+two", "one", "two"]);
    assert_eq!(grants(&asked), 3);
}

#[tokio::test]
async fn a_failed_grant_and_a_failed_list_do_not_mix() {
    let (config, asked) = cloud(|question| match &question.grant {
        Some(targets) if targets == &["one"] => (1, Answer::Nothing),
        None if question.before > 0 => (1, Answer::Nothing),
        _ => (0, Answer::Good),
    })
    .await;
    message(&config).await.1.unwrap_err();
    let profile = config.cloud_relay.as_ref().unwrap();
    authorization::routing_directory(profile).await.unwrap();
    assert_eq!(lists(&asked), 1, "the kept list is still good");
    advance(Duration::from_secs(6)).await;
    assert_eq!(
        machine_list(&config).await.1.unwrap().as_deref(),
        Some("one+two"),
        "the last list routes and the grant is asked for"
    );
    assert_eq!(lists(&asked), 2);
}

const WAIT: Answer = Answer::Status("429 Too Many Requests\r\nRetry-After: 37", "{}");

#[tokio::test]
async fn clouds_wait_holds_for_the_list_and_for_the_grants() {
    // It came with a grant question ...
    let (config, asked) = cloud(|question| match question.grant {
        Some(_) => (1, WAIT),
        None => (0, Answer::Good),
    })
    .await;
    let profile = config.cloud_relay.as_ref().unwrap();
    authorization::routing_directory(profile).await.unwrap();
    let limited = tokio::join!(
        grant(&config, &["one"]),
        grant(&config, &["one"]),
        grant(&config, &["two"])
    );
    for result in [limited.0, limited.1, limited.2] {
        assert!(matches!(
            result,
            Err(DaemonError::CloudDiscoveryLimited { .. })
        ));
    }
    advance(Duration::from_secs(6)).await;
    authorization::routing_directory(profile)
        .await
        .map(|_| ())
        .unwrap_err();
    assert_eq!((lists(&asked), grants(&asked)), (1, 1));
    tokio::time::resume();

    // ... or with a list question.
    let (config, asked) = cloud(|question| match question.grant {
        None => (1, WAIT),
        Some(_) => (0, Answer::Good),
    })
    .await;
    let profile = config.cloud_relay.as_ref().unwrap();
    authorization::routing_directory(profile)
        .await
        .map(|_| ())
        .unwrap_err();
    assert!(matches!(
        grant(&config, &["one"]).await,
        Err(DaemonError::CloudDiscoveryLimited { .. })
    ));
    assert_eq!((lists(&asked), grants(&asked)), (1, 0));
}

// A grant question and a list question are out together. The first answer says 37 s, the second
// one 1 s.
#[tokio::test]
async fn the_longer_of_two_waits_of_cloud_counts() {
    let (config, asked) = cloud(|question| match question.before_both {
        0 => (0, Answer::Good),
        1 => (0, WAIT),
        _ => (
            0,
            Answer::Status("429 Too Many Requests\r\nRetry-After: 1", "{}"),
        ),
    })
    .await;
    let profile = config.cloud_relay.as_ref().unwrap();
    authorization::routing_directory(profile).await.unwrap();
    advance(Duration::from_secs(6)).await;
    let (list, limited) = tokio::join!(
        authorization::routing_directory(profile),
        grant(&config, &["one"])
    );
    assert!(list.is_err() && limited.is_err());
    let before = asked.lock().unwrap().len();
    advance(Duration::from_secs(2)).await;
    assert!(matches!(
        grant(&config, &["one"]).await,
        Err(DaemonError::CloudDiscoveryLimited { .. })
    ));
    assert_eq!(asked.lock().unwrap().len(), before, "37 s are not over");
}

#[tokio::test]
async fn a_grant_is_not_asked_for_a_kernel_that_a_newer_list_no_longer_has() {
    let (config, asked) = cloud(|_| (0, Answer::Good)).await;
    let profile = config.cloud_relay.as_ref().unwrap();
    authorization::routing_directory(profile).await.unwrap();
    // The caller still holds an older list, with a kernel that was removed since.
    assert_eq!(grant(&config, &["one", "removed"]).await.unwrap(), "one");
    assert_eq!(grants_for(&asked, &["one"]), 1);
    // None of them is left: the grant names no kernel, which Cloud and the relay read as none.
    assert_eq!(grant(&config, &["removed"]).await.unwrap(), "");
    assert_eq!(grants_for(&asked, &[]), 1);
    assert_eq!(grants(&asked), 2);
}

#[tokio::test]
async fn a_grant_asker_that_gives_up_leaves_no_failure_and_nobody_hanging() {
    let (config, _) = cloud(|question| match question.grant {
        Some(_) if question.before == 0 => (30, Answer::Nothing),
        _ => (0, Answer::Good),
    })
    .await;
    let targets = || Some(["one".to_string()].into());
    let (gave_up, waited) = tokio::join!(
        timeout(
            Duration::from_secs(10),
            authorization::cloud_metadata_token_for_targets(&config, targets())
        ),
        grant(&config, &["one"])
    );
    assert!(gave_up.is_err(), "the first asker gave up");
    assert_eq!(waited.unwrap(), "one", "the second one asked Cloud itself");
}

// Every attempt of a look for a kernel makes its own grant. If Cloud does not answer the first
// one, two more would hold the caller up for another 24 s.
#[tokio::test]
async fn a_look_for_a_kernel_waits_for_one_silent_grant_question() {
    let (config, asked) = cloud(too_slow_for_a_grant).await;
    let from = Instant::now();
    let looked = timeout(Duration::from_secs(600), get_live_kernel(&config, "one"))
        .await
        .expect("the caller hangs");
    assert!(looked.is_err());
    assert!(from.elapsed() <= Duration::from_secs(21));
    assert_eq!((lists(&asked), grants(&asked)), (1, TRIES));
}

fn silent_after_the_first_list(question: &Question) -> (u64, Answer) {
    match question.grant {
        None if question.before == 0 => (0, Answer::Good),
        None => (20, Answer::Nothing),
        Some(_) => (6, Answer::Nothing),
    }
}

// An agent names a machine that is off while Cloud takes every question and never answers. Each
// step of the look asked for the list and for a grant that could not name that machine: 128 s.
#[tokio::test]
async fn a_look_for_a_machine_that_is_off_waits_for_a_silent_cloud_once() {
    let (config, asked) = cloud(silent_after_the_first_list).await;
    let profile = config.cloud_relay.as_ref().unwrap();
    authorization::routing_directory(profile).await.unwrap();
    advance(Duration::from_secs(6)).await;
    let from = Instant::now();
    // A start looks once more in each of its next steps, right after the first look.
    for _ in 0..3 {
        let looked = timeout(
            Duration::from_secs(600),
            find_kernel_or_machine(&config, "two", true),
        )
        .await
        .expect("the caller hangs");
        assert!(looked.is_err());
        assert!(authorization::cloud_is_silent(&config));
    }
    assert!(
        from.elapsed() <= Duration::from_secs(23),
        "{:?}",
        from.elapsed()
    );
    assert_eq!((lists(&asked), grants(&asked)), (2, 0));
}

// Above the 64-target grant batch limit, an offline target with zero cached batch grants must
// still refuse after the silent list check instead of asking silent Cloud for per-batch grants.
#[tokio::test]
async fn a_look_for_a_machine_that_is_off_with_over_64_online_targets_waits_for_silent_cloud_once()
{
    let (config, asked) = cloud_with_online_targets(silent_after_the_first_list, 65).await;
    let profile = config.cloud_relay.as_ref().unwrap();
    authorization::routing_directory(profile).await.unwrap();
    advance(Duration::from_secs(6)).await;
    let from = Instant::now();
    for _ in 0..3 {
        let looked = timeout(
            Duration::from_secs(600),
            find_kernel_or_machine(&config, "two", true),
        )
        .await
        .expect("the caller hangs");
        assert!(looked.is_err());
        assert!(authorization::cloud_is_silent(&config));
    }
    assert!(
        from.elapsed() <= Duration::from_secs(23),
        "{:?}",
        from.elapsed()
    );
    assert_eq!((lists(&asked), grants(&asked)), (2, 0));
}

// Silence is no answer about a kernel on the list: its grant is still asked for.
#[tokio::test]
async fn a_kernel_on_the_last_list_is_asked_for_while_cloud_is_silent() {
    let (config, asked) = cloud(|question| match question.grant {
        None if question.before == 0 => (0, Answer::Good),
        None => (20, Answer::Nothing),
        Some(_) => (0, Answer::Good),
    })
    .await;
    let profile = config.cloud_relay.as_ref().unwrap();
    authorization::routing_directory(profile).await.unwrap();
    advance(Duration::from_secs(6)).await;
    let (waited, granted) = message(&config).await;
    assert_eq!(granted.unwrap().as_deref(), Some("one"));
    assert!(waited <= Duration::from_secs(21));
    assert_eq!((lists(&asked), grants(&asked)), (2, 1));
    assert!(
        !authorization::cloud_is_silent(&config),
        "it answered since"
    );
}

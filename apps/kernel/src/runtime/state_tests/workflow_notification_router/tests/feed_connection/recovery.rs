// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::durable_state::workflow_notifications::NotificationOperation;
use crate::session::unix_epoch_ms;
use flate2::{write::GzEncoder, Compression};
use sha2::{Digest, Sha256};
use std::io::Write;

fn public_files(
    now: u64,
    retained: u64,
) -> impl Fn(&str, usize) -> Vec<u8> + Send + Sync + 'static {
    let first = now - retained;
    let line = move |hour: u64| {
        if hour + 2 >= now && hour < now {
            let version = if hour + 2 == now { "2.4.1" } else { "2.4.2" };
            format!(
                "{}\n",
                json!({"kind":"release","occurrence_id":format!("release:{version}"),"revision":version,"package":"pine-kit","versions":[version],"ecosystem":"npm"})
            )
        } else {
            String::new()
        }
    };
    let descriptor = |hour| {
        let text = line(hour);
        json!({"hour":hour,"sha256":format!("{:x}",Sha256::digest(text.as_bytes())),"count":text.lines().count()})
    };
    let index=json!({"hours":(first..now).map(descriptor).collect::<Vec<_>>(),"warnings":descriptor(now)}).to_string();
    move |path, _| {
        if path == "/public/index.json" {
            return index.as_bytes().to_vec();
        }
        let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
        if !path.starts_with("/public/warnings-") {
            let h = path
                .strip_prefix("/public/")
                .unwrap()
                .strip_suffix(".gz")
                .unwrap()
                .parse()
                .unwrap();
            assert!((first..now).contains(&h));
            gzip.write_all(line(h).as_bytes()).unwrap();
        }
        gzip.finish().unwrap()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Expired,
    MissingFolder,
    BrokenLock,
    OversizeLock,
    #[cfg(unix)]
    LinkedLock,
    OutboxFull,
    Rejoined,
    Unchanged,
    Future,
}

async fn check(case: Case) {
    let now = unix_epoch_ms() / 3_600_000;
    let index_hour = if case == Case::Future { now + 1 } else { now };
    let (url, service, mut seen) = serve(public_files(
        index_hour,
        if case == Case::Expired { 168 } else { 2 },
    ))
    .await;
    let mut f = Fixture::new();
    let (garden, _, garden_target) = f.workflow("garden-releases");
    let (shed, _, shed_target) = f.workflow("shed-releases");
    let mut config = router_config(&f);
    config.event_registry_url = Some(url.clone());
    config.event_generator_management_targets.insert(
        GENERATOR.into(),
        crate::config::EventGeneratorManagementTarget {
            url,
            registry_discovered: false,
        },
    );
    let router = router_on(&mut f, DaemonApp::bootstrap(config).unwrap());
    let state = router.runtime_state();
    let manifest = r#"{"dependencies":{"pine-kit":"2.4.0"}}"#;
    std::fs::write(f.root.join("package.json"), manifest).unwrap();
    let missing = f.root.join("missing");
    let project = |id: &str, folder: &std::path::Path| {
        RuntimeProject::new(
            id,
            "local",
            folder.to_str().unwrap(),
            id,
            RuntimeProjectKind::Named,
        )
    };
    state
        .owned
        .session_store
        .restore_projects(vec![project("garden", &f.root), project("shed", &missing)]);
    let source = state
        .owned
        .software_updates_source("local", "garden")
        .unwrap();
    let sub = f.attach(&source, &garden, &garden_target);
    let start = match case {
        Case::Expired | Case::Rejoined => now - 192,

        Case::Future | Case::Unchanged => now,
        _ => now - 2,
    };
    set_next_hour(&f, &source.source_id, start);
    if case == Case::Rejoined {
        f.store
            .notify(NotificationOperation::Detach {
                owner: "local".into(),
                kernel: sub.target_kernel_id,
                subscription_id: sub.subscription_id,
            })
            .unwrap();
        assert!(f
            .store
            .notification_subscriptions("local")
            .unwrap()
            .is_empty());
        f.attach(&source, &garden, &garden_target);
    }
    let lock = missing.join("package-lock.json");
    if start == now - 2 {
        let other = state
            .owned
            .software_updates_source("local", "shed")
            .unwrap();
        let recipient = f.attach(&other, &shed, &shed_target);
        if case != Case::MissingFolder {
            std::fs::create_dir(&missing).unwrap();
            std::fs::write(missing.join("package.json"), manifest).unwrap();
        }
        match case {
            Case::BrokenLock => std::fs::write(&lock, "{").unwrap(),
            Case::OversizeLock => std::fs::File::create(&lock)
                .unwrap()
                .set_len(33 * 1024 * 1024)
                .unwrap(),
            #[cfg(unix)]
            Case::LinkedLock => {
                std::os::unix::fs::symlink(missing.join("package.json"), &lock).unwrap()
            }
            Case::OutboxFull => {
                use crate::durable_state::workflow_notifications::{
                    insert_receipt_row, MAX_PENDING,
                };
                let mut db = rusqlite::Connection::open(f.store.path()).unwrap();
                let tx = db.transaction().unwrap();
                let at = unix_epoch_ms();
                for n in 0..MAX_PENDING {
                    let env = crate::local::WorkflowNotificationEnvelope {
                        source_id: other.source_id.clone(),
                        display_name: other.display_name.clone(),
                        occurrence_id: format!("backlog_{n}"),
                        output: crate::session::WorkflowOutputPayload::new(
                            "Previous notice".to_string(),
                            vec![],
                        ),
                        ancestry: vec![],
                        deadline_ms: at + 600_000,
                    };
                    insert_receipt_row(&tx, &recipient, &env, "accepted", at).unwrap();
                }
                tx.commit().unwrap();
            }
            _ => {}
        }
        set_next_hour(&f, &other.source_id, start);
    }
    state.ensure_software_updates_connection().await.unwrap();
    assert_eq!(
        router
            .reconcile_pending_event_connections()
            .await
            .unwrap()
            .completed,
        1
    );
    let result = state.ensure_software_updates_connection().await;
    let messages = || {
        f.candidates(false)
            .into_iter()
            .map(|(s, e)| (s.source_id, e.output.message().to_string()))
            .collect::<Vec<_>>()
    };
    let first = messages();
    let mut paths = Vec::new();
    while let Ok((path, _)) = seen.try_recv() {
        if path.starts_with("/public/") {
            paths.push(path)
        }
    }
    assert_eq!(
        paths.first().map(String::as_str),
        Some("/public/index.json")
    );
    match case {
        Case::Unchanged => {
            result.unwrap();
            assert_eq!(paths.len(), 2);
            state
                .owned
                .software_archive_refresh
                .store(true, std::sync::atomic::Ordering::Release);
            state.ensure_software_updates_connection().await.unwrap();
            let requests = std::iter::from_fn(|| seen.try_recv().ok())
                .map(|(path, _)| path)
                .collect::<Vec<_>>();
            assert_eq!(
                requests,
                ["/public/index.json"],
                "unchanged warnings should not download or rescan"
            );
        }
        Case::Expired => {
            result.unwrap();
            assert_eq!(paths[1], format!("/public/{}.gz", now - 168));
            assert_eq!(first.len(), 3, "one gap notice and two releases");
            assert!(first.iter().any(|(_, text)| text.contains("missed")));
            for v in ["2.4.1", "2.4.2"] {
                assert!(first.iter().any(|(_, text)| text.contains(v)))
            }
            state.ensure_software_updates_connection().await.unwrap();
            assert_eq!(messages(), first);
        }
        Case::Rejoined => {
            result.unwrap();
            assert!(first.is_empty());
            assert_eq!(paths.len(), 2, "only index and current warnings");
            assert!(paths[1].starts_with(&format!("/public/warnings-{now}-")));
        }
        Case::Future => {
            assert!(result.is_err());
            assert_eq!(paths.len(), 1, "no download from a future index");
            assert!(first.is_empty());
        }
        _ => {
            assert_eq!(
                first
                    .iter()
                    .filter(|(id, _)| id == &source.source_id)
                    .count(),
                2,
                "healthy project must receive both hours: {result:?}"
            );
            assert_eq!(
                first
                    .iter()
                    .filter(|(id, _)| id != &source.source_id)
                    .count(),
                usize::from(case != Case::OutboxFull),
                "one notice unless the outbox cannot accept it yet"
            );
            assert!(result.is_err());
            assert!(state.ensure_software_updates_connection().await.is_err());
            assert_eq!(
                messages(),
                first,
                "repeated failure must not repeat the notice"
            );
            match case {
                Case::MissingFolder => {
                    std::fs::create_dir(&missing).unwrap();
                    std::fs::write(missing.join("package.json"), manifest).unwrap();
                }
                Case::OutboxFull => {
                    rusqlite::Connection::open(f.store.path()).unwrap()
                       .execute("DELETE FROM app_outbox WHERE state='accepted' AND occurrence_id LIKE 'backlog_%'", []).unwrap();
                }
                _ => std::fs::remove_file(lock).unwrap(),
            }
            state.ensure_software_updates_connection().await.unwrap();
            let recovered = messages();
            assert_eq!(
                recovered
                    .iter()
                    .filter(|(_, text)| text.contains("delayed"))
                    .count(),
                1
            );
            for v in ["2.4.1", "2.4.2"] {
                assert_eq!(
                    recovered
                        .iter()
                        .filter(|(_, text)| text.contains(v))
                        .count(),
                    2
                )
            }
        }
    }
    drop((router, state));
    service.abort();
    let _ = service.await;
    cleanup(f);
}

#[tokio::test]
async fn software_updates_eight_days_offline_notifies_once_and_continues() {
    check(Case::Expired).await
}
#[tokio::test]
async fn software_updates_missing_folder_does_not_hold_other_projects() {
    check(Case::MissingFolder).await
}
#[tokio::test]
async fn software_updates_last_unsubscribe_then_rejoin_starts_today() {
    check(Case::Rejoined).await
}
#[tokio::test]
async fn software_updates_future_index_stops_before_downloading() {
    check(Case::Future).await
}

#[tokio::test]
async fn software_updates_unchanged_warnings_are_not_downloaded_again() {
    check(Case::Unchanged).await
}

#[tokio::test]
async fn software_updates_unreadable_locks_do_not_hold_other_projects() {
    check(Case::BrokenLock).await;
    check(Case::OversizeLock).await;
    #[cfg(unix)]
    check(Case::LinkedLock).await;
}

#[tokio::test]
async fn software_updates_full_queue_retries_notice_then_delivers_and_other_projects_continue() {
    check(Case::OutboxFull).await;
}

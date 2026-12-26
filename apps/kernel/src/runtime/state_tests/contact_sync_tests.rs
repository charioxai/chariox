// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Two and three machines of one person, each with its own store. Made-up contacts only.
use std::sync::atomic::{AtomicUsize, Ordering};

use super::super::peer_agent_outbound::peer_agent_link_for_tests;
use super::*;
use crate::local::ContactPhone;
use crate::person_contacts::{ContactRecord, Details, Item};
use crate::runtime::router::CommandRouter;
use crate::{DaemonApp, DaemonConfig};

/// The smallest picture there is.
const PHOTO: &[u8] =
    b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00";

struct Kernel {
    id: String,
    router: CommandRouter,
    /// So many requests are answered before the connection breaks.
    answers: Arc<AtomicUsize>,
    /// What it was asked, in order.
    asked: Arc<Mutex<Vec<&'static str>>>,
}

impl Kernel {
    /// A machine the others reach.
    fn new() -> Self {
        let id = format!("contacts-{}", uuid::Uuid::new_v4());
        let mut config = DaemonConfig::for_tests();
        config.daemon_id.clone_from(&id);
        let app = DaemonApp::bootstrap(config).unwrap();
        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 1);
        let kernel = Self {
            id,
            router,
            answers: Arc::new(AtomicUsize::new(usize::MAX)),
            asked: Arc::default(),
        };
        let (state, answers) = (kernel.state(), Arc::clone(&kernel.answers));
        let asked = Arc::clone(&kernel.asked);
        peer_agent_link_for_tests::register(
            &kernel.id,
            &kernel.id,
            Arc::new(move |from: String, _owner: String, request| {
                let state = state.clone();
                let answers = answers
                    .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                        left.checked_sub(1)
                    })
                    .is_ok();
                asked.lock().unwrap().push(match &request {
                    RelayPeerRequest::ReadContactChanges { .. } => "read",
                    RelayPeerRequest::ContactsChanged { .. } => "changed",
                    RelayPeerRequest::ReadContactPhoto { .. } => "photo",
                    _ => "other",
                });
                Box::pin(async move {
                    if !answers {
                        return Err(failed("the connection broke"));
                    }
                    // As the relay carries it.
                    let answer = state.serve_contacts_peer(&from, request).await?;
                    let text = crate::transport::relay_peer::seal_peer_plaintext(&answer).unwrap();
                    Ok(crate::transport::relay_peer::open_peer_plaintext(&text).unwrap())
                })
            }),
        );
        kernel
    }

    fn state(&self) -> KernelRuntimeState {
        self.router.runtime_state()
    }

    fn create(&self, id: &str, details: Details) {
        self.change(ContactChange::Create {
            id: id.into(),
            details,
        });
    }

    fn change(&self, change: ContactChange) {
        self.state()
            .change_contact_records(|_| Ok(vec![change]))
            .unwrap();
    }

    fn edit(&self, id: &str, change: impl FnOnce(&mut Details)) {
        let was = self.records()[id].details();
        let mut now = was.clone();
        change(&mut now);
        self.change(ContactChange::Write {
            id: id.into(),
            was,
            now,
        });
    }

    fn records(&self) -> std::collections::BTreeMap<String, ContactRecord> {
        self.state().with_contact_records(Clone::clone).unwrap()
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .records()
            .values()
            .filter(|record| !record.is_deleted())
            .map(|record| record.details().name)
            .collect();
        names.sort();
        names
    }

    async fn read(&self, other: &Self) -> Result<u64, DaemonError> {
        self.state().read_contacts_from(&other.id).await
    }

    fn asked(&self) -> Vec<&'static str> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}

impl Drop for Kernel {
    fn drop(&mut self) {
        peer_agent_link_for_tests::unregister(&self.id);
    }
}

fn person(name: &str, number: &str) -> Details {
    Details {
        name: name.into(),
        items: vec![Item::Phone(ContactPhone {
            number: number.into(),
            label: None,
        })],
        ..Details::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_machines_that_were_apart_hold_the_same_afterwards() {
    let (one, other) = (Kernel::new(), Kernel::new());
    one.create("a", person("Person A", "+99 100 20001"));
    one.create("b", person("Person B", "+99 100 20002"));
    one.create("c", person("Person C", "+99 100 20003"));
    assert_eq!(other.read(&one).await.unwrap(), 3);

    // Apart: both change A, one deletes B while the other changes it, one deletes C, and each adds one.
    one.edit("a", |a| a.note = Some("from one".into()));
    other.edit("a", |a| a.organization = Some("from the other".into()));
    one.change(ContactChange::Delete { id: "b".into() });
    other.edit("b", |b| b.note = Some("kept".into()));
    other.change(ContactChange::Delete { id: "c".into() });
    one.create("d", person("Person D", "+99 100 20004"));
    other.create("e", person("Person E", "+99 100 20005"));

    one.read(&other).await.unwrap();
    other.read(&one).await.unwrap();
    assert!(one.records() == other.records());
    assert_eq!(
        one.names(),
        ["Person A", "Person B", "Person D", "Person E"]
    );
    let a = one.records()["a"].details();
    assert!(a.note.is_some() && a.organization.is_some());
    // Nothing is left to read, however often they ask.
    assert_eq!(one.read(&other).await.unwrap(), 0);
    assert_eq!(other.read(&one).await.unwrap(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn five_thousand_contacts_come_over_once_although_the_connection_breaks() {
    let (one, other) = (Kernel::new(), Kernel::new());
    let changes = (0..5000)
        .map(|index| ContactChange::Create {
            id: format!("id-{index:04}"),
            details: Details {
                // A few pages of them.
                note: Some("a long note ".repeat(60)),
                ..person(
                    &format!("Person {index:04}"),
                    &format!("+99 100 {index:05}"),
                )
            },
        })
        .collect();
    one.state().change_contact_records(|_| Ok(changes)).unwrap();
    let mut broke = 0;
    loop {
        one.answers.store(1, Ordering::SeqCst);
        match other.read(&one).await {
            Ok(_) => break,
            Err(_) => broke += 1,
        }
        assert!(broke < 20, "it does not go on where it was");
    }
    assert!(broke >= 2, "{broke}");
    assert!(one.records() == other.records());
    assert_eq!(other.names().len(), 5000);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_photo_comes_after_its_contact_and_only_one_a_contact_names_is_given() {
    let (one, other) = (Kernel::new(), Kernel::new());
    let sha256 = sha256_of(PHOTO);
    let photo = [(sha256.clone(), PHOTO.to_vec())];
    one.state()
        .person_assets()
        .store_validated_batch(&photo)
        .unwrap();
    let ask = || async {
        let request = RelayPeerRequest::ReadContactPhoto {
            sha256: sha256.clone(),
        };
        let answer = one.state().serve_contacts_peer(&other.id, request).await;
        let Ok(RelayPeerResponse::ContactPhoto { photo }) = answer else {
            panic!("a photo's answer")
        };
        photo.is_some()
    };
    assert!(!ask().await, "no contact names it");
    one.create(
        "a",
        Details {
            photo: Some(sha256.clone()),
            ..person("Person A", "+99 100 20001")
        },
    );
    assert!(ask().await);
    // The contact is there although the photo did not come; the next time it does.
    one.answers.store(1, Ordering::SeqCst);
    assert!(other.read(&one).await.is_err());
    assert_eq!(other.names(), ["Person A"]);
    assert!(other.state().contact_photo(&sha256).is_none());
    let told = other.state().person_contacts_resource().unwrap();
    one.answers.store(usize::MAX, Ordering::SeqCst);
    assert_eq!(other.read(&one).await.unwrap(), 0);
    assert_eq!(other.state().contact_photo(&sha256).unwrap(), PHOTO);
    let now = other.state().person_contacts_resource().unwrap();
    assert_ne!(
        now, told,
        "a window that shows the initials hears of the photo"
    );
    assert_eq!(other.read(&one).await.unwrap(), 0);
    let again = other.state().person_contacts_resource().unwrap();
    assert_eq!(again, now, "nothing came, so nothing is told");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_photo_that_came_is_told_although_the_link_broke_at_the_next_one() {
    let (one, other) = (Kernel::new(), Kernel::new());
    // The same picture with one byte behind it is another photo.
    let photos = [PHOTO.to_vec(), [PHOTO, b"2"].concat()].map(|photo| (sha256_of(&photo), photo));
    one.state()
        .person_assets()
        .store_validated_batch(&photos)
        .unwrap();
    for (index, (sha256, _)) in photos.iter().enumerate() {
        one.create(
            &format!("id-{index}"),
            Details {
                photo: Some(sha256.clone()),
                ..person(&format!("Person {index}"), &format!("+99 100 2000{index}"))
            },
        );
    }
    // The contacts come, and no photo.
    one.answers.store(1, Ordering::SeqCst);
    assert!(other.read(&one).await.is_err());
    let here = || {
        let state = other.state();
        photos
            .iter()
            .filter(|(sha256, _)| state.contact_photo(sha256).is_some())
            .count()
    };
    assert_eq!((other.names().len(), here()), (2, 0));
    let told = other.state().person_contacts_resource().unwrap();
    // Now the changes and one photo, then the link breaks again.
    one.answers.store(2, Ordering::SeqCst);
    assert!(other.read(&one).await.is_err());
    assert_eq!(here(), 1);
    assert_ne!(
        other.state().person_contacts_resource().unwrap(),
        told,
        "a window hears of the photo that came"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_photo_that_came_does_not_put_off_the_retry_for_the_others() {
    let (one, other) = (Kernel::new(), Kernel::new());
    let photos = [b"1", b"2", b"3"].map(|more| {
        let photo = [PHOTO, more.as_slice()].concat();
        (sha256_of(&photo), photo)
    });
    one.state()
        .person_assets()
        .store_validated_batch(&photos)
        .unwrap();
    for (index, (sha256, _)) in photos.iter().enumerate() {
        one.create(
            &format!("id-{index}"),
            Details {
                photo: Some(sha256.clone()),
                ..person(&format!("Person {index}"), &format!("+99 100 2000{index}"))
            },
        );
    }
    let state = other.state();
    let here = || {
        photos
            .iter()
            .filter(|(sha256, _)| state.contact_photo(sha256).is_some())
            .count()
    };
    let until = |wanted: usize| async move {
        tokio::time::timeout(Duration::from_secs(10), async {
            while here() < wanted {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .is_ok()
    };
    state.set_test_contact_peers(vec![one.id.clone()]);
    state.set_test_contact_retry(Duration::from_secs(1));
    // The contacts and one photo come, then the link breaks. That photo wakes the loop at once.
    one.answers.store(2, Ordering::SeqCst);
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let running = tokio::spawn(other.state().run_contact_sync(stopped));
    assert!(until(1).await, "the first photo comes");
    // The round is over once it tried to tell the other machine.
    tokio::time::timeout(Duration::from_secs(10), async {
        while !one.asked.lock().unwrap().contains(&"changed") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the broken round ends");
    assert_eq!(here(), 1, "the link broke at the second photo");
    one.answers.store(usize::MAX, Ordering::SeqCst);
    let all = until(photos.len()).await;
    stop.send(true).unwrap();
    running.await.unwrap();
    assert!(
        all,
        "the other machine is asked again soon: {} here",
        here()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_reaches_every_machine_and_then_nobody_asks_any_more() {
    let kernels = [Kernel::new(), Kernel::new(), Kernel::new()];
    // Made before the machines knew each other.
    for (index, kernel) in kernels.iter().enumerate() {
        let name = format!("Person {index}");
        kernel.create(&format!("id-{index}"), person(&name, "+99 100 20001"));
        let others = kernels.iter().filter(|other| other.id != kernel.id);
        kernel
            .state()
            .set_test_contact_peers(others.map(|other| other.id.clone()).collect());
    }
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let running: Vec<_> = kernels
        .iter()
        .map(|kernel| tokio::spawn(kernel.state().run_contact_sync(stopped.clone())))
        .collect();
    let until = |wanted: &'static [&'static str]| {
        let kernels = &kernels;
        async move {
            tokio::time::timeout(Duration::from_secs(20), async {
                while !kernels.iter().all(|kernel| kernel.names() == wanted) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("every machine has every contact")
        }
    };
    until(&["Person 0", "Person 1", "Person 2"]).await;
    let quiet = || async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        kernels.iter().map(Kernel::asked).collect::<Vec<_>>()
    };
    quiet().await;
    assert!(quiet().await.iter().all(Vec::is_empty), "they keep asking");

    kernels[0].edit("id-1", |person| person.name = "Changed".into());
    until(&["Changed", "Person 0", "Person 2"]).await;
    // One message to each and one question back; what was only read is not told on.
    assert_eq!(
        quiet().await,
        [vec!["read", "read"], vec!["changed"], vec!["changed"]]
    );
    stop.send_replace(true);
    for task in running {
        task.await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_store_that_began_anew_is_read_from_its_beginning() {
    let (one, other, anew) = (Kernel::new(), Kernel::new(), Kernel::new());
    for index in 0..5 {
        one.create(&format!("old-{index}"), person("Person A", "+99 100 20001"));
    }
    other.read(&one).await.unwrap();
    anew.create("new", person("Person N", "+99 100 20009"));
    // The same machine answers from a new store, whose count is lower.
    let read = one
        .state()
        .durable_state_store()
        .person_contacts_here()
        .unwrap();
    other.change(ContactChange::ReadFrom {
        kernel: anew.id.clone(),
        read,
    });
    assert_eq!(other.read(&anew).await.unwrap(), 1);
    assert!(other.names().contains(&"Person N".to_owned()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_while_peer_list_was_empty_still_reaches_a_returning_machine_immediately() {
    let (one, other) = (Kernel::new(), Kernel::new());
    one.state().set_test_contact_peers(vec![other.id.clone()]);
    other.state().set_test_contact_peers(vec![one.id.clone()]);
    one.create("katri", person("Katri Nieminen", "+99 100 20011"));

    let (stop_one, stopped_one) = tokio::sync::watch::channel(false);
    let run_one = tokio::spawn(one.state().run_contact_sync(stopped_one));
    let (stop_other, stopped_other) = tokio::sync::watch::channel(false);
    let run_other = tokio::spawn(other.state().run_contact_sync(stopped_other));

    tokio::time::timeout(Duration::from_secs(10), async {
        while other.names() != ["Katri Nieminen"] {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("initial contact syncs to other");

    // Simulate `other` going offline and `one` caching an empty peer list.
    stop_other.send_replace(true);
    run_other.await.unwrap();
    one.state().set_test_contact_peers(Vec::new());
    one.create("olli", person("Olli Makinen", "+99 100 20022"));
    // Let `one` run a round with an empty peer list.
    tokio::time::sleep(Duration::from_millis(700)).await;

    // `other` restarts and syncs while `one`'s peer list is still stale-empty;
    // `one` deletes both contacts right as `other` comes back.
    let (stop_other2, stopped_other2) = tokio::sync::watch::channel(false);
    let run_other2 = tokio::spawn(other.state().run_contact_sync(stopped_other2));
    tokio::time::timeout(Duration::from_secs(10), async {
        while other.names() != ["Katri Nieminen", "Olli Makinen"] {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("other catches up on restart");

    one.change(ContactChange::Delete { id: "katri".into() });
    one.change(ContactChange::Delete { id: "olli".into() });

    let converged = tokio::time::timeout(Duration::from_secs(5), async {
        while !other.names().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .is_ok();

    stop_one.send_replace(true);
    stop_other2.send_replace(true);
    run_one.await.unwrap();
    run_other2.await.unwrap();
    assert!(
        converged,
        "deletes made right after restart must reach returning peer immediately, not wait 30 min (other still has {:?})",
        other.names()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_notification_is_not_counted_as_told_and_reaches_the_peer_when_it_answers() {
    let (one, other) = (Kernel::new(), Kernel::new());
    one.state().set_test_contact_peers(vec![other.id.clone()]);
    other.state().set_test_contact_peers(vec![one.id.clone()]);
    one.create("katri", person("Katri Nieminen", "+99 100 20011"));

    let (stop, stopped) = tokio::sync::watch::channel(false);
    let run_one = tokio::spawn(one.state().run_contact_sync(stopped.clone()));
    let run_other = tokio::spawn(other.state().run_contact_sync(stopped));

    tokio::time::timeout(Duration::from_secs(10), async {
        while other.names() != ["Katri Nieminen"] {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("initial contact syncs to other");

    // Break `other` so `one`'s ContactsChanged fails, then restore `other` and have it announce itself.
    let _ = other.asked();
    other.answers.store(0, Ordering::SeqCst);
    one.change(ContactChange::Delete { id: "katri".into() });
    tokio::time::timeout(Duration::from_secs(10), async {
        while !other.asked.lock().unwrap().contains(&"changed") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("one attempted to tell other while broken");

    other.answers.store(usize::MAX, Ordering::SeqCst);
    // `other` is reachable again and sends a ContactsChanged notice with its already-known state
    // (no new local changes on `other`, no ReadContactChanges poll): `one` must still know it never
    // successfully told `other` about the delete and push it now instead of waiting for RETRY/ASK_AGAIN.
    let other_now = other
        .state()
        .durable_state_store()
        .person_contacts_here()
        .unwrap();
    one.state()
        .serve_contacts_peer(
            &other.id,
            RelayPeerRequest::ContactsChanged { now: other_now },
        )
        .await
        .unwrap();

    let converged = tokio::time::timeout(Duration::from_secs(5), async {
        while !other.names().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .is_ok();

    stop.send_replace(true);
    run_one.await.unwrap();
    run_other.await.unwrap();
    assert!(
        converged,
        "a change whose ContactsChanged failed must not be marked told; other still has {:?}",
        other.names()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn confirming_a_higher_sequence_after_peer_merge_does_not_ping_pong() {
    let (one, other) = (Kernel::new(), Kernel::new());
    one.state().set_test_contact_peers(vec![other.id.clone()]);
    other.state().set_test_contact_peers(vec![one.id.clone()]);
    one.create("a", person("Person A", "+99 100 20031"));
    other.create("b", person("Person B", "+99 100 20032"));

    let (stop, stopped) = tokio::sync::watch::channel(false);
    let run_one = tokio::spawn(one.state().run_contact_sync(stopped.clone()));
    let run_other = tokio::spawn(other.state().run_contact_sync(stopped));

    tokio::time::timeout(Duration::from_secs(10), async {
        while one.names() != ["Person A", "Person B"] || other.names() != ["Person A", "Person B"] {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("initial sync converges");

    // Both edit while unable to reach each other so each has an unconfirmed `to_tell`.
    one.answers.store(0, Ordering::SeqCst);
    other.answers.store(0, Ordering::SeqCst);
    one.create("c", person("Person C", "+99 100 20033"));
    other.create("d", person("Person D", "+99 100 20034"));
    tokio::time::sleep(Duration::from_millis(700)).await;

    // Restore both links and exchange notices: each merges the other's record (raising `now.sequence`
    // above its own `to_tell`), confirms `ContactsChanged` with the higher sequence, and then both
    // must go completely quiet with zero ping-pong traffic.
    one.answers.store(usize::MAX, Ordering::SeqCst);
    other.answers.store(usize::MAX, Ordering::SeqCst);
    let one_now = one
        .state()
        .durable_state_store()
        .person_contacts_here()
        .unwrap();
    let other_now = other
        .state()
        .durable_state_store()
        .person_contacts_here()
        .unwrap();
    one.state()
        .serve_contacts_peer(
            &other.id,
            RelayPeerRequest::ContactsChanged { now: other_now },
        )
        .await
        .unwrap();
    other
        .state()
        .serve_contacts_peer(&one.id, RelayPeerRequest::ContactsChanged { now: one_now })
        .await
        .unwrap();

    let wanted = ["Person A", "Person B", "Person C", "Person D"];
    tokio::time::timeout(Duration::from_secs(10), async {
        while one.names() != wanted || other.names() != wanted {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("both machines converge after offline edits");

    tokio::time::sleep(Duration::from_secs(1)).await;
    let _ = one.asked();
    let _ = other.asked();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(one.asked(), Vec::<&str>::new(), "one kept pinging other");
    assert_eq!(other.asked(), Vec::<&str>::new(), "other kept pinging one");

    stop.send_replace(true);
    run_one.await.unwrap();
    run_other.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_edit_during_peer_read_still_fetches_contact_peers_and_notifies_non_recent_peer() {
    let (a, b, c) = (Kernel::new(), Kernel::new(), Kernel::new());
    a.state()
        .set_test_contact_peers(vec![b.id.clone(), c.id.clone()]);
    b.state().set_test_contact_peers(vec![a.id.clone()]);
    c.state().set_test_contact_peers(vec![a.id.clone()]);

    // Complete an initial quiet round on `a` so `a` has `seen_sequence = Some(0)` and `c` is NOT in `recent_peers`.
    assert!(a.state().sync_contacts().await.answered);
    let _ = b.asked();
    let _ = c.asked();

    // `b` creates a contact and notifies `a` (`changed_here == false`, `has_untold_recent == false` on `a`).
    b.create("from-b", person("From B", "+99 100 20041"));
    let b_now = b
        .state()
        .durable_state_store()
        .person_contacts_here()
        .unwrap();
    a.state()
        .serve_contacts_peer(&b.id, RelayPeerRequest::ContactsChanged { now: b_now })
        .await
        .unwrap();

    // Make a local edit on `a` concurrently while `a` is reading from `b`
    // by overriding `b`'s ReadContactChanges response to perform one local edit on `a` mid-round.
    let a_state = a.state();
    let b_state = b.state();
    let edited = Arc::new(std::sync::atomic::AtomicBool::new(false));
    peer_agent_link_for_tests::register(
        &b.id,
        &b.id,
        Arc::new(move |from: String, _owner: String, request| {
            let a_state = a_state.clone();
            let b_state = b_state.clone();
            let edited = Arc::clone(&edited);
            Box::pin(async move {
                if matches!(request, RelayPeerRequest::ReadContactChanges { .. })
                    && !edited.swap(true, Ordering::SeqCst)
                {
                    a_state
                        .change_contact_records(|_| {
                            Ok(vec![ContactChange::Create {
                                id: "mid-round".into(),
                                details: person("Mid Round", "+99 100 20042"),
                            }])
                        })
                        .unwrap();
                }
                b_state.serve_contacts_peer(&from, request).await
            })
        }),
    );

    // Run one round on `a`: `local_moved` becomes true mid-round while `fetched_peers` was false.
    // `a` must fetch `contact_peers()` and notify `c` (not in `recent_peers`).
    let round = a.state().sync_contacts().await;
    assert!(round.answered);
    assert!(
        c.asked().contains(&"changed"),
        "non-recent peer C was not notified of local edit made during read_contacts_from"
    );
}

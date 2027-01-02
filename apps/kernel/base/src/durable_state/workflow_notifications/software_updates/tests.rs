// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::session::RuntimeProjectKind;
use serde_json::json;
use std::fs::write;

fn release(name: &str, version: &str) -> Value {
    json!({"kind":"release","package":name,"ecosystem":"npm","versions":[version],
        "occurrence_id":format!("npm:{name}@{version}"),"revision":version})
}

fn advisory(name: &str, ecosystem: &str) -> Value {
    json!({"kind":"advisory","id":"DEMO-1","aliases":["DEMO-2"],
        "occurrence_id":"DEMO-1:abc","revision":"r1","modified":"2027-01-01T10:00:00Z",
        "affected":[{"package":{"ecosystem":ecosystem,"name":name},
            "range":">= 2.0.0, < 2.4.1", "fixed":"2.4.1"}]})
}

#[test]
fn indirect_dependencies_follow_replacements_and_do_not_mix_registries() {
    let dir = crate::test_support::TestTempDir::new("feed");
    let path = dir.join("package-lock.json");
    write(&path, r#"{"packages":{"":{"name":"garden"},"node_modules/outer/node_modules/pine-kit":{"version":"2.4.0"}}}"#).unwrap();
    let scan = || Inventory::read(&dir).unwrap();
    let libraries = scan();
    let warning = advisory("pine-kit", "npm");
    assert!(libraries.matches(&warning).is_some());
    assert!(libraries
        .matches(&advisory("pine-kit", "crates.io"))
        .is_none());
    assert!(libraries.matches(&release("pine-kit", "2.4.0")).is_none());
    assert!(libraries.matches(&release("pine-kit", "2.4.1")).is_some());
    write(
        &path,
        r#"{"packages":{"node_modules/pine-kit":{"version":"2.4.1"}}}"#,
    )
    .unwrap();
    assert!(scan().matches(&warning).is_none());
    write(&path, "broken").unwrap();
    assert!(Inventory::read(&dir).is_err());
    std::fs::remove_file(&path).unwrap();
    assert!(scan().matches(&warning).is_none());
}

#[test]
fn rust_ranges_respect_fixed_versions_and_lockfile_aliases() {
    let dir = crate::test_support::TestTempDir::new("feed");
    write(
        dir.join("Cargo.toml"),
        "[dependencies]\nalias = { package='pine-kit', version='2' }",
    )
    .unwrap();
    write(dir.join("Cargo.lock"), "[[package]]\nname='pine-kit'\nversion='2.4.0'\nsource='registry+https://github.com/rust-lang/crates.io-index'").unwrap();
    let libraries = Inventory::read(&dir).unwrap();
    let mut warning = advisory("pine-kit", "crates.io");
    let affected = &mut warning["affected"][0];
    affected["range"] = Value::Null;
    affected["ranges"] = json!([{"type":"SEMVER","events":[{"introduced":"0"},{"fixed":"2.4.0"}]}]);
    assert!(libraries.matches(&warning).is_none());
    warning["affected"][0]["ranges"][0]["events"][1] = json!({"last_affected":"2.4.0"});
    assert!(libraries.matches(&warning).is_some());
    assert!(libraries.matches(&advisory("alias", "crates.io")).is_none());
}

#[test]
fn project_match_is_the_only_way_into_the_notification_queue() {
    let mut f = super::super::tests::Fixture::new();
    let project = RuntimeProject::new(
        "garden",
        "local",
        f.root.to_str().unwrap(),
        "Garden",
        RuntimeProjectKind::Named,
    );
    let source = register(&f.store, "daemon-test", &project).unwrap();
    let (workflow, _, endpoint) = f.workflow("notify");
    f.attach(&source, &workflow, &endpoint);
    write(
        f.root.join("package.json"),
        r#"{"dependencies":{"pine-kit":"2.4.0"}}"#,
    )
    .unwrap();
    let send = |f: &super::super::tests::Fixture, fact: &Value| {
        let start = std::time::Instant::now();
        apply_batch(
            &f.store,
            "daemon-test",
            &project,
            std::slice::from_ref(fact),
        )
        .unwrap();
        eprintln!("local scan and dispatch {:?}", start.elapsed());
    };
    send(&f, &release("other", "2.4.1"));
    assert!(f.candidates(false).is_empty());
    let warning = advisory("pine-kit", "npm");
    send(&f, &warning);
    drop(f.store);
    f.store = DurableKernelStateStore::open_owned(f.root.join("kernel.sqlite")).unwrap();
    send(&f, &warning);
    let mut queued = f.candidates(false);
    assert_eq!(queued.len(), 1);
    let (sub, env) = queued.remove(0);
    assert!(env.output.message().contains("pine-kit"));
    assert!(env.output.message().contains("Garden"));
    assert_eq!(env.output.data()["security"], true);
    f.store
        .notify(NotificationOperation::Accept {
            subscription: sub.clone(),
            envelope: env.clone(),
        })
        .unwrap();
    assert_eq!(f.candidates(true).len(), 1);
    f.queue(sub, env);
    super::super::tests::cleanup(f);
}

#[test]
fn security_only_skips_releases_and_collapses_warning_chunks() {
    let mut f = super::super::tests::Fixture::new();
    let project = RuntimeProject::new(
        "garden",
        "local",
        f.root.to_str().unwrap(),
        "Garden",
        RuntimeProjectKind::Named,
    );
    let source = register(&f.store, "daemon-test", &project).unwrap();
    let (workflow, _, endpoint) = f.workflow("security");
    let sub = f.attach(&source, &workflow, &endpoint);
    f.store
        .notify(NotificationOperation::Configure {
            subscription_id: sub.subscription_id,
            options: [("security".into(), Value::Bool(true))]
                .into_iter()
                .collect(),
            once: false,
        })
        .unwrap();
    write(
        f.root.join("package.json"),
        r#"{"dependencies":{"pine-kit":"2.4.0"}}"#,
    )
    .unwrap();
    let first = advisory("pine-kit", "npm");
    let mut chunk = first.clone();
    chunk["occurrence_id"] = json!("DEMO-1:other");
    chunk["revision"] = json!("r2");
    apply_batch(
        &f.store,
        "daemon-test",
        &project,
        &[release("pine-kit", "2.4.1"), first, chunk],
    )
    .unwrap();
    let pending = f.candidates(false);
    assert_eq!(pending.len(), 2);
    for (subscription, envelope) in pending {
        f.store
            .notify(NotificationOperation::Accept {
                subscription,
                envelope,
            })
            .unwrap();
    }
    let accepted = f.candidates(true);
    assert_eq!(accepted.len(), 1);
    assert_eq!(accepted[0].1.output.data()["security"], true);
    super::super::tests::cleanup(f);
}

#[test]
fn three_days_offline_do_not_repeat_an_earlier_delivery_and_failed_attempts_retry() {
    let fixture = super::super::tests::Fixture::new();
    {
        let path = fixture.root.join("kernel.sqlite");
        let mut db = rusqlite::Connection::open(&path).unwrap();
        let start = crate::session::unix_epoch_ms();
        let tx = db.transaction().unwrap();
        assert!(remember(&tx, "garden", "warning", start).unwrap());
        tx.rollback().unwrap();
        let tx = db.transaction().unwrap();
        assert!(remember(&tx, "garden", "warning", start).unwrap());
        tx.commit().unwrap();
        drop(db);
        let mut db = rusqlite::Connection::open(path).unwrap();
        let tx = db.transaction().unwrap();
        let later = start + 3 * 24 * 60 * 60 * 1000;
        assert!(!remember(&tx, "garden", "warning", later).unwrap());
        assert!(remember(&tx, "pond", "warning", later).unwrap());
        assert!(remember(&tx, "garden", "changed-warning", later).unwrap());
        tx.commit().unwrap();
    }
    super::super::tests::cleanup(fixture);
}

#[test]
fn one_warning_with_two_aliases_is_one_update_until_a_revision_or_withdrawal() {
    let dir = crate::test_support::TestTempDir::new("feed");
    write(
        dir.join("package.json"),
        r#"{"dependencies":{"pine-kit":"2.4.0"}}"#,
    )
    .unwrap();
    let inventory = Inventory::read(&dir).unwrap();
    let mut fact = advisory("pine-kit", "npm");
    let key = |fact: &Value| inventory.matches(fact).unwrap().key;
    let original = key(&fact);
    fact["id"] = json!("DEMO-2");
    fact["aliases"] = json!(["DEMO-1"]);
    assert_eq!(original, key(&fact));
    fact["modified"] = json!("2027-01-02T00:00:00Z");
    let revision = key(&fact);
    assert_ne!(original, revision);
    fact["withdrawn"] = fact["modified"].clone();
    assert_ne!(revision, key(&fact));
}

#[test]
fn npm_tree_lock_includes_nested_installed_versions() {
    let dir = crate::test_support::TestTempDir::new("feed");
    write(
        dir.join("package-lock.json"),
        r#"{"lockfileVersion":1,"dependencies":{"outer":{"version":"1.0.0","dependencies":{"pine-kit":{"version":"2.4.0"}}}}}"#,
    )
    .unwrap();
    let inventory = Inventory::read(&dir).unwrap();
    assert!(inventory.matches(&advisory("pine-kit", "npm")).is_some());
    assert!(inventory.matches(&release("pine-kit", "2.4.0")).is_none());
}

#[test]
fn overlapping_introductions_keep_the_earlier_affected_version() {
    let entry = json!({"ranges":[{"type":"SEMVER","events":[
        {"introduced":"0"},{"introduced":"1.5.0"},{"fixed":"1.6.0"}
    ]}]});
    assert_eq!(ranges::affected(&entry, &Version::new(1, 1, 0)), Some(true));
    assert_eq!(
        ranges::affected(&entry, &Version::new(1, 6, 0)),
        Some(false)
    );
}

#[test]
fn build_metadata_does_not_change_advisory_boundaries() {
    let entry = json!({"ranges":[{"type":"SEMVER","events":[
        {"introduced":"1.0.0+build"},{"fixed":"1.1.0+build"}
    ]}]});
    assert_eq!(ranges::affected(&entry, &Version::new(1, 0, 0)), Some(true));
    assert_eq!(
        ranges::affected(&entry, &Version::new(1, 1, 0)),
        Some(false)
    );
}

#[test]
fn withdrawal_skips_an_unaffected_project() {
    let dir = crate::test_support::TestTempDir::new("feed");
    write(
        dir.join("package.json"),
        r#"{"dependencies":{"pine-kit":"2.4.1"}}"#,
    )
    .unwrap();
    let inventory = Inventory::read(&dir).unwrap();
    let mut fact = advisory("pine-kit", "npm");
    assert!(inventory.matches(&fact).is_none());
    fact["withdrawn"] = fact["modified"].clone();
    assert!(inventory.matches(&fact).is_none());
}

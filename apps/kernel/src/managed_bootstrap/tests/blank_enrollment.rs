// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! An agent's sandbox covers the path of the enrollment file. After the file was used and removed,
//! that leaves an empty, read-only one there, and the next start of the machine finds it (row 3249).

use super::*;

fn with_home(label: &str, check: impl FnOnce(&Fixture, &FakeCloud)) {
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new(label);
    let previous_home = std::env::var_os("CHARIOX_HOME");
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);
    let cloud = FakeCloud::new(fixture.exchange_response());
    check(&fixture, &cloud);
    restore_env("CHARIOX_HOME", previous_home);
}

fn exchange(fixture: &Fixture, cloud: &FakeCloud) -> super::super::PendingConfirmation {
    prepare_managed_kernel(&fixture.config, cloud, fixture.now)
        .expect("a new machine signs up")
        .confirmation
        .expect("the sign-up waits for its confirmation")
}

fn sign_up(fixture: &Fixture, cloud: &FakeCloud) {
    exchange(fixture, cloud)
        .confirm(&fixture.config, cloud, fixture.now)
        .expect("Cloud confirms the sign-up");
    assert!(!fixture.config.envelope_path.exists());
}

fn leave(fixture: &Fixture, contents: &[u8], mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let path = &fixture.config.envelope_path;
    let _ = fs::remove_file(path);
    fs::write(path, contents).expect("leave a file at the enrollment path");
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("set its mode");
}

fn exchanges(cloud: &FakeCloud) -> usize {
    cloud.exchange_calls.lock().expect("exchange calls").len()
}

fn refusal(fixture: &Fixture, cloud: &FakeCloud) -> String {
    match prepare_managed_kernel(&fixture.config, cloud, fixture.now) {
        Ok(_) => panic!("the start should be refused"),
        Err(error) => error.to_string(),
    }
}

#[test]
fn a_signed_up_machine_starts_with_the_empty_file_an_agent_left() {
    crate::test_support::isolated_env_test!();
    with_home("blank-signed-up", |fixture, cloud| {
        sign_up(fixture, cloud);
        for mode in [0o444, 0o600] {
            leave(fixture, b"", mode);
            for _ in 0..2 {
                let prepared = prepare_managed_kernel(&fixture.config, cloud, fixture.now)
                    .expect("a signed-up machine starts again");
                assert!(prepared.confirmation.is_none());
            }
        }
        assert_eq!(exchanges(cloud), 1, "it never signs up a second time");
    });
}

#[test]
fn a_new_machine_with_an_empty_file_is_refused_with_one_sentence() {
    crate::test_support::isolated_env_test!();
    with_home("blank-new", |fixture, cloud| {
        leave(fixture, b"", 0o444);
        let refusal = refusal(fixture, cloud);
        assert!(
            refusal.contains("this machine is not signed up"),
            "{refusal}"
        );
        assert_eq!(exchanges(cloud), 0);
        assert!(!fixture.config.receipt_path.exists());
    });
}

#[test]
fn an_unfinished_sign_up_with_an_empty_file_is_refused() {
    crate::test_support::isolated_env_test!();
    with_home("blank-unfinished", |fixture, cloud| {
        exchange(fixture, cloud);
        leave(fixture, b"", 0o444);
        let refusal = refusal(fixture, cloud);
        assert!(
            refusal.contains("this machine is not signed up"),
            "{refusal}"
        );
        assert_eq!(exchanges(cloud), 1);
    });
}

/// Takes away the parts of the sign-up named here; the confirmed receipt always stays.
fn lose(fixture: &Fixture, parts: &[&str]) {
    for part in parts {
        fs::remove_dir_all(fixture.config.chariox_home.join(part)).expect("lose this part");
    }
}

#[test]
fn a_confirmed_receipt_without_this_machines_own_sign_up_does_not_count() {
    crate::test_support::isolated_env_test!();
    for lost in [&["kernels"][..], &["daemon"], &["kernels", "daemon"]] {
        with_home("blank-foreign", |fixture, cloud| {
            sign_up(fixture, cloud);
            leave(fixture, b"", 0o444);
            lose(fixture, lost);
            let refusal = refusal(fixture, cloud);
            assert!(
                refusal.contains("this machine is not signed up"),
                "{lost:?}: {refusal}"
            );
            for part in lost {
                assert!(
                    !fixture.config.chariox_home.join(part).exists(),
                    "a refused start must not make a new {part}"
                );
            }
            assert_eq!(exchanges(cloud), 1);
        });
    }
}

/// Exchanges the keys of the identity on disk for a private key that does not fit the public one.
fn damage_identity(fixture: &Fixture) -> Vec<u8> {
    let path = fixture.config.chariox_home.join("kernels/registry.json");
    let mut registry: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).expect("read the registry")).unwrap();
    for record in registry["kernels"].as_object_mut().unwrap().values_mut() {
        record["relay_private_key"] = "damaged".into();
    }
    let damaged = serde_json::to_vec(&registry).unwrap();
    fs::write(&path, &damaged).expect("write the damaged registry");
    damaged
}

#[test]
fn a_damaged_identity_does_not_count_and_is_left_as_it_is() {
    crate::test_support::isolated_env_test!();
    with_home("blank-damaged-identity", |fixture, cloud| {
        sign_up(fixture, cloud);
        leave(fixture, b"", 0o444);
        let damaged = damage_identity(fixture);
        let refusal = refusal(fixture, cloud);
        assert!(
            refusal.contains("this machine is not signed up"),
            "{refusal}"
        );
        let registry = fixture.config.chariox_home.join("kernels/registry.json");
        assert_eq!(fs::read(registry).unwrap(), damaged);
    });
}

#[test]
fn a_damaged_receipt_does_not_count_and_is_named() {
    crate::test_support::isolated_env_test!();
    with_home("blank-damaged-receipt", |fixture, cloud| {
        sign_up(fixture, cloud);
        leave(fixture, b"", 0o444);
        fs::write(&fixture.config.receipt_path, b"{").expect("damage the receipt");
        let refusal = refusal(fixture, cloud);
        assert!(
            refusal.contains("this machine is not signed up")
                && refusal.contains("managed bootstrap receipt is invalid"),
            "{refusal}"
        );
        assert_eq!(fs::read(&fixture.config.receipt_path).unwrap(), b"{");
    });
}

#[test]
fn a_file_with_wrong_content_is_refused_on_a_new_and_on_a_signed_up_machine() {
    crate::test_support::isolated_env_test!();
    let damaged: [&[u8]; 5] = [b" ", b"\n", b"\0", b"{", b"{\"schemaVersion\":1}"];
    for signed_up in [false, true] {
        with_home("blank-damaged", |fixture, cloud| {
            if signed_up {
                sign_up(fixture, cloud);
            }
            for contents in damaged {
                leave(fixture, contents, 0o444);
                let refusal = refusal(fixture, cloud);
                assert!(
                    refusal.contains("managed bootstrap envelope is invalid"),
                    "{contents:?}: {refusal}"
                );
            }
            assert_eq!(exchanges(cloud), usize::from(signed_up));
        });
    }
}

fn says_it_once_and_waits(fixture: &Fixture, enrollment: &[u8]) {
    leave(fixture, b"", 0o600);
    let config = fixture.config.clone();
    let (said, sayings) = std::sync::mpsc::channel();
    let waiting = thread::spawn(move || {
        super::super::wait_for_an_enrollment(&config, Duration::from_millis(5), |refusal| {
            said.send(refusal.to_string()).expect("say it")
        })
    });
    let refusal = sayings
        .recv_timeout(Duration::from_secs(5))
        .expect("it says why nothing starts");
    assert!(
        refusal.contains("this machine is not signed up"),
        "{refusal}"
    );
    thread::sleep(Duration::from_millis(50));
    assert!(!waiting.is_finished(), "it waits");
    leave(fixture, enrollment, 0o600);
    waiting.join().expect("it goes on");
    assert!(sayings.recv().is_err(), "it said it once");
}

#[test]
fn a_new_machine_says_it_once_and_waits_for_an_enrollment() {
    crate::test_support::isolated_env_test!();
    with_home("blank-waits", |fixture, cloud| {
        let enrollment = fs::read(&fixture.config.envelope_path).expect("read the enrollment");
        says_it_once_and_waits(fixture, &enrollment);
        sign_up(fixture, cloud);
    });
}

#[test]
fn a_machine_without_its_own_whole_sign_up_says_it_once_and_waits() {
    crate::test_support::isolated_env_test!();
    let cases: [fn(&Fixture); 3] = [
        |fixture| lose(fixture, &["kernels"]),
        |fixture| {
            damage_identity(fixture);
        },
        |fixture| fs::write(&fixture.config.receipt_path, b"{").unwrap(),
    ];
    for spoil in cases {
        with_home("blank-foreign-waits", |fixture, cloud| {
            let enrollment = fs::read(&fixture.config.envelope_path).expect("read the enrollment");
            sign_up(fixture, cloud);
            spoil(fixture);
            says_it_once_and_waits(fixture, &enrollment);
        });
    }
}

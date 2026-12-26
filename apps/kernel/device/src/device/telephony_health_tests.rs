// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The pack's telephony health file on a real directory: what the watcher reports of it.
use super::*;
use crate::device_interface::{DeviceRegistry, Manifest};
use crate::test_support::TestTempDir;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;

struct Phone {
    temp: TestTempDir,
    reported: mpsc::Receiver<DeviceSignal>,
    watcher: tokio::task::JoinHandle<()>,
}

fn registry(health_file: serde_json::Value) -> DeviceRegistry {
    let manifest = serde_json::json!({
        "pack": "example-phone", "version": "1",
        "services": {"telephony": "builtin:modemmanager"},
        "data": {"telephony": {"health_file": health_file}},
    });
    DeviceRegistry::empty()
        .with_manifest(Manifest::parse(manifest.to_string().as_bytes()).expect("a v1 manifest"))
}

fn health_with_reason(notify: bool, reason: Option<&str>, updated_at: u64) -> String {
    let state = if notify { "failed" } else { "ok" };
    serde_json::json!({
        "version": 1, "state": state, "reason": reason, "notify": notify,
        "restarts_6h": 2, "restarts_24h": 2, "updated_at": updated_at,
    })
    .to_string()
}

fn health(notify: bool, updated_at: u64) -> String {
    health_with_reason(notify, notify.then_some("incoming_calls_lost"), updated_at)
}

/// Replaces `file` the way a pack does: a finished temporary file renamed over it.
fn write(file: &Path, text: &str) {
    let part = file.with_extension("part");
    std::fs::write(&part, text).unwrap();
    std::fs::rename(&part, file).unwrap();
}

impl Phone {
    /// `folder` of the health file is there before the watcher starts, or not.
    fn start(folder_exists: bool) -> Self {
        let temp = TestTempDir::new("telephony-health");
        let file = temp.path().join("run/chariox/modem-health.json");
        if folder_exists {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        }
        let mut environment = DeviceEnvironment::without_buses(temp.path());
        environment.devices = Arc::new(registry(serde_json::json!(file)));
        let (signals, reported) = mpsc::channel(8);
        let services = DeviceServices::new(environment);
        let watcher = tokio::spawn(async move { services.watch_telephony_health(signals).await });
        Self {
            temp,
            reported,
            watcher,
        }
    }

    fn file(&self) -> PathBuf {
        self.temp.path().join("run/chariox/modem-health.json")
    }

    async fn says_condition(&mut self, condition: DeviceCondition, holds: bool) {
        let said = tokio::time::timeout(Duration::from_secs(20), self.reported.recv())
            .await
            .expect("the watcher reports within 20 s");
        assert_eq!(said, Some(DeviceSignal::Condition { condition, holds }));
    }

    async fn says(&mut self, holds: bool) {
        self.says_condition(DeviceCondition::IncomingCallsFailed, holds)
            .await;
    }

    async fn quiet(&mut self) {
        let said = tokio::time::timeout(Duration::from_millis(500), self.reported.recv()).await;
        assert!(said.is_err(), "expected nothing, got {said:?}");
    }
}

impl Drop for Phone {
    fn drop(&mut self) {
        self.watcher.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_recovery_is_said_once_and_its_end_once() {
    let mut phone = Phone::start(true);
    phone.quiet().await;
    write(&phone.file(), &health(false, 1));
    phone.says(false).await;
    phone
        .says_condition(DeviceCondition::ModemServiceFailed, false)
        .await;
    write(&phone.file(), &health(true, 2));
    phone.says(true).await;
    // The pack writes again while it lasts: nothing new for the person.
    write(&phone.file(), &health(true, 3));
    phone.quiet().await;
    write(&phone.file(), &health(false, 4));
    phone.says(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unresponsive_modem_service_reports_its_own_condition_and_clears_on_recovery() {
    let mut phone = Phone::start(true);
    phone.quiet().await;
    write(&phone.file(), &health(false, 1));
    phone.says(false).await;
    phone
        .says_condition(DeviceCondition::ModemServiceFailed, false)
        .await;
    write(
        &phone.file(),
        &health_with_reason(true, Some("modem_unresponsive"), 2),
    );
    phone
        .says_condition(DeviceCondition::ModemServiceFailed, true)
        .await;
    // Repeated writes while unresponsive stay quiet.
    write(
        &phone.file(),
        &health_with_reason(true, Some("modem_unresponsive"), 3),
    );
    phone.quiet().await;
    // Recovery clears ModemServiceFailed without touching IncomingCallsFailed.
    write(&phone.file(), &health(false, 4));
    phone
        .says_condition(DeviceCondition::ModemServiceFailed, false)
        .await;
    phone.quiet().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_made_after_the_kernel_started_is_followed() {
    let mut phone = Phone::start(false);
    phone.quiet().await;
    let file = phone.file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    write(&file, &health(true, 1));
    phone.says(true).await;
    phone
        .says_condition(DeviceCondition::ModemServiceFailed, false)
        .await;
    // Made again, as when the pack's service is installed anew.
    std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    phone.quiet().await;
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    write(&file, &health(false, 2));
    phone.says(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failure_from_before_the_kernel_started_is_said() {
    let temp = TestTempDir::new("telephony-health-start");
    let file = temp.path().join("modem-health.json");
    write(&file, &health(true, 1));
    let mut environment = DeviceEnvironment::without_buses(temp.path());
    environment.devices = Arc::new(registry(serde_json::json!(file)));
    let (signals, reported) = mpsc::channel(8);
    let services = DeviceServices::new(environment);
    let watcher = tokio::spawn(async move { services.watch_telephony_health(signals).await });
    let mut phone = Phone {
        temp,
        reported,
        watcher,
    };
    phone.says(true).await;
    phone
        .says_condition(DeviceCondition::ModemServiceFailed, false)
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_that_says_nothing_usable_changes_nothing() {
    let mut phone = Phone::start(true);
    let file = phone.file();
    write(&file, &health(true, 1));
    phone.says(true).await;
    phone
        .says_condition(DeviceCondition::ModemServiceFailed, false)
        .await;
    write(&file, "{\"version\": 1, \"notify\":");
    write(&file, "{\"version\": 1}");
    write(&file, "{\"version\": 2, \"notify\": false}");
    write(
        &file,
        &format!("{}{}", health(false, 2), " ".repeat(64 * 1024)),
    );
    phone.quiet().await;
    // Neither a link to another file nor its disappearance ends the notice.
    let elsewhere = phone.temp.path().join("elsewhere.json");
    std::fs::write(&elsewhere, health(false, 3)).unwrap();
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
    phone.quiet().await;
    write(&file, &health(false, 4));
    phone.says(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_a_health_file_has_nothing_to_watch() {
    for devices in [
        DeviceRegistry::empty(),
        registry(serde_json::json!("run/modem-health.json")),
        registry(serde_json::json!("/run/../modem-health.json")),
        registry(serde_json::json!(7)),
    ] {
        assert_eq!(devices.telephony_health_file(), None);
        let temp = TestTempDir::new("telephony-health-none");
        let mut environment = DeviceEnvironment::without_buses(temp.path());
        environment.devices = Arc::new(devices);
        let (signals, mut reported) = mpsc::channel(8);
        tokio::time::timeout(
            Duration::from_secs(20),
            DeviceServices::new(environment).watch_telephony_health(signals),
        )
        .await
        .expect("the watch ends at once");
        assert_eq!(reported.recv().await, None);
    }
}

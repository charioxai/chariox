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

fn health_v2(
    state: &str,
    notify: bool,
    lost_times: &[u64],
    recovered_notice: serde_json::Value,
    updated_at: u64,
) -> String {
    let reason = if notify {
        serde_json::json!("incoming_calls_lost")
    } else {
        serde_json::Value::Null
    };
    serde_json::json!({
        "version": 2,
        "state": state,
        "reason": reason,
        "notify": notify,
        "lost_times": lost_times,
        "recovered_notice": recovered_notice,
        "restarts_6h": 1,
        "restarts_24h": 1,
        "updated_at": updated_at,
    })
    .to_string()
}

fn health(notify: bool, updated_at: u64) -> String {
    let state = if notify { "failed" } else { "ok" };
    health_v2(state, notify, &[], serde_json::Value::Null, updated_at)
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

    async fn says(&mut self, holds: bool) {
        let said = tokio::time::timeout(Duration::from_secs(20), self.reported.recv())
            .await
            .expect("the watcher reports within 20 s");
        assert_eq!(
            said,
            Some(DeviceSignal::Condition {
                condition: DeviceCondition::IncomingCallsFailed,
                holds
            })
        );
    }

    async fn says_recovered(&mut self, expected: RecoveredCallLoss) {
        let said = tokio::time::timeout(Duration::from_secs(20), self.reported.recv())
            .await
            .expect("the watcher reports recovered notice within 20 s");
        assert_eq!(said, Some(DeviceSignal::IncomingCallsRecovered(expected)));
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
    write(&phone.file(), &health(true, 2));
    phone.says(true).await;
    // The pack writes again while it lasts: nothing new for the person.
    write(&phone.file(), &health(true, 3));
    phone.quiet().await;
    write(&phone.file(), &health(false, 4));
    phone.says(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_made_after_the_kernel_started_is_followed() {
    let mut phone = Phone::start(false);
    phone.quiet().await;
    let file = phone.file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    write(&file, &health(true, 1));
    phone.says(true).await;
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
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_that_says_nothing_usable_changes_nothing() {
    let mut phone = Phone::start(true);
    let file = phone.file();
    write(&file, &health(true, 1));
    phone.says(true).await;
    write(&file, "{\"version\": 2, \"notify\":");
    write(&file, "{\"version\": 2}");
    // Strict v2 contract: v1 files and v2 files missing lost_times/recovered_notice or invalid state are rejected.
    write(
        &file,
        "{\"version\": 1, \"state\": \"ok\", \"notify\": false}",
    );
    write(
        &file,
        "{\"version\": 2, \"state\": \"ok\", \"notify\": false}",
    );
    write(
        &file,
        "{\"version\": 2, \"state\": \"ok\", \"notify\": false, \"lost_times\": []}",
    );
    write(
        &file,
        "{\"version\": 2, \"state\": \"ok\", \"notify\": false, \"lost_times\": [100], \"recovered_notice\": {\"id\": \"x\", \"count\": 1, \"from_at\": 100, \"until_at\": 120, \"repaired_at\": 110}}",
    );
    write(
        &file,
        "{\"version\": 2, \"state\": \"bogus\", \"notify\": false, \"lost_times\": [], \"recovered_notice\": null}",
    );
    write(
        &file,
        "{\"version\": 2, \"state\": \"suspect\", \"notify\": false, \"lost_times\": [], \"recovered_notice\": null}",
    );
    write(
        &file,
        "{\"version\": 2, \"state\": \"ok\", \"notify\": false, \"lost_times\": [100], \"recovered_notice\": {\"id\": \"x\", \"count\": 0, \"from_at\": 100, \"until_at\": 100, \"repaired_at\": 120}}",
    );
    write(
        &file,
        "{\"version\": 2, \"state\": \"ok\", \"notify\": false, \"lost_times\": [100], \"recovered_notice\": {\"id\": \"x\", \"count\": 2, \"from_at\": 200, \"until_at\": 100, \"repaired_at\": 220}}",
    );
    write(&file, "{\"version\": 3, \"notify\": false}");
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
async fn a_recovered_call_loss_is_reported_once_per_id() {
    let mut phone = Phone::start(true);
    let file = phone.file();
    write(
        &file,
        &health_v2(
            "suspect",
            false,
            &[1_798_165_055],
            serde_json::Value::Null,
            1,
        ),
    );
    phone.says(false).await;
    phone.quiet().await;

    let rec1 = serde_json::json!({
        "id": "boot-1:1798165310:2",
        "count": 2,
        "from_at": 1_798_165_055_u64,
        "until_at": 1_798_165_290_u64,
        "repaired_at": 1_798_165_310_u64,
    });
    write(
        &file,
        &health_v2(
            "ok",
            false,
            &[1_798_165_055, 1_798_165_290],
            rec1.clone(),
            2,
        ),
    );
    phone
        .says_recovered(RecoveredCallLoss {
            id: "boot-1:1798165310:2".into(),
            count: 2,
            from_at: 1_798_165_055,
            until_at: 1_798_165_290,
        })
        .await;
    // Rewriting with the same id emits nothing new.
    write(
        &file,
        &health_v2("ok", false, &[1_798_165_055, 1_798_165_290], rec1, 3),
    );
    phone.quiet().await;

    // A later recovery with a new id emits once more.
    let rec2 = serde_json::json!({
        "id": "boot-1:1798169000:1",
        "count": 1,
        "from_at": 1_798_168_950_u64,
        "until_at": 1_798_168_950_u64,
        "repaired_at": 1_798_169_000_u64,
    });
    write(&file, &health_v2("ok", false, &[1_798_168_950], rec2, 4));
    phone
        .says_recovered(RecoveredCallLoss {
            id: "boot-1:1798169000:1".into(),
            count: 1,
            from_at: 1_798_168_950,
            until_at: 1_798_168_950,
        })
        .await;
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

//! Row 1489: an incoming call rings as fast with fifty ended calls on the modem as with none. ModemManager keeps
//! every ended call object; the kernel reads only the calls it does not already know to have ended.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::local::{CallModemState, CallState};
use crate::test_temp_dir::TestTempDir;

const MMCLI: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
echo "$*" >> log
case "$*" in
  "-J -L") echo '{"modem-list":["/org/freedesktop/ModemManager1/Modem/0"]}' ;;
  "-J -m 0") echo '{"modem":{"dbus-path":"/org/freedesktop/ModemManager1/Modem/0","generic":{"model":"Fake SDM845","state":"registered"},"voice":{}}}' ;;
  *--voice-list-calls*) printf '{"modem.voice.call":[%s]}\n' "$(cat list)" ;;
  *"-o "*)
    id=${*##* }
    if test -f "call$id.json"; then cat "call$id.json"; else
      echo "error: couldn't find call at '/org/freedesktop/ModemManager1/Call/$id': 'not found in any modem'" >&2
      exit 1
    fi ;;
  *) exit 2 ;;
esac
"#;

/// A ModemManager stand-in: `mmcli` answers from files and logs every command it runs.
struct FakeMmcli {
    _dir: TestTempDir,
    root: PathBuf,
}

impl FakeMmcli {
    fn new(name: &str) -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TestTempDir::new(name);
        let root = dir.path().join("mm");
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("mmcli");
        std::fs::write(&script, MMCLI).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(root.join("list"), "").unwrap();
        Self { _dir: dir, root }
    }

    fn backend(&self) -> Arc<MmcliModemBackend> {
        Arc::new(MmcliModemBackend::with_binary(
            self.root.join("mmcli").display().to_string(),
            Duration::from_secs(5),
        ))
    }

    fn set_call(&self, id: u32, state: &str) {
        let json = format!(
            r#"{{"call":{{"dbus-path":"/org/freedesktop/ModemManager1/Call/{id}","properties":{{"number":"+44770090{id:04}","direction":"incoming","state":"{state}","state-reason":"--","audio-port":"--"}}}}}}"#
        );
        std::fs::write(self.root.join(format!("call{id}.json")), json).unwrap();
    }

    fn list(&self, ids: impl IntoIterator<Item = u32>) {
        let listed: Vec<String> = ids
            .into_iter()
            .map(|id| format!("\"/org/freedesktop/ModemManager1/Call/{id}\""))
            .collect();
        std::fs::write(self.root.join("list"), listed.join(",")).unwrap();
    }

    /// The commands run since the last call, oldest first.
    fn take_log(&self) -> Vec<String> {
        let path = self.root.join("log");
        let log = std::fs::read_to_string(&path).unwrap_or_default();
        std::fs::write(&path, "").unwrap();
        log.lines().map(str::to_owned).collect()
    }
}

fn detail_reads(log: &[String]) -> Vec<&str> {
    log.iter()
        .filter_map(|line| line.strip_prefix("-J -m 0 -o "))
        .collect()
}

async fn service(fake: &FakeMmcli, dir: &Path) -> Arc<CallService> {
    let service = CallService::with_parts(
        dir.to_path_buf(),
        fake.backend(),
        Arc::new(LoopbackCallBridge::new()),
    );
    assert!(matches!(
        service.watch_modem().await,
        CallModemState::Watching { .. }
    ));
    service
}

#[tokio::test]
async fn an_incoming_call_rings_after_two_modem_reads_however_many_ended_calls_modem_manager_keeps()
{
    let fake = FakeMmcli::new("calls-row1489-ring");
    for id in 0..50 {
        fake.set_call(id, "terminated");
    }
    fake.list(0..50);
    let home = TestTempDir::new("calls-row1489-ring-home");
    let service = service(&fake, home.path()).await;
    // The kernel's first look at the modem reads each call once.
    assert!(service.reconcile(12 * 60).await.unwrap().is_empty());
    fake.take_log();

    fake.set_call(50, "ringing-in");
    fake.list(0..51);
    let changed = service.reconcile(12 * 60).await.unwrap();
    let log = fake.take_log();
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert_eq!(changed[0].state, CallState::RingingIn);
    assert_eq!(changed[0].number.as_deref(), Some("+447700900050"));
    assert!(
        log.len() <= 2,
        "the ringing call waited on {} modem reads: {log:?}",
        log.len()
    );
    assert_eq!(detail_reads(&log), ["50"]);

    // The next signal (a state change of the ringing call) reads it again, and still no ended call.
    assert!(service.reconcile(12 * 60).await.unwrap().is_empty());
    assert_eq!(detail_reads(&fake.take_log()), ["50"]);
}

#[tokio::test]
async fn a_remembered_ended_call_id_is_read_again_once_modem_manager_may_have_reused_it() {
    let fake = FakeMmcli::new("calls-row1489-reuse");
    fake.set_call(3, "terminated");
    fake.set_call(4, "terminated");
    fake.list([3, 4]);
    let home = TestTempDir::new("calls-row1489-reuse-home");
    let service = service(&fake, home.path()).await;
    assert!(service.reconcile(12 * 60).await.unwrap().is_empty());
    fake.take_log();
    assert!(service.reconcile(12 * 60).await.unwrap().is_empty());
    assert!(detail_reads(&fake.take_log()).is_empty());

    // Call 3 left the list (deleted elsewhere); a new call 3 later rings.
    fake.list([4]);
    assert!(service.reconcile(12 * 60).await.unwrap().is_empty());
    fake.set_call(3, "ringing-in");
    fake.list([3, 4]);
    let changed = service.reconcile(12 * 60).await.unwrap();
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert_eq!(changed[0].state, CallState::RingingIn);
    assert_eq!(detail_reads(&fake.take_log()), ["3"]);

    // ModemManager restarted (the modem is looked up again) and numbers from 0 again: call 4 rings under an id
    // that ended before.
    fake.set_call(4, "ringing-in");
    service.watch_modem().await;
    let changed = service.reconcile(12 * 60).await.unwrap();
    assert!(
        changed
            .iter()
            .any(|call| call.number.as_deref() == Some("+447700900004")
                && call.state == CallState::RingingIn),
        "{changed:?}"
    );
}

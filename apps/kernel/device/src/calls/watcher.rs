// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! ModemManager's signals for the calls service.
//!
//! A `gdbus monitor` child follows ModemManager on the system bus; every call or modem change it reports makes
//! the calls service read ModemManager again (`mmcli`), so a ringing call reaches the kernel as it starts. This base
//! has no D-Bus library; the watcher moves to zbus with the device services (o#2103).

use std::future::Future;
use std::time::Duration;

use tokio::io::AsyncBufReadExt as _;

use crate::runtime::bounded_process::AsyncChildOwner as _;

use super::modem::ModemCallState;

pub const MODEM_MANAGER_BUS_NAME: &str = "org.freedesktop.ModemManager1";
const CALL_PATH_PREFIX: &str = "/org/freedesktop/ModemManager1/Call/";
const STATE_CHANGED_SIGNAL: &str = "org.freedesktop.ModemManager1.Call.StateChanged";
/// A watcher that died waits this long before it starts again.
const RESTART_DELAY: Duration = Duration::from_secs(5);

/// `MMCallStateReason` from ModemManager `ModemManager-enums.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModemCallStateReason {
    Unknown,
    OutgoingStarted,
    IncomingNew,
    Accepted,
    Terminated,
    RefusedOrBusy,
    Error,
    AudioSetupFailed,
    Transferred,
    Deflected,
}

impl ModemCallStateReason {
    pub fn from_mm_uint(code: u32) -> Option<Self> {
        Some(match code {
            0 => Self::Unknown,
            1 => Self::OutgoingStarted,
            2 => Self::IncomingNew,
            3 => Self::Accepted,
            4 => Self::Terminated,
            5 => Self::RefusedOrBusy,
            6 => Self::Error,
            7 => Self::AudioSetupFailed,
            8 => Self::Transferred,
            9 => Self::Deflected,
            _ => return None,
        })
    }

    pub fn from_mmcli_str(raw: &str) -> Option<Self> {
        Some(match raw.trim().to_ascii_lowercase().as_str() {
            "unknown" => Self::Unknown,
            "outgoing-started" => Self::OutgoingStarted,
            "incoming-new" => Self::IncomingNew,
            "accepted" => Self::Accepted,
            "terminated" => Self::Terminated,
            "refused-or-busy" => Self::RefusedOrBusy,
            "error" => Self::Error,
            "audio-setup-failed" => Self::AudioSetupFailed,
            "transferred" => Self::Transferred,
            "deflected" => Self::Deflected,
            _ => return None,
        })
    }

    pub fn as_mmcli_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::OutgoingStarted => "outgoing-started",
            Self::IncomingNew => "incoming-new",
            Self::Accepted => "accepted",
            Self::Terminated => "terminated",
            Self::RefusedOrBusy => "refused-or-busy",
            Self::Error => "error",
            Self::AudioSetupFailed => "audio-setup-failed",
            Self::Transferred => "transferred",
            Self::Deflected => "deflected",
        }
    }
}

/// Parsed `org.freedesktop.ModemManager1.Call.StateChanged (old, new, reason)` signal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModemCallStateChanged {
    pub call_id: String,
    pub old_state: Option<ModemCallState>,
    pub new_state: ModemCallState,
    pub reason: ModemCallStateReason,
}

fn mm_call_state_from_i32(code: i32) -> ModemCallState {
    match code {
        1 => ModemCallState::Dialing,
        2 => ModemCallState::RingingOut,
        3 => ModemCallState::RingingIn,
        4 => ModemCallState::Active,
        5 => ModemCallState::Held,
        6 => ModemCallState::Waiting,
        7 => ModemCallState::Terminated,
        _ => ModemCallState::Unknown,
    }
}

fn parse_gdbus_int_arg(raw: &str) -> Option<i32> {
    let token = raw.split_whitespace().last()?;
    token.parse::<i32>().ok()
}

fn parse_gdbus_uint_arg(raw: &str) -> Option<u32> {
    let token = raw.split_whitespace().last()?;
    token.parse::<u32>().ok()
}

/// Extracts `(call_id, old_state, new_state, reason)` from a ModemManager `Call.StateChanged` line.
pub fn parse_state_changed(line: &str) -> Option<ModemCallStateChanged> {
    let line = line.trim();
    let rest = line.strip_prefix(CALL_PATH_PREFIX)?;
    let (call_id, after_path) = rest.split_once(':')?;
    let call_id = call_id.trim();
    if call_id.is_empty() || call_id.contains('/') {
        return None;
    }
    let after_sig = after_path.trim().strip_prefix(STATE_CHANGED_SIGNAL)?.trim();
    let tuple = after_sig.strip_prefix('(')?.strip_suffix(')')?;
    let mut parts = tuple.split(',');
    let old_raw = parts.next()?;
    let new_raw = parts.next()?;
    let reason_raw = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let old_code = parse_gdbus_int_arg(old_raw)?;
    let new_code = parse_gdbus_int_arg(new_raw)?;
    let reason_code = parse_gdbus_uint_arg(reason_raw)?;
    let reason = ModemCallStateReason::from_mm_uint(reason_code)?;
    Some(ModemCallStateChanged {
        call_id: call_id.to_string(),
        old_state: (old_code != 0).then(|| mm_call_state_from_i32(old_code)),
        new_state: mm_call_state_from_i32(new_code),
        reason,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModemSignal {
    /// ModemManager started or stopped, or a modem came or went: find the voice modem again.
    Modems,
    /// A call was added, removed or changed state.
    Calls,
}

/// What a `gdbus monitor` line means for the calls service, if anything.
pub fn classify(line: &str) -> Option<ModemSignal> {
    let line = line.trim();
    if line.contains(MODEM_MANAGER_BUS_NAME)
        && (line.contains("is owned by") || line.contains("does not have an owner"))
    {
        return Some(ModemSignal::Modems);
    }
    // ObjectManager announces every new and removed object: a call object is a call, anything else a modem.
    if line.contains("org.freedesktop.DBus.ObjectManager.InterfacesAdded")
        || line.contains("org.freedesktop.DBus.ObjectManager.InterfacesRemoved")
    {
        return Some(if line.contains(CALL_PATH_PREFIX) {
            ModemSignal::Calls
        } else {
            ModemSignal::Modems
        });
    }
    if line.starts_with(CALL_PATH_PREFIX)
        || line.contains("org.freedesktop.ModemManager1.Modem.Voice")
    {
        return Some(ModemSignal::Calls);
    }
    None
}

/// Whether `program` is an executable on `PATH`.
pub fn installed(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| {
            std::fs::metadata(dir.join(program))
                .is_ok_and(|meta| meta.is_file() && is_executable(&meta))
        })
    })
}

#[cfg(unix)]
fn is_executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &std::fs::Metadata) -> bool {
    true
}

/// Follows ModemManager until the task is dropped; the child ends with it (killed by its own PID). `on_signal`
/// gets `Modems` first, then every change; `on_state_changed` runs on the signal reader task as each
/// `Call.StateChanged` line arrives so termination causes are recorded even while a reconcile read is already
/// in flight and before a fast `CallDeleted` can finalize the missing call.
pub async fn follow_modem_manager<F, Fut, S>(gdbus: &str, mut on_signal: F, on_state_changed: S)
where
    F: FnMut(ModemSignal) -> Fut,
    Fut: Future<Output = ()>,
    S: Fn(ModemCallStateChanged) + Send + Sync + 'static,
{
    let on_state_changed = std::sync::Arc::new(on_state_changed);
    loop {
        let mut command = crate::process_spawn::async_command(gdbus);
        command
            .args(["monitor", "--system", "--dest", MODEM_MANAGER_BUS_NAME])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "calls.watcher",
                    "the ModemManager watcher could not start; incoming calls do not ring until it does",
                    serde_json::json!({ "program": gdbus, "error": error.to_string() }),
                );
                tokio::time::sleep(RESTART_DELAY).await;
                continue;
            }
        };
        crate::logging::info_with_fields(
            "calls.watcher",
            "following ModemManager for calls",
            serde_json::json!({ "pid": child.id() }),
        );
        // Lines are read on their own task, so a slow read of ModemManager never holds them back.
        let stdout = child.stdout.take().expect("piped stdout");
        let (signals, mut pending) = tokio::sync::mpsc::unbounded_channel();
        let record_state_changed = on_state_changed.clone();
        let reader = tokio::spawn(async move {
            let mut lines = tokio::io::BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(signal) = classify(&line) {
                    if let Some(change) = parse_state_changed(&line) {
                        record_state_changed(change);
                    }
                    if signals.send(signal).is_err() {
                        break;
                    }
                }
            }
        });
        on_signal(ModemSignal::Modems).await;
        // A call comes with a burst of signals (added, then each property and state change). Everything that
        // arrived while a read ran is one more read, not one read per line: the kernel stays at most one read
        // behind ModemManager, while `record_state_changed` has already captured every StateChanged reason.
        while let Some(first) = pending.recv().await {
            let mut signal = first;
            while let Ok(next) = pending.try_recv() {
                if next == ModemSignal::Modems {
                    signal = ModemSignal::Modems;
                }
            }
            on_signal(signal).await;
        }
        let _ = reader.await;
        // A monitor that closed stdout can no longer deliver signals.
        let status = tokio::time::timeout(RESTART_DELAY, child.supervised_wait())
            .await
            .unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into()));
        drop(child);
        crate::logging::warn_with_fields(
            "calls.watcher",
            "the ModemManager watcher stopped; starting it again",
            serde_json::json!({
                "status": status.map(|status| status.to_string()).unwrap_or_else(|error| error.to_string()),
                "restart_in_secs": RESTART_DELAY.as_secs(),
            }),
        );
        tokio::time::sleep(RESTART_DELAY).await;
    }
}

/// Follows a device pack's telephony events until the task is dropped, like [`follow_modem_manager`]: `on_signal`
/// gets `Modems` first (and again after every reconnect), then every change. A pack that hangs up or is not there
/// yet is asked again after a pause.
#[cfg(unix)]
pub async fn follow_pack_telephony<F, Fut>(
    client: crate::device_interface::PackClient,
    mut on_signal: F,
) where
    F: FnMut(ModemSignal) -> Fut,
    Fut: Future<Output = ()>,
{
    use crate::device_interface::wire::services::telephony;
    loop {
        let (signals, mut pending) = tokio::sync::mpsc::unbounded_channel();
        let subscriber = client.clone();
        // The stream is read on a blocking thread; dropping `pending` ends it at the next event.
        let reader = tokio::task::spawn_blocking(move || {
            let events = match subscriber.subscribe() {
                Ok(events) => events,
                Err(error) => return Err(error.to_string()),
            };
            let _ = signals.send(ModemSignal::Modems);
            for event in events {
                let signal = match event.event.as_str() {
                    telephony::EVENT_MODEMS => ModemSignal::Modems,
                    telephony::EVENT_CALLS => ModemSignal::Calls,
                    _ => continue,
                };
                if signals.send(signal).is_err() {
                    break;
                }
            }
            Ok(())
        });
        crate::logging::info_with_fields(
            "calls.watcher",
            "following the device pack's telephony for calls",
            serde_json::json!({ "socket": client.socket().display().to_string() }),
        );
        while let Some(first) = pending.recv().await {
            let mut signal = first;
            while let Ok(next) = pending.try_recv() {
                if next == ModemSignal::Modems {
                    signal = ModemSignal::Modems;
                }
            }
            on_signal(signal).await;
        }
        let ended = reader.await.ok().and_then(Result::err);
        crate::logging::warn_with_fields(
            "calls.watcher",
            "the device pack's telephony events stopped; asking again",
            serde_json::json!({ "error": ended }),
        );
        tokio::time::sleep(RESTART_DELAY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gdbus_monitor_lines_of_calls_and_modems_are_told_apart() {
        for (line, expected) in [
            (
                "/org/freedesktop/ModemManager1/Modem/0: org.freedesktop.ModemManager1.Modem.Voice.CallAdded \
                 (objectpath '/org/freedesktop/ModemManager1/Call/3',)",
                Some(ModemSignal::Calls),
            ),
            (
                "/org/freedesktop/ModemManager1/Modem/0: org.freedesktop.ModemManager1.Modem.Voice.CallDeleted \
                 (objectpath '/org/freedesktop/ModemManager1/Call/3',)",
                Some(ModemSignal::Calls),
            ),
            (
                "/org/freedesktop/ModemManager1/Call/3: org.freedesktop.ModemManager1.Call.StateChanged (3, 4, \
                 uint32 0)",
                Some(ModemSignal::Calls),
            ),
            (
                "/org/freedesktop/ModemManager1/Call/3: org.freedesktop.DBus.Properties.PropertiesChanged \
                 ('org.freedesktop.ModemManager1.Call', {'State': <4>}, @as [])",
                Some(ModemSignal::Calls),
            ),
            (
                "The name org.freedesktop.ModemManager1 is owned by :1.7",
                Some(ModemSignal::Modems),
            ),
            (
                "The name org.freedesktop.ModemManager1 does not have an owner",
                Some(ModemSignal::Modems),
            ),
            (
                "/org/freedesktop/ModemManager1: org.freedesktop.DBus.ObjectManager.InterfacesAdded \
                 (objectpath '/org/freedesktop/ModemManager1/Modem/0', {})",
                Some(ModemSignal::Modems),
            ),
            (
                "/org/freedesktop/ModemManager1/Modem/0: org.freedesktop.DBus.Properties.PropertiesChanged \
                 ('org.freedesktop.ModemManager1.Modem', {'SignalQuality': <(uint32 60, true)>}, @as [])",
                None,
            ),
            ("", None),
        ] {
            assert_eq!(classify(line), expected, "{line}");
        }
    }

    #[tokio::test]
    async fn a_burst_of_signals_is_one_read_and_a_slow_read_never_falls_behind() {
        let dir = crate::test_temp_dir::TestTempDir::new("calls-watcher-burst");
        let script = dir.path().join("gdbus");
        let fixture = dir.path().join("signals.txt");
        std::fs::write(&fixture, include_str!("fixtures/gdbus-monitor-call.txt")).unwrap();
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nfor i in 1 2 3 4 5 6 7 8 9 10; do cat {}; done\nsleep 30\n",
                fixture.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let reads = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let program = script.display().to_string();
        let seen = reads.clone();
        let follower = tokio::spawn(async move {
            follow_modem_manager(
                &program,
                move |signal| {
                    seen.lock().unwrap().push(signal);
                    // A read of ModemManager on the phone takes a few mmcli runs.
                    async { tokio::time::sleep(Duration::from_millis(200)).await }
                },
                |_| {},
            )
            .await;
        });
        tokio::time::sleep(Duration::from_millis(1500)).await;
        follower.abort();
        let reads = reads.lock().unwrap().clone();
        let lines = include_str!("fixtures/gdbus-monitor-call.txt")
            .lines()
            .filter(|line| classify(line).is_some())
            .count();
        assert!(lines >= 5, "the fixture is a burst: {lines} signal lines");
        assert_eq!(reads.first(), Some(&ModemSignal::Modems));
        assert!(
            (2..=3).contains(&reads.len()),
            "{} signal lines became {} reads: {reads:?}",
            lines * 10,
            reads.len()
        );
    }

    #[test]
    fn every_line_of_a_real_call_is_a_call_or_modem_signal() {
        let fixture = include_str!("fixtures/gdbus-monitor-call.txt");
        let signals: Vec<_> = fixture.lines().filter_map(classify).collect();
        assert!(signals.contains(&ModemSignal::Calls));
        assert!(
            fixture
                .lines()
                .filter(|line| line.contains("/Call/"))
                .all(|line| classify(line).is_some()),
            "every line about a call object wakes the calls service"
        );
    }

    #[tokio::test]
    async fn a_monitor_that_exits_is_started_again_and_reports_modems_each_time() {
        let dir = crate::test_temp_dir::TestTempDir::new("calls-watcher-restart");
        let script = dir.path().join("gdbus");
        std::fs::write(
            &script,
            "#!/bin/sh\necho \"/org/freedesktop/ModemManager1/Call/1: org.freedesktop.ModemManager1.Call.StateChanged (3, 7, uint32 0)\"\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let (sender, mut received) = tokio::sync::mpsc::unbounded_channel();
        let program = script.display().to_string();
        let follower = tokio::spawn(async move {
            follow_modem_manager(
                &program,
                move |signal| {
                    let _ = sender.send(signal);
                    async {}
                },
                |_| {},
            )
            .await;
        });
        let mut seen = Vec::new();
        while seen.len() < 4 {
            seen.push(
                tokio::time::timeout(Duration::from_secs(20), received.recv())
                    .await
                    .expect("signal")
                    .expect("open"),
            );
        }
        follower.abort();
        assert_eq!(
            seen,
            vec![
                ModemSignal::Modems,
                ModemSignal::Calls,
                ModemSignal::Modems,
                ModemSignal::Calls
            ]
        );
    }

    #[test]
    fn row_2542_parse_state_changed_preserves_call_id_states_and_reason_uint32() {
        let refused = parse_state_changed(
            "/org/freedesktop/ModemManager1/Call/7: org.freedesktop.ModemManager1.Call.StateChanged (1, 7, uint32 5)",
        )
        .expect("refused-or-busy");
        assert_eq!(
            refused,
            ModemCallStateChanged {
                call_id: "7".into(),
                old_state: Some(ModemCallState::Dialing),
                new_state: ModemCallState::Terminated,
                reason: ModemCallStateReason::RefusedOrBusy,
            }
        );

        let terminated = parse_state_changed(
            "/org/freedesktop/ModemManager1/Call/9: org.freedesktop.ModemManager1.Call.StateChanged (int32 2, int32 7, uint32 4)",
        )
        .expect("terminated");
        assert_eq!(
            terminated,
            ModemCallStateChanged {
                call_id: "9".into(),
                old_state: Some(ModemCallState::RingingOut),
                new_state: ModemCallState::Terminated,
                reason: ModemCallStateReason::Terminated,
            }
        );

        let err = parse_state_changed(
            "/org/freedesktop/ModemManager1/Call/10: org.freedesktop.ModemManager1.Call.StateChanged (1, 7, uint32 6)",
        )
        .expect("error");
        assert_eq!(err.reason, ModemCallStateReason::Error);
        assert_eq!(err.reason.as_mmcli_str(), "error");

        assert_eq!(
            parse_state_changed(
                "/org/freedesktop/ModemManager1/Call/3: org.freedesktop.DBus.Properties.PropertiesChanged ('org.freedesktop.ModemManager1.Call', {}, @as [])"
            ),
            None
        );
    }

    #[tokio::test]
    async fn row_2542_burst_coalescing_preserves_state_changed_reason_before_reconcile() {
        let dir = crate::test_temp_dir::TestTempDir::new("calls-watcher-reason-burst");
        let script = dir.path().join("gdbus");
        std::fs::write(
            &script,
            "#!/bin/sh\n\
             echo \"/org/freedesktop/ModemManager1/Call/4: org.freedesktop.ModemManager1.Call.StateChanged (1, 7, uint32 5)\"\n\
             echo \"/org/freedesktop/ModemManager1/Modem/0: org.freedesktop.ModemManager1.Modem.Voice.CallDeleted (objectpath '/org/freedesktop/ModemManager1/Call/4',)\"\n\
             sleep 30\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let changes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let seen_changes = changes.clone();
        let program = script.display().to_string();
        let follower = tokio::spawn(async move {
            follow_modem_manager(
                &program,
                move |signal| {
                    let snapshot = seen_changes.lock().unwrap().clone();
                    let _ = tx.send((signal, snapshot));
                    async {}
                },
                move |change| {
                    changes.lock().unwrap().push(change);
                },
            )
            .await;
        });
        let mut observed_with_reason = false;
        for _ in 0..4 {
            let (signal, snapshot) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("signal")
                .expect("open");
            if signal == ModemSignal::Calls
                && snapshot.iter().any(|change| {
                    change.call_id == "4"
                        && change.old_state == Some(ModemCallState::Dialing)
                        && change.new_state == ModemCallState::Terminated
                        && change.reason == ModemCallStateReason::RefusedOrBusy
                })
            {
                observed_with_reason = true;
                break;
            }
        }
        follower.abort();
        assert!(
            observed_with_reason,
            "StateChanged reason must be delivered before the coalesced Calls reconcile runs"
        );
    }

    #[tokio::test]
    async fn row_2542_state_changed_is_recorded_during_in_flight_reconcile_before_call_finalization(
    ) {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        use super::super::modem::ModemBackend as _;
        use super::super::CallService;
        use crate::local::{CallActor, CallEndCause, CallEndReason, CallState};

        let dir = crate::test_temp_dir::TestTempDir::new("calls-watcher-inflight-reason");
        let service = CallService::with_test_modem(dir.path().to_path_buf());
        let (modem, _bridge) = service.test_parts();
        service.watch_modem().await;

        // Place an outgoing call and advance it to RingingOut so the service tracks it as ringing.
        let placed = service
            .place(
                "+358401234567",
                CallActor::Person {
                    client: "phone".into(),
                },
            )
            .await
            .expect("place outgoing call");
        let (_, modem_call_id) = service
            .modem_identity(&placed.call_id)
            .expect("modem call identity");
        modem
            .set_call_state("0", &modem_call_id, ModemCallState::RingingOut)
            .unwrap();
        let ringing = service.reconcile(12 * 60).await.expect("reconcile ringing");
        assert_eq!(ringing.len(), 1);
        assert_eq!(ringing[0].state, CallState::RingingOut);

        let trigger = dir.path().join("emit_termination");
        let script = dir.path().join("gdbus");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n\
                 echo \"/org/freedesktop/ModemManager1/Call/{id}: org.freedesktop.DBus.Properties.PropertiesChanged ('org.freedesktop.ModemManager1.Call', {{}}, @as [])\"\n\
                 while [ ! -f \"{trigger}\" ]; do sleep 0.02; done\n\
                 echo \"/org/freedesktop/ModemManager1/Call/{id}: org.freedesktop.ModemManager1.Call.StateChanged (2, 7, uint32 5)\"\n\
                 echo \"/org/freedesktop/ModemManager1/Modem/0: org.freedesktop.ModemManager1.Modem.Voice.CallDeleted (objectpath '/org/freedesktop/ModemManager1/Call/{id}',)\"\n\
                 sleep 30\n",
                id = modem_call_id,
                trigger = trigger.display(),
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let reconcile_in_flight = Arc::new(tokio::sync::Notify::new());
        let allow_finish = Arc::new(tokio::sync::Notify::new());
        let reason_recorded = Arc::new(tokio::sync::Notify::new());
        let paused_once = Arc::new(AtomicBool::new(false));
        let (ended_tx, mut ended_rx) = tokio::sync::mpsc::unbounded_channel();

        let svc_signal = service.clone();
        let in_flight_tx = reconcile_in_flight.clone();
        let allow_rx = allow_finish.clone();
        let paused_flag = paused_once.clone();
        let svc_state = service.clone();
        let reason_tx = reason_recorded.clone();
        let program = script.display().to_string();
        let follower = tokio::spawn(async move {
            follow_modem_manager(
                &program,
                move |signal| {
                    let svc = svc_signal.clone();
                    let in_flight = in_flight_tx.clone();
                    let allow = allow_rx.clone();
                    let paused = paused_flag.clone();
                    let ended = ended_tx.clone();
                    async move {
                        if signal == ModemSignal::Calls && !paused.swap(true, Ordering::SeqCst) {
                            in_flight.notify_one();
                            allow.notified().await;
                            let changed = svc.reconcile(12 * 60).await.expect("reconcile ended");
                            let _ = ended.send(changed);
                        }
                    }
                },
                move |change| {
                    let is_refused = change.reason == ModemCallStateReason::RefusedOrBusy;
                    svc_state.record_modem_state_changed(change);
                    if is_refused {
                        reason_tx.notify_one();
                    }
                },
            )
            .await;
        });

        // Wait until the Calls reconcile is mid-flight (blocked before reading/finalizing).
        tokio::time::timeout(Duration::from_secs(5), reconcile_in_flight.notified())
            .await
            .expect("reconcile entered");

        // Remove the call from the modem and emit StateChanged + CallDeleted while reconcile is still blocked.
        modem
            .delete_call("0", &modem_call_id)
            .await
            .expect("delete call");
        std::fs::write(&trigger, "go").unwrap();

        // The termination reason must be recorded WHILE reconcile is still in flight.
        tokio::time::timeout(Duration::from_secs(5), reason_recorded.notified())
            .await
            .expect("StateChanged reason must be recorded while reconcile is in flight");

        // Now let the in-flight reconcile finish against the empty modem call list.
        allow_finish.notify_one();
        let changed = tokio::time::timeout(Duration::from_secs(5), ended_rx.recv())
            .await
            .expect("reconcile finished")
            .expect("channel open");
        follower.abort();

        assert_eq!(changed.len(), 1, "{changed:?}");
        assert_eq!(
            changed[0].state,
            CallState::Ended {
                reason: CallEndReason::RemoteEnded
            },
            "termination reason recorded during in-flight reconcile must classify fast-deleted RingingOut RefusedOrBusy call as RemoteEnded"
        );
        assert_eq!(
            changed[0].end_cause,
            Some(CallEndCause::BusyOrRefused),
            "termination reason recorded during in-flight reconcile must preserve BusyOrRefused end_cause"
        );
    }
}

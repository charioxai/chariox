//! ModemManager's signals for the calls service.
//!
//! A `gdbus monitor` child follows ModemManager on the system bus; every call or modem change it reports makes
//! the calls service read ModemManager again (`mmcli`), so a ringing call reaches the kernel as it starts. This base
//! has no D-Bus library; the watcher moves to zbus with the device services (o#2103).

use std::future::Future;
use std::time::Duration;

use tokio::io::AsyncBufReadExt as _;

pub const MODEM_MANAGER_BUS_NAME: &str = "org.freedesktop.ModemManager1";
const CALL_PATH_PREFIX: &str = "/org/freedesktop/ModemManager1/Call/";
/// A watcher that died waits this long before it starts again.
const RESTART_DELAY: Duration = Duration::from_secs(5);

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
        || line.contains("org.freedesktop.DBus.ObjectManager.InterfacesAdded")
        || line.contains("org.freedesktop.DBus.ObjectManager.InterfacesRemoved")
    {
        return Some(ModemSignal::Modems);
    }
    if line.starts_with(CALL_PATH_PREFIX)
        || line.contains(".Modem.Voice.CallAdded")
        || line.contains(".Modem.Voice.CallDeleted")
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
/// gets `Modems` first, then every change. A monitor that exits is started again after a pause, with a log line.
pub async fn follow_modem_manager<F, Fut>(gdbus: &str, mut on_signal: F)
where
    F: FnMut(ModemSignal) -> Fut,
    Fut: Future<Output = ()>,
{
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
        on_signal(ModemSignal::Modems).await;
        let mut lines =
            tokio::io::BufReader::new(child.stdout.take().expect("piped stdout")).lines();
        loop {
            match lines.next_line().await {
                Ok(Some(line)) => {
                    if let Some(signal) = classify(&line) {
                        on_signal(signal).await;
                    }
                }
                Ok(None) | Err(_) => break,
            }
        }
        let status = child.wait().await;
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
            follow_modem_manager(&program, move |signal| {
                let _ = sender.send(signal);
                async {}
            })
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
}

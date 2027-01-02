use std::fs;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::task::JoinHandle;

use crate::config::DaemonConfig;
use crate::local::LOCAL_DAEMON_PROTOCOL_VERSION;
use crate::runtime::router::CommandRouter;

const ACTIVE_KERNEL_LEASE_SCHEMA_VERSION: u32 = 1;
const ACTIVE_KERNEL_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
const STALE_KERNEL_LEASE_RETENTION: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LocalKernelPresenceRecord {
    pub schema_version: u32,
    pub kernel_id: String,
    #[serde(default)]
    pub machine_id: String,
    #[serde(default)]
    pub machine_alias: Option<String>,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub relay_url: Option<String>,
    pub relay_connected: bool,
    pub process_id: u32,
    pub started_at_ms: u64,
    pub heartbeat_at_ms: u64,
    pub local_daemon_protocol_version: u32,
}

pub(crate) struct LocalKernelPresenceLease {
    path: PathBuf,
    stopped: Arc<std::sync::atomic::AtomicBool>,
    heartbeat_task: JoinHandle<()>,
}

impl LocalKernelPresenceLease {
    pub(crate) async fn start_for_addr(
        router: &Arc<CommandRouter>,
        local_addr: SocketAddr,
    ) -> Option<Self> {
        // Watch before the first read, so a connection made in between is not missed.
        let mut relay_connection = router.relay_connection_changes().await;
        let relay_status = router.transport_relay_status_snapshot().await;
        let machine_presence =
            match super::machine_kernel_presence::MachineKernelPresenceLease::start(
                router.kernel_identity(&relay_status),
                &relay_status,
            ) {
                Ok(lease) => Some(lease),
                Err(error) => {
                    log_machine_presence_error(&error);
                    None
                }
            };
        let now_ms = now_unix_ms();
        let record = LocalKernelPresenceRecord {
            schema_version: ACTIVE_KERNEL_LEASE_SCHEMA_VERSION,
            kernel_id: relay_status.daemon_id,
            machine_id: relay_status.machine_id,
            machine_alias: relay_status.machine_alias,
            host: local_connect_host(local_addr),
            port: local_addr.port(),
            relay_url: relay_status.relay_url,
            relay_connected: relay_status.connected,
            process_id: std::process::id(),
            started_at_ms: now_ms,
            heartbeat_at_ms: now_ms,
            local_daemon_protocol_version: LOCAL_DAEMON_PROTOCOL_VERSION,
        };
        let path = active_kernel_path(&record.kernel_id);
        if let Some(directory) = path.parent() {
            prune_stale_presence_records(directory, now_ms);
        }
        if let Err(error) = write_presence_record(&path, &record) {
            crate::logging::warn_with_fields(
                "daemon.local_presence",
                "failed to publish local kernel presence",
                serde_json::json!({
                    "error": error.to_string(),
                    "path": path,
                }),
            );
            return None;
        }

        let heartbeat_path = path.clone();
        let heartbeat_router = Arc::clone(router);
        let machine_presence = Arc::new(std::sync::Mutex::new(machine_presence));
        let write_in_flight = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_heartbeat = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopped_for_lease = Arc::clone(&stop_heartbeat);
        let heartbeat_task = tokio::spawn(async move {
            let mut record = record;
            loop {
                // Local browsers pick only a kernel that is on the relay, so a
                // (re)connection is published at once, not at the next heartbeat.
                tokio::select! {
                    _ = tokio::time::sleep(ACTIVE_KERNEL_HEARTBEAT_INTERVAL) => {}
                    Ok(()) = relay_connection.changed() => {}
                }
                if stop_heartbeat.load(std::sync::atomic::Ordering::Acquire) {
                    break;
                }
                let relay_status = heartbeat_router.transport_relay_status_snapshot().await;
                let identity = heartbeat_router.kernel_identity(&relay_status);
                record.heartbeat_at_ms = now_unix_ms();
                record.machine_alias = relay_status.machine_alias;
                record.relay_url = relay_status.relay_url;
                record.relay_connected = relay_status.connected;
                if write_in_flight
                    .compare_exchange(
                        false,
                        true,
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                    )
                    .is_err()
                {
                    // A previous presence write is still blocked on storage; skip this tick
                    // rather than stalling a Tokio worker or piling up blocking threads.
                    continue;
                }
                let path = heartbeat_path.clone();
                let next_record = record.clone();
                let machine_presence = Arc::clone(&machine_presence);
                let write_in_flight = Arc::clone(&write_in_flight);
                let stop_heartbeat = Arc::clone(&stop_heartbeat);
                let _ = tokio::task::spawn_blocking(move || {
                    struct ClearInFlight(Arc<std::sync::atomic::AtomicBool>);
                    impl Drop for ClearInFlight {
                        fn drop(&mut self) {
                            self.0.store(false, std::sync::atomic::Ordering::Release);
                        }
                    }
                    let _clear = ClearInFlight(write_in_flight);
                    if stop_heartbeat.load(std::sync::atomic::Ordering::Acquire) {
                        return;
                    }
                    if let Ok(mut guard) = machine_presence.lock() {
                        if let Some(lease) = guard.as_ref() {
                            if let Err(error) = lease.update(identity) {
                                log_machine_presence_error(&error);
                                *guard = None;
                            }
                        }
                    }
                    if stop_heartbeat.load(std::sync::atomic::Ordering::Acquire) {
                        return;
                    }
                    if let Err(error) = write_presence_record(&path, &next_record) {
                        crate::logging::warn_with_fields(
                            "daemon.local_presence",
                            "failed to refresh local kernel presence",
                            serde_json::json!({
                                "error": error.to_string(),
                                "path": path,
                            }),
                        );
                        stop_heartbeat.store(true, std::sync::atomic::Ordering::Release);
                    } else if stop_heartbeat.load(std::sync::atomic::Ordering::Acquire) {
                        let _ = fs::remove_file(&path);
                    }
                });
            }
        });
        Some(Self {
            path,
            stopped: stopped_for_lease,
            heartbeat_task,
        })
    }
}

impl Drop for LocalKernelPresenceLease {
    fn drop(&mut self) {
        self.stopped
            .store(true, std::sync::atomic::Ordering::Release);
        self.heartbeat_task.abort();
        if let Err(error) = fs::remove_file(&self.path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                crate::logging::warn_with_fields(
                    "daemon.local_presence",
                    "failed to remove local kernel presence",
                    serde_json::json!({
                        "error": error.to_string(),
                        "path": self.path,
                    }),
                );
            }
        }
    }
}

fn log_machine_presence_error(error: &std::io::Error) {
    crate::logging::warn_with_fields(
        "daemon.local_presence",
        "failed to publish machine kernel identity",
        serde_json::json!({"error": error.to_string()}),
    );
}

fn active_kernel_path(kernel_id: &str) -> PathBuf {
    let safe_kernel_id = kernel_id
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    DaemonConfig::default_active_kernel_registry_dir().join(format!("{safe_kernel_id}.json"))
}

fn local_connect_host(local_addr: SocketAddr) -> String {
    if local_addr.ip().is_unspecified() {
        if local_addr.is_ipv6() {
            "::1".to_string()
        } else {
            "127.0.0.1".to_string()
        }
    } else {
        local_addr.ip().to_string()
    }
}

fn write_presence_record(path: &Path, record: &LocalKernelPresenceRecord) -> std::io::Result<()> {
    let Some(parent) = path.parent() else {
        return Err(std::io::Error::other("active kernel path has no parent"));
    };
    crate::private_directory::create(parent)?;
    let temporary_path = path.with_extension(format!("{}.tmp", std::process::id()));
    let contents = serde_json::to_vec(record).map_err(std::io::Error::other)?;
    let mut file = fs::File::create(&temporary_path)?;
    set_owner_only_file_permissions(&temporary_path)?;
    file.write_all(&contents)?;
    fs::rename(temporary_path, path)
}

fn prune_stale_presence_records(directory: &Path, now_ms: u64) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let retention_ms = STALE_KERNEL_LEASE_RETENTION.as_millis() as u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("json") {
            continue;
        }
        let heartbeat_at_ms = fs::read(&path)
            .ok()
            .and_then(|contents| {
                serde_json::from_slice::<LocalKernelPresenceRecord>(&contents).ok()
            })
            .map(|record| record.heartbeat_at_ms);
        if heartbeat_at_ms
            .is_some_and(|heartbeat_at_ms| now_ms.saturating_sub(heartbeat_at_ms) > retention_ms)
        {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(unix)]
fn set_owner_only_file_permissions(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn set_owner_only_file_permissions(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    use super::{local_connect_host, LocalKernelPresenceRecord};
    use crate::local::LOCAL_DAEMON_PROTOCOL_VERSION;

    #[test]
    fn unspecified_bind_addresses_publish_loopback_connect_hosts() {
        assert_eq!(
            local_connect_host("0.0.0.0:43118".parse().unwrap()),
            "127.0.0.1"
        );
        assert_eq!(local_connect_host("[::]:43118".parse().unwrap()), "::1");
    }

    #[test]
    fn presence_record_serializes_the_discovery_contract() {
        let record = LocalKernelPresenceRecord {
            schema_version: 1,
            kernel_id: "kernel-1".to_string(),
            machine_id: "machine-1".to_string(),
            machine_alias: Some("laptop".to_string()),
            host: "127.0.0.1".to_string(),
            port: 43118,
            relay_url: Some("ws://127.0.0.1:47000".to_string()),
            relay_connected: true,
            process_id: 42,
            started_at_ms: 100,
            heartbeat_at_ms: 110,
            local_daemon_protocol_version: LOCAL_DAEMON_PROTOCOL_VERSION,
        };
        let value = serde_json::to_value(record).unwrap();
        assert_eq!(value["kernel_id"], "kernel-1");
        assert_eq!(value["heartbeat_at_ms"], 110);
        assert_eq!(
            value["local_daemon_protocol_version"],
            LOCAL_DAEMON_PROTOCOL_VERSION
        );
    }
}

//! Row 1294: bounded lifetime (`timeout_ms`) and scoped disposable environment
//! (`disposable_home`) for outside-sandbox watched processes.
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::ProcessConfinement;
use crate::error::DaemonError;

/// Grace period between SIGTERM and SIGKILL when a watched process times out.
const TIMEOUT_KILL_GRACE: Duration = Duration::from_secs(3);

/// Minimum allowed watched-process timeout (1 second).
pub(in crate::runtime::state) const MIN_PROCESS_TIMEOUT_MS: u64 = 1_000;
/// Default lifetime for `confinement: "unconfined"` watched processes (15 minutes).
pub(in crate::runtime::state) const UNCONFINED_DEFAULT_TIMEOUT_MS: u64 = 15 * 60 * 1_000;
/// Maximum allowed lifetime for `confinement: "unconfined"` watched processes (30 minutes).
pub(in crate::runtime::state) const UNCONFINED_MAX_TIMEOUT_MS: u64 = 30 * 60 * 1_000;
/// Maximum optional lifetime for confined watched processes (6 hours).
pub(in crate::runtime::state) const CONFINED_MAX_TIMEOUT_MS: u64 = 6 * 60 * 60 * 1_000;

/// Display environment variables forwarded to unconfined host processes so
/// browser drills (headed or Xvfb Chrome) work on Linux as well as macOS.
pub(super) const UNCONFINED_DISPLAY_ENV: &[&str] = &["DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY"];

const DISPOSABLE_DIR_PREFIX: &str = "chariox-disposable-";

/// Resolves the optional `timeout_ms` parameter.
///
/// Unconfined runs are always time-bounded (default 15 min, hard cap 30 min).
/// Confined runs keep their unbounded default unless `timeout_ms` is passed.
pub(in crate::runtime::state) fn resolve_timeout_ms(
    value: Option<&serde_json::Value>,
    confinement: ProcessConfinement,
) -> Result<Option<u64>, DaemonError> {
    let err = crate::durable_state::agent_lifecycle::error;
    match value {
        None | Some(serde_json::Value::Null) => Ok(match confinement {
            ProcessConfinement::Unconfined => Some(UNCONFINED_DEFAULT_TIMEOUT_MS),
            ProcessConfinement::Confined => None,
        }),
        Some(serde_json::Value::Number(num)) => {
            let Some(ms) = num.as_u64() else {
                return Err(err("timeout_ms must be a positive integer in milliseconds"));
            };
            let max = match confinement {
                ProcessConfinement::Unconfined => UNCONFINED_MAX_TIMEOUT_MS,
                ProcessConfinement::Confined => CONFINED_MAX_TIMEOUT_MS,
            };
            if !(MIN_PROCESS_TIMEOUT_MS..=max).contains(&ms) {
                let label = match confinement {
                    ProcessConfinement::Unconfined => {
                        format!(
                            "unconfined timeout_ms must be between {MIN_PROCESS_TIMEOUT_MS} and {UNCONFINED_MAX_TIMEOUT_MS} ms (30 minutes)"
                        )
                    }
                    ProcessConfinement::Confined => {
                        format!(
                            "timeout_ms must be between {MIN_PROCESS_TIMEOUT_MS} and {CONFINED_MAX_TIMEOUT_MS} ms"
                        )
                    }
                };
                return Err(err(&label));
            }
            Ok(Some(ms))
        }
        Some(_) => Err(err("timeout_ms must be a positive integer in milliseconds")),
    }
}

/// Parses and validates `disposable_home`.
pub(in crate::runtime::state) fn parse_disposable_home(
    value: Option<&serde_json::Value>,
    confinement: ProcessConfinement,
) -> Result<bool, DaemonError> {
    let err = crate::durable_state::agent_lifecycle::error;
    let enabled = match value {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Bool(flag)) => *flag,
        Some(_) => return Err(err("disposable_home must be a boolean")),
    };
    if enabled && confinement != ProcessConfinement::Unconfined {
        return Err(err("disposable_home requires confinement=\"unconfined\""));
    }
    Ok(enabled)
}

/// Private `0700` directory tree owned by one watched process and removed when
/// its session physically settles (normal exit, timeout, cancel, or shutdown).
#[derive(Clone, Debug)]
pub(super) struct DisposableHome {
    pub(super) root: PathBuf,
    pub(super) chariox_home: PathBuf,
    pub(super) tmp_dir: PathBuf,
    xdg_config: PathBuf,
    xdg_cache: PathBuf,
    xdg_data: PathBuf,
    xdg_runtime: PathBuf,
}

impl DisposableHome {
    pub(super) fn prepare(wake_id: &str) -> io::Result<Self> {
        let slug: String = wake_id
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
            .take(40)
            .collect();
        let suffix = format!("{:08x}", rand::random::<u32>());
        let root = std::env::temp_dir().join(format!(
            "{DISPOSABLE_DIR_PREFIX}{}-{suffix}",
            if slug.is_empty() { "wake" } else { &slug }
        ));
        create_private_dir(&root)?;
        let home = Self {
            chariox_home: root.join("chariox-home"),
            tmp_dir: root.join("tmp"),
            xdg_config: root.join("xdg-config"),
            xdg_cache: root.join("xdg-cache"),
            xdg_data: root.join("xdg-data"),
            xdg_runtime: root.join("xdg-runtime"),
            root,
        };
        for dir in [
            &home.chariox_home,
            &home.tmp_dir,
            &home.xdg_config,
            &home.xdg_cache,
            &home.xdg_data,
            &home.xdg_runtime,
        ] {
            if let Err(error) = create_private_dir(dir) {
                cleanup_dir(&home.root);
                return Err(error);
            }
        }
        Ok(home)
    }

    pub(super) fn apply_env(&self, environment: &mut BTreeMap<String, String>) {
        let path_str = |p: &Path| p.to_string_lossy().into_owned();
        environment.insert("CHARIOX_HOME".into(), path_str(&self.chariox_home));
        environment.insert("TMPDIR".into(), path_str(&self.tmp_dir));
        environment.insert("TMP".into(), path_str(&self.tmp_dir));
        environment.insert("TEMP".into(), path_str(&self.tmp_dir));
        environment.insert("XDG_CONFIG_HOME".into(), path_str(&self.xdg_config));
        environment.insert("XDG_CACHE_HOME".into(), path_str(&self.xdg_cache));
        environment.insert("XDG_DATA_HOME".into(), path_str(&self.xdg_data));
        environment.insert("XDG_RUNTIME_DIR".into(), path_str(&self.xdg_runtime));
    }
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// Tracks deadline enforcement for one supervised process after `c.poll()`
/// confirms the process is still running. Retries transient `false` returns
/// from `signal_owned_session` for both `SIGTERM` (during the 3 s grace window)
/// and `SIGKILL` (until signalled, settled, or lost).
pub(super) struct TimeoutSupervision {
    deadline_ms: Option<u64>,
    started: Option<Instant>,
    term_sent: bool,
    kill_sent: bool,
}

impl TimeoutSupervision {
    pub(super) fn new(deadline_ms: Option<u64>) -> Self {
        Self {
            deadline_ms,
            started: None,
            term_sent: false,
            kill_sent: false,
        }
    }

    pub(super) fn triggered(&self) -> bool {
        self.started.is_some()
    }

    /// Call only after confirming the process has not yet settled.
    pub(super) fn step(
        &mut self,
        now_ms: u64,
        now: Instant,
        mut send: impl FnMut(libc::c_int) -> bool,
    ) {
        let Some(limit_ms) = self.deadline_ms else {
            return;
        };
        if self.started.is_none() {
            if now_ms < limit_ms {
                return;
            }
            self.started = Some(now);
            self.term_sent = send(libc::SIGTERM);
            return;
        }
        let started = self.started.unwrap();
        if now.saturating_duration_since(started) < TIMEOUT_KILL_GRACE {
            if !self.term_sent {
                self.term_sent = send(libc::SIGTERM);
            }
        } else if !self.kill_sent {
            self.kill_sent = send(libc::SIGKILL);
        }
    }
}

/// Removes a kernel-created disposable root directory. Refuses any path whose
/// basename does not carry the `chariox-disposable-` prefix.
pub(super) fn cleanup_dir(root: &Path) {
    let owned = root
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(DISPOSABLE_DIR_PREFIX));
    if !owned {
        return;
    }
    if let Err(error) = std::fs::remove_dir_all(root) {
        if error.kind() != io::ErrorKind::NotFound {
            crate::logging::warn_with_fields(
                "agent_process_watch.disposable",
                "failed to remove disposable watched-process directory",
                serde_json::json!({ "path": root.display().to_string(), "error": error.to_string() }),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row1294_timeout_bounds_default_for_unconfined_and_optional_for_confined() {
        assert_eq!(
            resolve_timeout_ms(None, ProcessConfinement::Unconfined).unwrap(),
            Some(UNCONFINED_DEFAULT_TIMEOUT_MS)
        );
        assert_eq!(
            resolve_timeout_ms(None, ProcessConfinement::Confined).unwrap(),
            None
        );
        assert_eq!(
            resolve_timeout_ms(
                Some(&serde_json::json!(UNCONFINED_MAX_TIMEOUT_MS)),
                ProcessConfinement::Unconfined
            )
            .unwrap(),
            Some(UNCONFINED_MAX_TIMEOUT_MS)
        );
        assert!(resolve_timeout_ms(
            Some(&serde_json::json!(UNCONFINED_MAX_TIMEOUT_MS + 1)),
            ProcessConfinement::Unconfined
        )
        .is_err());
        assert!(resolve_timeout_ms(
            Some(&serde_json::json!(MIN_PROCESS_TIMEOUT_MS - 1)),
            ProcessConfinement::Unconfined
        )
        .is_err());
        assert_eq!(
            resolve_timeout_ms(
                Some(&serde_json::json!(5_000)),
                ProcessConfinement::Confined
            )
            .unwrap(),
            Some(5_000)
        );
        assert!(resolve_timeout_ms(
            Some(&serde_json::json!("1000")),
            ProcessConfinement::Unconfined
        )
        .is_err());
    }

    #[test]
    fn row1294_disposable_home_validation_and_private_lifecycle() {
        assert!(!parse_disposable_home(None, ProcessConfinement::Confined).unwrap());
        assert!(parse_disposable_home(
            Some(&serde_json::json!(true)),
            ProcessConfinement::Confined
        )
        .is_err());
        assert!(parse_disposable_home(
            Some(&serde_json::json!("yes")),
            ProcessConfinement::Unconfined
        )
        .is_err());
        assert!(parse_disposable_home(
            Some(&serde_json::json!(true)),
            ProcessConfinement::Unconfined
        )
        .unwrap());

        let home = DisposableHome::prepare("wake-row1294-unit").expect("prepare disposable home");
        assert!(home.root.is_dir());
        assert!(home.chariox_home.is_dir());
        assert!(home.tmp_dir.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for dir in [
                &home.root,
                &home.chariox_home,
                &home.tmp_dir,
                &home.xdg_config,
                &home.xdg_cache,
                &home.xdg_data,
                &home.xdg_runtime,
            ] {
                assert_eq!(
                    std::fs::metadata(dir).unwrap().permissions().mode() & 0o777,
                    0o700,
                    "directory {} must be 0700",
                    dir.display()
                );
            }
        }
        let mut env = BTreeMap::new();
        home.apply_env(&mut env);
        assert_eq!(
            env.get("CHARIOX_HOME").map(String::as_str),
            Some(home.chariox_home.to_string_lossy().as_ref())
        );
        assert_eq!(
            env.get("TMPDIR").map(String::as_str),
            Some(home.tmp_dir.to_string_lossy().as_ref())
        );

        cleanup_dir(&home.root);
        assert!(!home.root.exists());

        // Refuses any directory without the `chariox-disposable-` prefix.
        let other = std::env::temp_dir().join(format!("not-disposable-{}", rand::random::<u32>()));
        std::fs::create_dir(&other).unwrap();
        cleanup_dir(&other);
        assert!(other.is_dir());
        let _ = std::fs::remove_dir_all(&other);
    }

    #[test]
    fn row1294_timeout_supervision_retries_transient_term_and_kill_failures() {
        let mut sup = TimeoutSupervision::new(Some(1_000));
        let t0 = Instant::now();
        let mut sent = Vec::new();

        // Before deadline: no signal, not triggered.
        sup.step(999, t0, |sig| {
            sent.push(sig);
            true
        });
        assert!(!sup.triggered());
        assert!(sent.is_empty());

        // At deadline: SIGTERM fails transiently -> must retry during grace period.
        sup.step(1_000, t0, |sig| {
            sent.push(sig);
            false
        });
        assert!(sup.triggered());
        assert_eq!(sent, vec![libc::SIGTERM]);

        sup.step(1_200, t0 + Duration::from_millis(200), |sig| {
            sent.push(sig);
            true
        });
        assert_eq!(sent, vec![libc::SIGTERM, libc::SIGTERM]);

        // Already sent SIGTERM during grace -> no duplicate SIGTERM before 3 s.
        sup.step(2_000, t0 + Duration::from_secs(1), |sig| {
            sent.push(sig);
            true
        });
        assert_eq!(sent, vec![libc::SIGTERM, libc::SIGTERM]);

        // After 3 s grace: SIGKILL fails transiently twice -> must keep retrying until true!
        sup.step(4_000, t0 + Duration::from_secs(3), |sig| {
            sent.push(sig);
            false
        });
        sup.step(4_200, t0 + Duration::from_millis(3_200), |sig| {
            sent.push(sig);
            false
        });
        sup.step(4_400, t0 + Duration::from_millis(3_400), |sig| {
            sent.push(sig);
            true
        });
        // Once SIGKILL succeeded, further polls do not re-send SIGKILL.
        sup.step(4_600, t0 + Duration::from_millis(3_600), |sig| {
            sent.push(sig);
            true
        });
        assert_eq!(
            sent,
            vec![
                libc::SIGTERM,
                libc::SIGTERM,
                libc::SIGKILL,
                libc::SIGKILL,
                libc::SIGKILL,
            ]
        );
    }
}

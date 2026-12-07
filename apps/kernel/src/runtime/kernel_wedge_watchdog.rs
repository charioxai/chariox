//! Row 678 (owner decision, 2026-11-26): the kernel's own watchdog for a wedge it cannot heal.
//!
//! Trigger, and nothing else: the app lock held continuously by ONE holder for longer than the
//! lifetime of the relay token the kernel holds (its `exp - iat`, the token's own number), or ONE
//! operation in the stall watchdog's registry open past both that lifetime and its own limit (its
//! deadline, else its stall threshold), so work that may legitimately run longer is never a wedge.
//! The registry also sees the std locks (row 813: a registry RwLock froze with the app lock free).
//! Many short holders never add up (each new holder starts a new age), and a Cloud or network
//! failure never holds the app lock, so neither triggers it.
//!
//! Then: one log line naming the holder, one try of the product's hot reload, and only if that
//! cannot proceed an exit, and only when something will start the kernel again (a systemd unit
//! with `Restart=on-failure`/`always`, or a supervisor that declares itself). Unsupervised, the
//! kernel stays up and reports itself degraded. After a supervised restart the kernel tells its
//! owner that it restarted itself, and why.
//!
//! It runs on its own thread: the runtime it watches may be what stopped advancing.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use crate::runtime::app_lock::AppLockHolder;
use crate::runtime::router::CommandRouter;
use crate::runtime::stall_watchdog::{OpenOperation, Registration};

/// One file per recovery attempt: `kernel-self-restart-<attempt>.json`.
const MARKER_PREFIX: &str = "kernel-self-restart-";
/// A supervisor that starts the kernel again after a failed exit and is not a systemd unit (the
/// macOS launchd job, the managed bootstrap supervisor) names itself here.
const SUPERVISOR_ENV: &str = "CHARIOX_KERNEL_SUPERVISOR";

/// What to do about one long hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    Healthy,
    /// One holder has held the kernel past the token lifetime.
    Wedged {
        holder: Holder,
        token_lifetime: Duration,
    },
}

/// What held the kernel: the app lock's holder or a registered operation still open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Holder {
    /// Recovery acts only while this hold stands.
    pub(crate) hold: Hold,
    pub(crate) operation: String,
    pub(crate) thread: String,
    pub(crate) held: Duration,
}

/// The hold a recovery was decided on: the app lock's one continuous hold, or one registered
/// operation at the progress it had made. Anything else holding the kernel later is not it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hold {
    AppLock(u64),
    Operation(Registration),
}

impl Hold {
    /// Runs `act` only while this hold stands, and keeps it from ending (or the operation from
    /// advancing) until `act` returns, so a check is never stale by the time it acts. `act` must
    /// be quick and take no other lock.
    pub(crate) fn while_stands<R>(self, act: impl FnOnce() -> R) -> Option<R> {
        match self {
            Self::AppLock(id) => crate::runtime::app_lock::while_held(id, act),
            Self::Operation(registration) => {
                crate::runtime::stall_watchdog::while_stalled(registration, act)
            }
        }
    }
}

/// The relay token's own lifetime, `exp - iat`; none without a readable token.
pub(crate) fn token_lifetime(token: Option<&str>) -> Option<Duration> {
    let payload = crate::runtime::cloud_relay_control::relay_token_payload(token?)?;
    let issued = payload.get("iat")?.as_u64()?;
    let expires = payload.get("exp")?.as_u64()?;
    let lifetime = expires.checked_sub(issued).filter(|seconds| *seconds > 0)?;
    Some(Duration::from_secs(lifetime))
}

pub(crate) fn judge(
    app_lock: Option<AppLockHolder>,
    open_operations: Vec<OpenOperation>,
    token_lifetime: Option<Duration>,
) -> Verdict {
    let Some(token_lifetime) = token_lifetime else {
        return Verdict::Healthy;
    };
    let app_lock = app_lock
        .filter(|holder| holder.held > token_lifetime)
        .map(|holder| Holder {
            hold: Hold::AppLock(holder.id),
            operation: holder.operation.to_owned(),
            thread: holder.thread,
            held: holder.held,
        });
    let operations = open_operations
        .into_iter()
        .filter(|operation| operation.open > token_lifetime.max(operation.own_limit))
        .map(|operation| Holder {
            hold: Hold::Operation(operation.registration),
            operation: format!(
                "{} {} at {}",
                operation.component, operation.operation, operation.call_site
            ),
            thread: operation.thread,
            held: operation.open,
        });
    app_lock
        .into_iter()
        .chain(operations)
        .max_by_key(|holder| holder.held)
        .map_or(Verdict::Healthy, |holder| Verdict::Wedged {
            holder,
            token_lifetime,
        })
}

/// Who starts this kernel again if it exits with a failure; `None` means nobody would.
pub(crate) fn restart_supervisor() -> Option<String> {
    if let Some(named) = std::env::var(SUPERVISOR_ENV)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    {
        return Some(named);
    }
    systemd_restart_supervisor()
}

#[cfg(target_os = "linux")]
fn systemd_restart_supervisor() -> Option<String> {
    use crate::runtime::bounded_process::BoundedCommandExt;
    std::env::var_os("INVOCATION_ID")?;
    let cgroup = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let (unit, user) = systemd_unit_of(&cgroup)?;
    let mut command = std::process::Command::new("systemctl");
    if user {
        command.arg("--user");
    }
    command
        .args(["show", "--property=Restart", "--value", &unit])
        .env_clear();
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    for (key, value) in systemctl_environment(user, uid, |key| std::env::var_os(key)) {
        command.env(key, value);
    }
    let output = match command.bounded_output() {
        Ok(output) if output.status.success() => output,
        failed => {
            crate::logging::warn_with_fields(
                "kernel.wedge_watchdog",
                "the systemd unit's restart policy could not be read; the kernel treats itself as unsupervised",
                serde_json::json!({
                    "unit": unit,
                    "user_unit": user,
                    "error": match &failed {
                        Ok(output) => String::from_utf8_lossy(&output.stderr).trim().to_owned(),
                        Err(error) => error.to_string(),
                    },
                }),
            );
            return None;
        }
    };
    let policy = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    restarts_after_failed_exit(&policy).then(|| format!("systemd unit {unit} (Restart={policy})"))
}

/// What `systemctl` needs to reach its manager: a user unit's manager is found through the user
/// bus (`XDG_RUNTIME_DIR`, or `/run/user/<uid>` when it is unset, and `DBUS_SESSION_BUS_ADDRESS`).
pub(crate) fn systemctl_environment(
    user: bool,
    uid: u32,
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Vec<(&'static str, std::ffi::OsString)> {
    let mut environment = vec![("PATH", std::ffi::OsString::from("/usr/bin:/bin"))];
    if user {
        environment.push((
            "XDG_RUNTIME_DIR",
            get("XDG_RUNTIME_DIR").unwrap_or_else(|| format!("/run/user/{uid}").into()),
        ));
        if let Some(bus) = get("DBUS_SESSION_BUS_ADDRESS") {
            environment.push(("DBUS_SESSION_BUS_ADDRESS", bus));
        }
    }
    environment
}

#[cfg(not(target_os = "linux"))]
fn systemd_restart_supervisor() -> Option<String> {
    None
}

/// The service unit in this process's cgroup path, and whether it is a user unit.
pub(crate) fn systemd_unit_of(cgroup: &str) -> Option<(String, bool)> {
    let path = cgroup
        .lines()
        .find_map(|line| line.strip_prefix("0::"))?
        .trim();
    let unit = path
        .split('/')
        .rev()
        .find(|segment| segment.ends_with(".service"))?;
    let user = path.contains("/user@");
    Some((unit.to_owned(), user))
}

/// The systemd policies that start a unit again after its main process exits with a failure.
pub(crate) fn restarts_after_failed_exit(policy: &str) -> bool {
    matches!(policy, "on-failure" | "always")
}

pub(crate) fn start(router: Arc<CommandRouter>) {
    let runtime = tokio::runtime::Handle::try_current().ok();
    let router = Arc::downgrade(&router);
    let spawned = std::thread::Builder::new()
        .name("chariox-wedge-watch".into())
        .spawn(move || watch(router, runtime, restart_supervisor));
    if let Err(error) = spawned {
        crate::logging::warn_with_fields(
            "kernel.wedge_watchdog",
            "the kernel's wedge watchdog could not start",
            serde_json::json!({ "error": error.to_string() }),
        );
    }
}

/// `supervision` names who would start the kernel again. It may start a bounded lookup, so it is
/// asked only when a wedge begins and again right before an exit, never on a healthy tick.
fn watch(
    router: Weak<CommandRouter>,
    runtime: Option<tokio::runtime::Handle>,
    supervision: fn() -> Option<String>,
) {
    let tick = crate::runtime::stall_watchdog::STALL_THRESHOLD;
    let mut degraded = false;
    loop {
        std::thread::sleep(tick);
        let Some(router) = router.upgrade() else {
            return;
        };
        let config = router.relay_config_snapshot();
        let verdict = judge(
            crate::runtime::app_lock::current_holder(),
            crate::runtime::stall_watchdog::open_operations(),
            token_lifetime(config.relay_token.as_deref()),
        );
        match verdict {
            Verdict::Healthy => {
                if degraded {
                    degraded = false;
                    crate::logging::info_with_fields(
                        "kernel.wedge_watchdog",
                        "the operation that held the kernel finished; the kernel is no longer degraded",
                        serde_json::json!({}),
                    );
                }
            }
            Verdict::Wedged { .. } if degraded => {}
            Verdict::Wedged {
                holder,
                token_lifetime,
            } => {
                crate::logging::error_with_fields(
                    "kernel.wedge_watchdog",
                    "one operation has held the kernel for longer than its relay token lasts",
                    serde_json::json!({
                        "holder_operation": holder.operation,
                        "holder_thread": holder.thread,
                        "held_ms": holder.held.as_millis(),
                        "token_lifetime_ms": token_lifetime.as_millis(),
                    }),
                );
                let reason = Reason {
                    holder_operation: holder.operation.to_owned(),
                    held_ms: u64::try_from(holder.held.as_millis()).unwrap_or(u64::MAX),
                    token_lifetime_ms: u64::try_from(token_lifetime.as_millis())
                        .unwrap_or(u64::MAX),
                };
                let record =
                    RestartRecord::new(config.private_runtime_state_root(), attempt_id(), &reason);
                let reload = |supervisor: &str| try_hot_reload(supervisor, holder.hold);
                let exit = |supervisor: &str| {
                    crate::logging::error_with_fields(
                        "kernel.wedge_watchdog",
                        "the kernel exits so its supervisor starts it again",
                        serde_json::json!({ "restart_supervisor": supervisor }),
                    );
                    // The check and the exit are one step: the hold cannot end in between.
                    holder.hold.while_stands(|| std::process::exit(1)).is_some()
                };
                match supervised_recovery(supervision, &record, reload, exit) {
                    WedgeEnd::HoldEnded => crate::logging::warn_with_fields(
                        "kernel.wedge_watchdog",
                        "the operation that held the kernel finished during recovery; the kernel stays up",
                        serde_json::json!({ "holder_operation": holder.operation }),
                    ),
                    WedgeEnd::Exit(_) => unreachable!("the kernel's exit does not return"),
                    WedgeEnd::Unsupervised => {
                        degraded = true;
                        crate::logging::error_with_fields(
                            "kernel.wedge_watchdog",
                            "the kernel is degraded and stays up: nothing would start it again if it exited",
                            serde_json::json!({ "holder_operation": holder.operation }),
                        );
                        notify_owner_detached(
                            Arc::clone(&router),
                            runtime.clone(),
                            DEGRADED_TITLE,
                            degraded_body(&reason),
                        );
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Reason {
    holder_operation: String,
    held_ms: u64,
    token_lifetime_ms: u64,
}

const RESTARTED_TITLE: &str = "This kernel restarted itself";
const DEGRADED_TITLE: &str = "This kernel is held up";

fn minutes(ms: u64) -> u64 {
    ms.div_ceil(60_000).max(1)
}

fn restarted_body(reason: &Reason) -> String {
    format!(
        "One of its operations did not finish for over {} min and it could not recover in place, so it restarted. Agents that were working show Interrupted: press Resume to continue.",
        minutes(reason.held_ms)
    )
}

fn degraded_body(reason: &Reason) -> String {
    format!(
        "One of its operations has not finished for over {} min. Work that needs it waits. Restart the kernel when you can.",
        minutes(reason.held_ms)
    )
}

#[derive(Debug, PartialEq, Eq)]
enum WedgeEnd {
    /// A supervisor would start the kernel again and the same hold still stood: exited (only a
    /// test's exit returns).
    Exit(String),
    /// Nothing would start the kernel again: it stays up, degraded.
    Unsupervised,
    /// The hold ended while recovery ran: stay up.
    HoldEnded,
}

/// How one try of the hot reload ended, when it returns at all.
#[derive(Debug, PartialEq, Eq)]
enum ReloadEnd {
    /// It did not replace the kernel.
    NotReplaced,
    /// The hold it was requested for had ended when it would have committed: nothing changed.
    HoldEnded,
}

/// A wedge's way out: with a supervisor, one hot reload, then the supervisor that would start the
/// kernel again, asked once more right before the exit (a unit may have stopped restarting since).
/// Nothing here checks the hold and acts later: the reload commits and the kernel exits only
/// while the hold they were decided on still stands (`reload` and `exit` check it in the same
/// step as they act), so a hold that ends during a slow lookup or save stops them. The restart
/// reason is saved before the reload (a reload that succeeds is a restart the owner is told about
/// too) and discarded whenever the kernel stays up.
fn supervised_recovery(
    supervision: impl Fn() -> Option<String>,
    record: &RestartRecord,
    reload: impl FnOnce(&str) -> ReloadEnd,
    exit: impl FnOnce(&str) -> bool,
) -> WedgeEnd {
    let Some(supervisor) = supervision() else {
        return WedgeEnd::Unsupervised;
    };
    record.write();
    let end = match reload(&supervisor) {
        ReloadEnd::HoldEnded => WedgeEnd::HoldEnded,
        ReloadEnd::NotReplaced => match supervision() {
            None => WedgeEnd::Unsupervised,
            Some(supervisor) if exit(&supervisor) => WedgeEnd::Exit(supervisor),
            Some(_) => WedgeEnd::HoldEnded,
        },
    };
    if !matches!(end, WedgeEnd::Exit(_)) {
        record.discard();
    }
    end
}

/// One try of the product's hot reload, committed only while `hold` stands; returns when it did
/// not replace the kernel.
fn try_hot_reload(supervisor: &str, hold: Hold) -> ReloadEnd {
    crate::logging::warn_with_fields(
        "kernel.wedge_watchdog",
        "trying a hot reload of the kernel",
        serde_json::json!({ "restart_supervisor": supervisor }),
    );
    match crate::hot_reload::request_restart_from_thread(
        Some(hold),
        "the kernel wedge watchdog".into(),
    ) {
        Ok(()) => {
            crate::logging::warn_with_fields(
                "kernel.wedge_watchdog",
                "hot reload prepared; waiting for it to replace the kernel",
                serde_json::json!({}),
            );
            std::thread::sleep(crate::hot_reload::reload_patience());
            crate::logging::error_with_fields(
                "kernel.wedge_watchdog",
                "the prepared hot reload did not replace the kernel",
                serde_json::json!({}),
            );
            ReloadEnd::NotReplaced
        }
        Err(crate::hot_reload::ReloadRefusal::HoldEnded) => ReloadEnd::HoldEnded,
        Err(refusal) => {
            crate::logging::error_with_fields(
                "kernel.wedge_watchdog",
                "hot reload could not proceed",
                serde_json::json!({ "reason": refusal.to_string() }),
            );
            ReloadEnd::NotReplaced
        }
    }
}

/// Strictly increasing recovery attempt ids for this process, independent of wall-clock time so a
/// backward clock step never collides with or mis-orders a later attempt.
struct AttemptSequence {
    next: AtomicU64,
}

impl AttemptSequence {
    const fn new() -> Self {
        Self {
            next: AtomicU64::new(1),
        }
    }

    fn next(&self) -> u64 {
        self.next.fetch_add(1, Ordering::SeqCst)
    }

    /// Keeps new attempts strictly ahead of any marker already seen on disk (for instance if a
    /// leftover from an earlier start could not be removed).
    fn advance_past(&self, seen: u64) {
        if let Some(after) = seen.checked_add(1) {
            self.next.fetch_max(after, Ordering::SeqCst);
        }
    }
}

static ATTEMPTS: AttemptSequence = AttemptSequence::new();

/// A recovery attempt's unique ordered id: monotonic, never wall-clock time.
fn attempt_id() -> u64 {
    ATTEMPTS.next()
}

/// What one attempt leaves for the next start.
#[derive(serde::Serialize, serde::Deserialize)]
struct Marker {
    attempt: u64,
    reason: Reason,
}

/// The reason a self-restart leaves for the next start, owned by one recovery attempt: its own
/// marker file, which carries its id, and nothing else. An abandoned attempt's late save or
/// removal therefore never touches a later attempt's reason. A stalled disk may be the wedge
/// itself, so each file operation gets the stall threshold and no more: the restart matters more
/// than its explanation. A discarded attempt saves nothing, and a save that was under way when it
/// was discarded removes what it saved, so a kernel that stayed up never reports a restart.
struct RestartRecord {
    dir: PathBuf,
    attempt: u64,
    body: Vec<u8>,
    discarded: Arc<AtomicBool>,
}

impl RestartRecord {
    fn new(dir: PathBuf, attempt: u64, reason: &Reason) -> Self {
        let marker = Marker {
            attempt,
            reason: reason.clone(),
        };
        Self {
            dir,
            attempt,
            body: serde_json::to_vec(&marker).unwrap_or_default(),
            discarded: Arc::new(AtomicBool::new(false)),
        }
    }

    fn write(&self) {
        let (path, body, discarded) = (
            marker_path(&self.dir, self.attempt),
            self.body.clone(),
            Arc::clone(&self.discarded),
        );
        bounded_file_op("the restart reason could not be saved", move || {
            save_unless_discarded(&path, &body, &discarded)
        });
    }

    fn discard(&self) {
        self.discarded.store(true, Ordering::SeqCst);
        let path = marker_path(&self.dir, self.attempt);
        bounded_file_op("a stale restart reason could not be removed", move || {
            remove_if_present(&staged_path(&path))?;
            remove_if_present(&path)
        });
    }
}

fn marker_path(dir: &Path, attempt: u64) -> PathBuf {
    dir.join(format!("{MARKER_PREFIX}{attempt:020}.json"))
}

fn staged_path(marker: &Path) -> PathBuf {
    marker.with_extension("json.tmp")
}

/// Saves the whole reason or none of it: written to the attempt's own temporary file, then
/// renamed onto its marker. The discard flag is checked before each step and after the last.
fn save_unless_discarded(path: &Path, body: &[u8], discarded: &AtomicBool) -> std::io::Result<()> {
    let staged = staged_path(path);
    if discarded.load(Ordering::SeqCst) {
        return Ok(());
    }
    std::fs::write(&staged, body)?;
    if discarded.load(Ordering::SeqCst) {
        return remove_if_present(&staged);
    }
    std::fs::rename(&staged, path)?;
    if discarded.load(Ordering::SeqCst) {
        remove_if_present(path)?;
    }
    Ok(())
}

fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn bounded_file_op(
    failure: &'static str,
    op: impl FnOnce() -> std::io::Result<()> + Send + 'static,
) {
    let (done, finished) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("chariox-wedge-marker".into())
        .spawn(move || {
            let _ = done.send(op());
        });
    match finished.recv_timeout(crate::runtime::stall_watchdog::STALL_THRESHOLD) {
        Ok(Ok(())) => {}
        Ok(Err(error)) => crate::logging::warn_with_fields(
            "kernel.wedge_watchdog",
            failure,
            serde_json::json!({ "error": error.to_string() }),
        ),
        Err(_) => crate::logging::warn_with_fields(
            "kernel.wedge_watchdog",
            failure,
            serde_json::json!({ "error": "no answer within the stall threshold" }),
        ),
    }
}

/// At start: a marker left by a self-restart becomes a notice for the owner.
pub(crate) fn report_self_restart(router: &CommandRouter) {
    let config = router.relay_config_snapshot();
    let Some(reason) = take_marker(&config.private_runtime_state_root()) else {
        return;
    };
    crate::logging::warn_with_fields(
        "kernel.wedge_watchdog",
        "the kernel restarted itself after an operation held it",
        serde_json::json!({
            "holder_operation": reason.holder_operation,
            "held_ms": reason.held_ms,
            "token_lifetime_ms": reason.token_lifetime_ms,
        }),
    );
    record_owner_notice(router, RESTARTED_TITLE, restarted_body(&reason));
}

/// Every attempt's leftovers go; the newest attempt's reason is the one told.
fn take_marker(dir: &Path) -> Option<Reason> {
    take_marker_with(dir, &ATTEMPTS)
}

fn take_marker_with(dir: &Path, attempts: &AttemptSequence) -> Option<Reason> {
    let mut newest: Option<Marker> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !name.starts_with(MARKER_PREFIX) {
            continue;
        }
        if let Some(attempt) = attempt_from_name(&name) {
            attempts.advance_past(attempt);
        }
        let marker = (path
            .extension()
            .is_some_and(|extension| extension == "json"))
        .then(|| std::fs::read(&path).ok())
        .flatten()
        .and_then(|body| serde_json::from_slice::<Marker>(&body).ok());
        let _ = std::fs::remove_file(&path);
        if let Some(marker) = marker {
            attempts.advance_past(marker.attempt);
            if newest
                .as_ref()
                .is_none_or(|newest| marker.attempt > newest.attempt)
            {
                newest = Some(marker);
            }
        }
    }
    newest.map(|marker| marker.reason)
}

fn attempt_from_name(name: &str) -> Option<u64> {
    let rest = name.strip_prefix(MARKER_PREFIX)?;
    let digits = rest
        .strip_suffix(".json")
        .or_else(|| rest.strip_suffix(".json.tmp"))?;
    digits.parse().ok()
}

fn notify_owner_detached(
    router: Arc<CommandRouter>,
    runtime: Option<tokio::runtime::Handle>,
    title: &'static str,
    body: String,
) {
    // Its own thread: the notice is durable and the disk may be what is stalled.
    let _ = std::thread::Builder::new()
        .name("chariox-wedge-notice".into())
        .spawn(move || {
            let _entered = runtime.as_ref().map(tokio::runtime::Handle::enter);
            record_owner_notice(&router, title, body);
        });
}

fn record_owner_notice(router: &CommandRouter, title: &str, body: String) {
    // The kernel's owner holds its accounts under the local identity: the Inbox shows a kernel
    // notice to whoever acts for that identity, and to no guest.
    let owner = crate::session::DEFAULT_LOCAL_USER_ID.to_owned();
    let runtime_state = router.runtime_state();
    let created_at_ms = crate::session::unix_epoch_ms();
    let stored = runtime_state.durable_state_store().record_person_notice(
        crate::durable_state::StoredNotice {
            card_id: format!("notice_{created_at_ms}_{:016x}", rand::random::<u64>()),
            owner_user_id: owner,
            session_id: crate::durable_state::WORKFLOW_RELINK_ORIGIN.to_owned(),
            agent_id: crate::durable_state::WORKFLOW_RELINK_ORIGIN.to_owned(),
            title: title.to_owned(),
            body: Some(body),
            link: None,
            priority: crate::local::PersonInboxPriority::High,
            created_at_ms,
            read: false,
            folded: 0,
        },
    );
    match stored {
        Ok(_) => runtime_state.record_person_inbox_change(),
        Err(error) => crate::logging::warn_with_fields(
            "kernel.wedge_watchdog",
            "the owner notice could not be saved",
            serde_json::json!({ "error": error.to_string() }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    #[test]
    fn a_watchdog_does_not_keep_a_stopped_kernel_and_its_state_owner_alive() {
        let app = crate::app::DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).unwrap();
        let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
            Arc::new(tokio::sync::Mutex::new(app)),
            8,
        ));
        let stopped = Arc::downgrade(&router);
        start(router.clone());
        drop(router);
        assert!(
            stopped.upgrade().is_none(),
            "a stopped kernel releases its owner"
        );
    }

    fn token(claims: serde_json::Value) -> String {
        format!(
            "header.{}.signature",
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(serde_json::to_vec(&claims).unwrap())
        )
    }

    fn holder(held_ms: u64) -> AppLockHolder {
        AppLockHolder {
            id: 1,
            operation: "renewal save",
            thread: "tokio-rt-worker".into(),
            held: Duration::from_millis(held_ms),
        }
    }

    #[test]
    fn the_token_lifetime_is_its_own_exp_minus_iat() {
        let lifetime = token_lifetime(Some(&token(serde_json::json!({"iat": 100, "exp": 400}))));
        assert_eq!(lifetime, Some(Duration::from_secs(300)));
        assert_eq!(token_lifetime(None), None);
        assert_eq!(
            token_lifetime(Some(&token(serde_json::json!({"exp": 400})))),
            None
        );
    }

    /// Row 678: only one hold longer than the token's own lifetime is a wedge; without a token
    /// the kernel has no number and never acts.
    #[test]
    fn only_one_hold_past_the_token_lifetime_is_a_wedge() {
        let lifetime = Some(Duration::from_secs(300));
        assert_eq!(
            judge(Some(holder(299_000)), Vec::new(), lifetime),
            Verdict::Healthy
        );
        assert!(matches!(
            judge(Some(holder(301_000)), Vec::new(), lifetime),
            Verdict::Wedged { .. }
        ));
        assert_eq!(judge(None, Vec::new(), lifetime), Verdict::Healthy);
        assert_eq!(
            judge(Some(holder(10_000_000)), Vec::new(), None),
            Verdict::Healthy
        );
    }

    fn open(open_ms: u64, own_limit_ms: u64) -> OpenOperation {
        OpenOperation {
            registration: Registration {
                id: 0,
                generation: 0,
            },
            component: "account_profile",
            operation: "lock_wait",
            call_site: std::panic::Location::caller(),
            thread: "tokio-rt-worker".into(),
            open: Duration::from_millis(open_ms),
            own_limit: Duration::from_millis(own_limit_ms),
        }
    }

    /// Row 813: a std lock froze the kernel while the app lock stayed free. An operation still
    /// open in the stall registry counts like an app lock holder, and is named.
    #[test]
    fn an_operation_open_past_the_token_lifetime_is_a_wedge_named_by_it() {
        let lifetime = Some(Duration::from_secs(300));
        let lock_wait = |open_ms| open(open_ms, 2_000);
        assert_eq!(
            judge(None, vec![lock_wait(299_000)], lifetime),
            Verdict::Healthy
        );
        let Verdict::Wedged { holder, .. } =
            judge(Some(holder(1_000)), vec![lock_wait(301_000)], lifetime)
        else {
            panic!("an operation open past the token lifetime is a wedge");
        };
        assert!(
            holder
                .operation
                .starts_with("account_profile lock_wait at "),
            "{}",
            holder.operation
        );
        assert_eq!(holder.held, Duration::from_millis(301_000));
        assert_eq!(
            judge(None, vec![lock_wait(10_000_000)], None),
            Verdict::Healthy
        );
    }

    /// A false wedge exits the kernel: work that may legitimately run past the token lifetime
    /// (a mutation subprocess may take 30 min) is a wedge only past its own limit, and an older
    /// operation within its limit never hides a younger one past it.
    #[test]
    fn an_operation_within_its_own_limit_is_not_a_wedge() {
        let lifetime = Some(Duration::from_secs(300));
        let mutation = 30 * 60_000;
        assert_eq!(
            judge(None, vec![open(301_000, mutation)], lifetime),
            Verdict::Healthy
        );
        assert_eq!(
            judge(None, vec![open(mutation - 1_000, mutation)], lifetime),
            Verdict::Healthy
        );
        let Verdict::Wedged { holder, .. } = judge(
            None,
            vec![open(mutation - 1_000, mutation), open(400_000, 2_000)],
            lifetime,
        ) else {
            panic!("a stuck operation past its own limit is a wedge");
        };
        assert_eq!(holder.held, Duration::from_millis(400_000));
        assert!(matches!(
            judge(None, vec![open(mutation + 1_000, mutation)], lifetime),
            Verdict::Wedged { .. }
        ));
    }

    #[test]
    fn a_systemd_unit_is_read_from_the_cgroup_and_only_restarting_policies_count() {
        assert_eq!(
            systemd_unit_of("0::/system.slice/lanes-executor-kernel.service\n"),
            Some(("lanes-executor-kernel.service".into(), false))
        );
        assert_eq!(
            systemd_unit_of(
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/chariox-kernel.service/supervisor\n"
            ),
            Some(("chariox-kernel.service".into(), true))
        );
        assert_eq!(systemd_unit_of("0::/user.slice/session-3.scope\n"), None);
        assert!(restarts_after_failed_exit("on-failure"));
        assert!(restarts_after_failed_exit("always"));
        assert!(!restarts_after_failed_exit("no"));
        assert!(!restarts_after_failed_exit("on-abnormal"));
    }

    /// Review P1 (b325d8c): `systemctl --user` reaches the user manager only through the user bus.
    #[test]
    fn a_user_unit_lookup_keeps_the_user_bus() {
        let from = |pairs: &'static [(&'static str, &'static str)]| {
            move |key: &str| {
                pairs
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| std::ffi::OsString::from(value))
            }
        };
        let kept = systemctl_environment(
            true,
            1000,
            from(&[
                ("XDG_RUNTIME_DIR", "/run/user/1000"),
                ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus"),
                ("CHARIOX_HOME", "/home/u/.chariox"),
            ]),
        );
        assert_eq!(
            kept,
            vec![
                ("PATH", "/usr/bin:/bin".into()),
                ("XDG_RUNTIME_DIR", "/run/user/1000".into()),
                (
                    "DBUS_SESSION_BUS_ADDRESS",
                    "unix:path=/run/user/1000/bus".into()
                ),
            ]
        );
        let derived = systemctl_environment(true, 1000, from(&[]));
        assert_eq!(derived[1], ("XDG_RUNTIME_DIR", "/run/user/1000".into()));
        assert_eq!(
            systemctl_environment(false, 0, from(&[("XDG_RUNTIME_DIR", "/run/user/0")])),
            vec![("PATH", "/usr/bin:/bin".into())]
        );
    }

    fn answers(seq: &[Option<&str>]) -> impl Fn() -> Option<String> {
        let seq: std::sync::Mutex<std::collections::VecDeque<Option<String>>> =
            std::sync::Mutex::new(seq.iter().map(|a| a.map(str::to_owned)).collect());
        move || {
            seq.lock()
                .unwrap()
                .pop_front()
                .expect("asked once too often")
        }
    }

    fn record(dir: &tempfile::TempDir, attempt: u64, held_ms: u64) -> RestartRecord {
        RestartRecord::new(
            dir.path().to_path_buf(),
            attempt,
            &Reason {
                holder_operation: "renewal save".into(),
                held_ms,
                token_lifetime_ms: 300_000,
            },
        )
    }

    /// A hold the reload and the exit compare against in the same step as they act, as
    /// `request_restart_from_thread` and `app_lock::while_held` do.
    struct TestHold {
        held: AtomicBool,
        reloads: std::sync::atomic::AtomicUsize,
        exits: std::sync::atomic::AtomicUsize,
    }

    impl TestHold {
        fn new() -> Self {
            Self {
                held: AtomicBool::new(true),
                reloads: Default::default(),
                exits: Default::default(),
            }
        }

        fn end(&self) {
            self.held.store(false, Ordering::SeqCst);
        }

        fn reload(&self) -> ReloadEnd {
            if !self.held.load(Ordering::SeqCst) {
                return ReloadEnd::HoldEnded;
            }
            self.reloads.fetch_add(1, Ordering::SeqCst);
            ReloadEnd::NotReplaced
        }

        fn exit(&self) -> bool {
            let held = self.held.load(Ordering::SeqCst);
            if held {
                self.exits.fetch_add(1, Ordering::SeqCst);
            }
            held
        }

        fn counts(&self) -> (usize, usize) {
            (
                self.reloads.load(Ordering::SeqCst),
                self.exits.load(Ordering::SeqCst),
            )
        }
    }

    #[test]
    fn a_unit_that_stops_restarting_during_the_reload_keeps_the_kernel_up_and_reports_no_restart() {
        let dir = tempfile::tempdir().unwrap();
        let hold = TestHold::new();
        let end = supervised_recovery(
            answers(&[Some("chariox.service"), None]),
            &record(&dir, 1, 310_000),
            |unit| {
                assert_eq!(unit, "chariox.service");
                assert!(
                    marker_path(dir.path(), 1).exists(),
                    "saved before the reload"
                );
                hold.reload()
            },
            |_| hold.exit(),
        );
        assert_eq!(
            end,
            WedgeEnd::Unsupervised,
            "no exit once nothing would start the kernel again"
        );
        assert_eq!(hold.counts(), (1, 0));
        assert!(
            take_marker(dir.path()).is_none(),
            "a later normal start reports no self-restart"
        );
    }

    /// Review P1 (cc4a6855a1): the hold ends while the restart reason is being saved (here the
    /// save blocks on a FIFO until the hold has ended). The reload compares the hold when it
    /// would commit, so nothing reloads, nothing exits, and the reason is discarded.
    #[cfg(unix)]
    #[test]
    fn a_hold_that_ends_while_the_reason_is_saved_is_neither_reloaded_nor_exited() {
        let dir = tempfile::tempdir().unwrap();
        let staged = staged_path(&marker_path(dir.path(), 1));
        let fifo = std::ffi::CString::new(staged.to_str().unwrap()).unwrap();
        // SAFETY: a valid NUL-terminated path; mkfifo has no other preconditions.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let hold = Arc::new(TestHold::new());
        let saving = std::thread::spawn({
            let (hold, staged) = (Arc::clone(&hold), staged.clone());
            move || {
                hold.end();
                // Opening the read end is what lets the pending save finish.
                std::io::Read::read_to_end(
                    &mut std::fs::File::open(&staged).unwrap(),
                    &mut Vec::new(),
                )
                .unwrap();
            }
        });
        let end = supervised_recovery(
            || Some("chariox.service".to_owned()),
            &record(&dir, 1, 310_000),
            |_| hold.reload(),
            |_| hold.exit(),
        );
        saving.join().unwrap();
        assert_eq!(end, WedgeEnd::HoldEnded);
        assert_eq!(hold.counts(), (0, 0), "no reload and no exit");
        assert!(take_marker(dir.path()).is_none(), "the reason is discarded");
    }

    #[test]
    fn a_hold_that_ends_during_the_lookup_before_the_exit_does_not_exit() {
        let dir = tempfile::tempdir().unwrap();
        let hold = TestHold::new();
        let lookups = std::sync::atomic::AtomicUsize::new(0);
        let end = supervised_recovery(
            || {
                if lookups.fetch_add(1, Ordering::SeqCst) == 1 {
                    hold.end();
                }
                Some("chariox.service".to_owned())
            },
            &record(&dir, 1, 310_000),
            |_| hold.reload(),
            |_| hold.exit(),
        );
        assert_eq!(end, WedgeEnd::HoldEnded, "no exit once the hold ended");
        assert_eq!(hold.counts(), (1, 0));
        assert!(take_marker(dir.path()).is_none());
    }

    /// The hold a wedge of the registered operation `operation` is decided on, as `watch` sees it.
    fn stalled(operation: &'static str) -> Hold {
        let open = crate::runtime::stall_watchdog::open_operations()
            .into_iter()
            .find(|open| (open.component, open.operation) == ("wedge_watchdog_test", operation))
            .expect("the operation is registered");
        let Verdict::Wedged { holder, .. } = judge(
            None,
            vec![OpenOperation {
                open: Duration::from_secs(301),
                ..open
            }],
            Some(Duration::from_secs(300)),
        ) else {
            panic!("an operation open past the token lifetime is a wedge");
        };
        holder.hold
    }

    /// Review P1 (6158077194): a registered operation has no app-lock hold, yet the recovery is
    /// decided on it. When it finishes or starts a new stage while the reload is tried, the
    /// kernel does not exit: Rooms it never held keep running. Only the same stall still
    /// standing exits.
    #[test]
    fn a_registered_operation_that_finishes_or_advances_during_recovery_is_not_exited() {
        let dir = tempfile::tempdir().unwrap();
        for (attempt, case) in [(1, "finishes"), (2, "advances"), (3, "stays stalled")] {
            let operation = std::sync::Mutex::new(Some(crate::runtime::stall_watchdog::watch(
                "wedge_watchdog_test",
                case,
            )));
            let hold = stalled(case);
            let exits = std::sync::atomic::AtomicUsize::new(0);
            let end = supervised_recovery(
                || Some("chariox.service".to_owned()),
                &record(&dir, attempt, 310_000),
                |_| {
                    let mut operation = operation.lock().unwrap();
                    match case {
                        "finishes" => drop(operation.take()),
                        "advances" => operation.as_ref().unwrap().stage(
                            "next stage",
                            crate::runtime::stall_watchdog::STALL_THRESHOLD,
                        ),
                        _ => {}
                    }
                    ReloadEnd::NotReplaced
                },
                |_| {
                    hold.while_stands(|| exits.fetch_add(1, Ordering::SeqCst))
                        .is_some()
                },
            );
            let exited = exits.load(Ordering::SeqCst);
            if case == "stays stalled" {
                assert_eq!((end, exited), (WedgeEnd::Exit("chariox.service".into()), 1));
            } else {
                assert_eq!((end, exited), (WedgeEnd::HoldEnded, 0), "{case}: no exit");
            }
        }
        assert!(
            take_marker(dir.path()).is_some(),
            "only the exit kept its reason"
        );
    }

    #[test]
    fn a_failed_lookup_does_not_disable_recovery_for_later_wedges() {
        let dir = tempfile::tempdir().unwrap();
        let hold = TestHold::new();
        let first = supervised_recovery(
            answers(&[None]),
            &record(&dir, 1, 310_000),
            |_| hold.reload(),
            |_| hold.exit(),
        );
        assert_eq!((first, hold.counts()), (WedgeEnd::Unsupervised, (0, 0)));
        let later = supervised_recovery(
            answers(&[Some("chariox.service"), Some("chariox.service")]),
            &record(&dir, 2, 310_000),
            |_| hold.reload(),
            |_| hold.exit(),
        );
        assert_eq!(later, WedgeEnd::Exit("chariox.service".into()));
        assert_eq!(hold.counts(), (1, 1));
        assert!(
            take_marker(dir.path()).is_some(),
            "an exit keeps its reason"
        );
    }

    /// Review P2 (cc4a6855a1): an abandoned attempt's delayed save and removal land after a later
    /// attempt saved its reason; the later reason is the one the next start tells.
    #[test]
    fn an_abandoned_attempts_late_save_or_removal_leaves_a_later_reason_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let abandoned = record(&dir, 1, 310_000);
        let later = record(&dir, 2, 620_000);
        abandoned.discard();
        later.write();
        save_unless_discarded(
            &marker_path(dir.path(), 1),
            &abandoned.body,
            &abandoned.discarded,
        )
        .unwrap();
        abandoned.discard();
        assert!(!marker_path(dir.path(), 1).exists());
        assert_eq!(
            take_marker(dir.path()).map(|reason| reason.held_ms),
            Some(620_000)
        );
    }

    #[test]
    fn the_newest_attempt_is_told_and_every_leftover_goes() {
        let dir = tempfile::tempdir().unwrap();
        record(&dir, 1, 310_000).write();
        record(&dir, 2, 620_000).write();
        std::fs::write(staged_path(&marker_path(dir.path(), 3)), b"partial").unwrap();
        assert_eq!(
            take_marker(dir.path()).map(|reason| reason.held_ms),
            Some(620_000)
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert!(take_marker(dir.path()).is_none());
    }

    #[test]
    fn a_discarded_attempt_saves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = marker_path(dir.path(), 1);
        save_unless_discarded(&path, b"{}", &AtomicBool::new(true)).unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn the_owner_is_told_in_product_words() {
        let reason = Reason {
            holder_operation: "x::y::{{closure}}".into(),
            held_ms: 310_000,
            token_lifetime_ms: 300_000,
        };
        let body = restarted_body(&reason);
        assert!(body.contains("over 6 min"));
        assert!(!body.contains("closure"));
        assert!(degraded_body(&reason).contains("Restart the kernel"));
    }

    #[test]
    fn consecutive_attempt_ids_are_strictly_increasing_and_unique() {
        let ids: Vec<u64> = (0..100).map(|_| attempt_id()).collect();
        for pair in ids.windows(2) {
            assert!(
                pair[1] > pair[0],
                "consecutive recovery attempts must get strictly increasing unique ids: {pair:?}"
            );
        }
    }

    #[test]
    fn a_delayed_discard_of_an_earlier_attempt_never_deletes_a_later_attempts_marker() {
        let dir = tempfile::tempdir().unwrap();
        let first_id = attempt_id();
        let second_id = attempt_id();
        assert!(second_id > first_id, "{first_id} vs {second_id}");
        let earlier = record(&dir, first_id, 310_000);
        let later = record(&dir, second_id, 620_000);
        earlier.write();
        later.write();
        // A delayed discard of the earlier attempt must only remove its own marker.
        earlier.discard();
        assert!(!marker_path(dir.path(), first_id).exists());
        assert!(marker_path(dir.path(), second_id).exists());
        assert_eq!(
            take_marker(dir.path()).map(|reason| reason.held_ms),
            Some(620_000)
        );
    }

    #[test]
    fn reading_markers_advances_the_attempt_sequence_past_existing_markers_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let attempts = AttemptSequence::new();
        record(&dir, 500, 310_000).write();
        std::fs::write(staged_path(&marker_path(dir.path(), 505)), b"partial").unwrap();
        assert_eq!(
            take_marker_with(dir.path(), &attempts).map(|reason| reason.held_ms),
            Some(310_000)
        );
        assert_eq!(attempts.next(), 506);
        assert_eq!(attempts.next(), 507);
        attempts.advance_past(u64::MAX);
        assert_eq!(attempts.next(), 508);
    }
}

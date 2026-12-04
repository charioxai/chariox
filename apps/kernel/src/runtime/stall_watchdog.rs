//! Independent diagnostics keep working when runtime workers or shared locks
//! stop advancing. Registrations contain source locations, never request data.
use std::collections::BTreeMap;
use std::panic::Location;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub(crate) const STALL_THRESHOLD: Duration = Duration::from_secs(2);

struct Operation {
    component: &'static str,
    operation: &'static str,
    stage: Option<&'static str>,
    location: &'static Location<'static>,
    thread: String,
    started: Instant,
    threshold: Duration,
    /// The operation's own deadline, when it has one longer than its stall threshold.
    limit: Option<Duration>,
    /// How many stages it has started: each one is progress.
    generation: u64,
    reported: bool,
}

#[derive(Default)]
struct Registry {
    next_id: u64,
    operations: BTreeMap<u64, Operation>,
}

pub(crate) struct Watch {
    registry: Arc<Mutex<Registry>>,
    id: u64,
}

static REGISTRY: OnceLock<Arc<Mutex<Registry>>> = OnceLock::new();

/// One registered operation at one point of its progress: it stands while the operation is
/// still registered and has started no stage since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Registration {
    pub(crate) id: u64,
    pub(crate) generation: u64,
}

/// A registered operation that is still open, and for how long (since its last stage).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenOperation {
    pub(crate) registration: Registration,
    pub(crate) component: &'static str,
    pub(crate) operation: &'static str,
    pub(crate) call_site: &'static Location<'static>,
    pub(crate) thread: String,
    pub(crate) open: Duration,
    /// How long it may legitimately stay open: its own deadline plus its stall threshold to
    /// notice the deadline and start cleaning up, else its stall threshold.
    pub(crate) own_limit: Duration,
}

/// Every operation open right now, for the kernel's wedge watchdog; none before the first
/// registration.
pub(crate) fn open_operations() -> Vec<OpenOperation> {
    REGISTRY.get().map_or_else(Vec::new, |registry| {
        snapshot(
            &registry.lock().unwrap_or_else(|e| e.into_inner()),
            Instant::now(),
        )
    })
}

fn snapshot(registry: &Registry, now: Instant) -> Vec<OpenOperation> {
    registry
        .operations
        .iter()
        .map(|(id, operation)| OpenOperation {
            registration: Registration {
                id: *id,
                generation: operation.generation,
            },
            component: operation.component,
            operation: operation.operation,
            call_site: operation.location,
            thread: operation.thread.clone(),
            open: now.saturating_duration_since(operation.started),
            // The deadline is measured by the operation itself, from a moment just after this
            // registration, and it notices it only at its next poll; so it may still be
            // entering its cleanup for one stall threshold past the deadline.
            own_limit: operation
                .limit
                .map_or(operation.threshold, |limit| limit + operation.threshold),
        })
        .collect()
}

/// Runs `act` only while `registration` stands (the same operation, registered, with no stage
/// started since), and keeps it from ending or advancing (both wait on the registry) until `act`
/// returns: an action decided on a stalled operation is taken on that same stall, or not at all.
/// `act` must be quick and take no other lock.
pub(crate) fn while_stalled<R>(registration: Registration, act: impl FnOnce() -> R) -> Option<R> {
    let registry = REGISTRY.get()?.lock().unwrap_or_else(|e| e.into_inner());
    let operation = registry.operations.get(&registration.id)?;
    (operation.generation == registration.generation).then(act)
}

#[track_caller]
pub(crate) fn watch(component: &'static str, operation: &'static str) -> Watch {
    watch_at(component, operation, Location::caller())
}

pub(crate) fn watch_at(
    component: &'static str,
    operation: &'static str,
    location: &'static Location<'static>,
) -> Watch {
    register(component, operation, location, STALL_THRESHOLD, None)
}

/// Like `watch`, for an operation that ends itself at its own deadline `limit`: it is reported
/// as stalled after the usual threshold, but only past `limit` can it wedge the kernel.
#[track_caller]
pub(crate) fn watch_within(
    component: &'static str,
    operation: &'static str,
    limit: Duration,
) -> Watch {
    register(
        component,
        operation,
        Location::caller(),
        STALL_THRESHOLD,
        Some(limit),
    )
}

#[track_caller]
pub(crate) fn progress_watch(
    component: &'static str,
    operation: &'static str,
    threshold: Duration,
) -> Watch {
    register(component, operation, Location::caller(), threshold, None)
}

fn register(
    component: &'static str,
    operation: &'static str,
    location: &'static Location<'static>,
    threshold: Duration,
    limit: Option<Duration>,
) -> Watch {
    let registry = REGISTRY.get_or_init(|| {
        let registry = Arc::new(Mutex::new(Registry::default()));
        let worker = Arc::clone(&registry);
        std::thread::Builder::new()
            .name("chariox-stalls".into())
            .spawn(move || loop {
                std::thread::sleep(Duration::from_millis(250));
                let notices = overdue(
                    &mut worker.lock().unwrap_or_else(|e| e.into_inner()),
                    Instant::now(),
                );
                for mut notice in notices {
                    notice["threads"] = serde_json::json!(thread_names());
                    crate::logging::warn_with_fields(
                        "kernel.watchdog",
                        "kernel operation stalled",
                        notice,
                    );
                }
            })
            .expect("stall watchdog thread must start");
        registry
    });
    let mut state = registry.lock().unwrap_or_else(|e| e.into_inner());
    state.next_id += 1;
    let id = state.next_id;
    state.operations.insert(
        id,
        Operation {
            component,
            operation,
            stage: None,
            location,
            thread: std::thread::current()
                .name()
                .unwrap_or("unnamed")
                .to_string(),
            started: Instant::now(),
            threshold,
            limit,
            generation: 0,
            reported: false,
        },
    );
    Watch {
        registry: Arc::clone(registry),
        id,
    }
}

fn overdue(registry: &mut Registry, now: Instant) -> Vec<serde_json::Value> {
    let mut notices = Vec::new();
    for operation in registry.operations.values_mut() {
        let duration = now.saturating_duration_since(operation.started);
        if operation.reported || duration < operation.threshold {
            continue;
        }
        operation.reported = true;
        let mut notice = serde_json::json!({"component": operation.component, "operation": operation.operation, "call_site": operation.location.to_string(), "thread": operation.thread, "duration_ms": duration.as_millis()});
        if let Some(stage) = operation.stage {
            notice["stage"] = stage.into();
        }
        notices.push(notice);
    }
    if !notices.is_empty() {
        let mut held = registry.operations.values().filter(|operation| operation.operation == "lock_hold").map(|operation| serde_json::json!({"name": operation.component, "call_site": operation.location.to_string(), "thread": operation.thread, "duration_ms": now.saturating_duration_since(operation.started).as_millis()})).collect::<Vec<_>>();
        // Row 678: the app lock is a tokio mutex the lock_hold watches do not see; name its holder.
        if let Some(app) = crate::runtime::app_lock::current_holder() {
            held.push(serde_json::json!({"name": "app", "operation": app.operation, "thread": app.thread, "duration_ms": app.held.as_millis()}));
        }
        for notice in &mut notices {
            notice["held_locks"] = serde_json::json!(&held);
        }
    }
    notices
}

fn thread_names() -> String {
    #[cfg(target_os = "linux")]
    {
        let mut names = std::fs::read_dir("/proc/self/task")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                std::fs::read_to_string(entry.path().join("comm"))
                    .ok()
                    .map(|name| format!("{}:{}", entry.file_name().to_string_lossy(), name.trim()))
            })
            .collect::<Vec<_>>();
        names.sort();
        names.join(", ")
    }
    #[cfg(not(target_os = "linux"))]
    {
        "thread names are included with each registered operation".to_string()
    }
}

impl Watch {
    /// Starts a new phase of this operation, judged by `threshold`. A deadline of an earlier
    /// phase (`watch_within`) does not carry over: it bounded that phase only.
    pub(crate) fn stage(&self, name: &'static str, threshold: Duration) {
        if let Some(operation) = self
            .registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .operations
            .get_mut(&self.id)
        {
            operation.started = Instant::now();
            operation.reported = false;
            operation.stage = Some(name);
            operation.threshold = threshold;
            operation.limit = None;
            operation.generation += 1;
            std::thread::current()
                .name()
                .unwrap_or("unnamed")
                .clone_into(&mut operation.thread);
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .operations
            .remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_a_still_blocked_operation_once_with_its_call_site() {
        let now = Instant::now();
        let location = Location::caller();
        let mut registry = Registry::default();
        registry.operations.insert(
            1,
            Operation {
                component: "catalog",
                operation: "lock_hold",
                stage: None,
                location,
                thread: "holder".into(),
                started: now,
                threshold: STALL_THRESHOLD,
                limit: None,
                generation: 0,
                reported: false,
            },
        );
        assert!(overdue(&mut registry, now + STALL_THRESHOLD / 2).is_empty());
        let notices = overdue(&mut registry, now + STALL_THRESHOLD);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0]["call_site"], location.to_string());
        assert_eq!(notices[0]["held_locks"][0]["thread"], "holder");
        assert_eq!(notices[0]["duration_ms"], 2000);
        assert!(overdue(&mut registry, now + STALL_THRESHOLD * 2).is_empty());
        let open = snapshot(&registry, now + STALL_THRESHOLD * 2);
        assert_eq!(
            (open[0].component, open[0].call_site),
            ("catalog", location)
        );
        assert_eq!(open[0].open, STALL_THRESHOLD * 2);
        assert_eq!(open[0].own_limit, STALL_THRESHOLD);
    }

    // Review P1 on #1865: sampled right after its execution deadline, before its next poll
    // moves it to cleanup, a command with a deadline is still within what it may take.
    #[test]
    fn a_command_just_past_its_deadline_may_still_enter_its_cleanup() {
        let now = Instant::now();
        let limit = Duration::from_secs(30 * 60);
        let mut registry = Registry::default();
        registry.operations.insert(
            1,
            Operation {
                component: "subprocess",
                operation: "output",
                stage: None,
                location: Location::caller(),
                thread: "capture".into(),
                started: now,
                threshold: STALL_THRESHOLD,
                limit: Some(limit),
                generation: 0,
                reported: true,
            },
        );
        let open = snapshot(&registry, now + limit + Duration::from_millis(5));
        assert!(
            open[0].open <= open[0].own_limit,
            "a command whose deadline just passed is not yet stuck: {:?} > {:?}",
            open[0].open,
            open[0].own_limit
        );
        let stuck = snapshot(&registry, now + limit + STALL_THRESHOLD * 2);
        assert!(
            stuck[0].open > stuck[0].own_limit,
            "one that never cleans up is"
        );
    }
}

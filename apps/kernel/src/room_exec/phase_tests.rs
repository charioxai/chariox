use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::queue_tests::{limited, timed_held, TempDir};
use super::*;

#[derive(Clone, Debug)]
struct CapturedEvent {
    level: tracing::Level,
    fields: BTreeMap<String, String>,
}

#[derive(Clone, Default)]
struct EventCapture(Arc<Mutex<Vec<CapturedEvent>>>);

impl EventCapture {
    fn events(&self) -> Vec<CapturedEvent> {
        self.0.lock().unwrap().clone()
    }
}

impl tracing::Subscriber for EventCapture {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        struct Visitor(BTreeMap<String, String>);
        impl tracing::field::Visit for Visitor {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                self.0
                    .insert(field.name().to_string(), format!("{value:?}"));
            }
            fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                self.0.insert(field.name().to_string(), value.to_string());
            }
            fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
                self.0.insert(field.name().to_string(), value.to_string());
            }
            fn record_i64(&mut self, field: &tracing::field::Field, value: i64) {
                self.0.insert(field.name().to_string(), value.to_string());
            }
        }
        let mut visitor = Visitor(BTreeMap::new());
        event.record(&mut visitor);
        self.0.lock().unwrap().push(CapturedEvent {
            level: *event.metadata().level(),
            fields: visitor.0,
        });
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[tokio::test]
async fn exec_timeout_in_admission_wait_names_phase_and_bounds_wait() {
    let directory = TempDir::new();
    let service = limited(0, u64::MAX / 2);
    let started = Instant::now();
    let id = timed_held(&service, directory.path(), "true", 80);
    let (_, _, outcome) = tests::collect(&service, &id).await;
    let elapsed = started.elapsed();

    let encoded = serde_json::to_value(&outcome).unwrap();
    assert_eq!(encoded["kind"], "timed_out", "{encoded}");
    assert_eq!(encoded["exit"]["kind"], "not_started", "{encoded}");
    assert_eq!(
        encoded["phase"], "admission_wait",
        "timeout in admission_wait must name its stuck phase: {encoded}"
    );
    assert!(
        elapsed < Duration::from_millis(220),
        "admission_wait deadline should fire promptly instead of waiting for a 250ms poll: {elapsed:?}"
    );
    service.close("room", &id).unwrap();
}

#[tokio::test]
async fn exec_timeout_in_running_names_phase() {
    let directory = TempDir::new();
    let service = RoomExecService::default();
    let id = timed_held(&service, directory.path(), "sleep 30", 150);
    let (_, _, outcome) = tests::collect(&service, &id).await;

    let encoded = serde_json::to_value(&outcome).unwrap();
    assert_eq!(encoded["kind"], "timed_out", "{encoded}");
    assert_eq!(
        encoded["phase"], "running",
        "timeout while running must name its stuck phase: {encoded}"
    );
    service.close("room", &id).unwrap();
}

#[tokio::test]
async fn exec_emits_structured_phase_logs_without_output_content() {
    let capture = EventCapture::default();
    let _logging = tracing::subscriber::set_default(capture.clone());

    let directory = TempDir::new();
    let secret_stdout = "TOP_SECRET_STDOUT_SENTINEL_928374";
    let service = RoomExecService::default();
    let id = timed_held(
        &service,
        directory.path(),
        &format!("printf '{secret_stdout}'"),
        5_000,
    );
    let (stdout, _, outcome) = tests::collect(&service, &id).await;
    assert_eq!(stdout, secret_stdout.as_bytes());
    assert_eq!(outcome, ExecOutcome::Exited { code: 0 });
    service.close("room", &id).unwrap();

    // Also emit a forced timeout in admission_wait to verify warn + stuck_phase + total_ms.
    let held_service = limited(0, u64::MAX / 2);
    let timed_id = timed_held(&held_service, directory.path(), "true", 60);
    let (_, _, timed_outcome) = tests::collect(&held_service, &timed_id).await;
    assert!(matches!(timed_outcome, ExecOutcome::TimedOut { .. }));
    held_service.close("room", &timed_id).unwrap();

    let events = capture.events();
    let for_exec: Vec<_> = events
        .iter()
        .filter(|event| event.fields.get("exec_id").map(String::as_str) == Some(id.as_str()))
        .collect();
    assert!(
        !for_exec.is_empty(),
        "expected structured tracing events for completed exec {id}"
    );
    for required_phase in [
        "admission_wait",
        "spawning",
        "running",
        "output_drain",
        "cleanup",
    ] {
        assert!(
            for_exec
                .iter()
                .any(|event| event.fields.get("phase").map(String::as_str) == Some(required_phase)),
            "missing structured log for phase `{required_phase}` in {for_exec:?}"
        );
    }
    assert!(
        for_exec.iter().any(|event| {
            event.fields.get("outcome").map(String::as_str) == Some("exited")
                && event.fields.contains_key("total_ms")
                && event.fields.contains_key("elapsed_ms")
        }),
        "missing completion log with outcome/total_ms/elapsed_ms in {for_exec:?}"
    );
    assert!(
        !events.iter().any(|event| {
            event
                .fields
                .values()
                .any(|value| value.contains(secret_stdout))
        }),
        "structured phase logs must never contain user stdout/secrets"
    );

    let timed_events: Vec<_> = events
        .iter()
        .filter(|event| event.fields.get("exec_id").map(String::as_str) == Some(timed_id.as_str()))
        .collect();
    assert!(
        timed_events.iter().any(|event| {
            event.level == tracing::Level::WARN
                && event.fields.get("outcome").map(String::as_str) == Some("timed_out")
                && event.fields.get("stuck_phase").map(String::as_str) == Some("admission_wait")
                && event.fields.contains_key("total_ms")
        }),
        "missing WARN timeout log with stuck_phase=admission_wait and total_ms in {timed_events:?}"
    );
}

#[tokio::test]
async fn resolve_spawn_race_retains_live_spawn_when_deadline_is_also_ready() {
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::sync::Arc;

    // Run multiple iterations so tokio::select! polls both branches first across
    // random branch selection: whenever SPAWN_STARTED has been published, the
    // live spawn result must NEVER be discarded as NotStarted.
    for _ in 0..32 {
        let gate = Arc::new(AtomicU8::new(super::launch::SPAWN_STARTED));
        let spawn = tokio::task::spawn_blocking(|| "live-child");
        // Ensure the blocking task is already completed before racing an already-elapsed deadline.
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(5)).await;
        let already_elapsed = Some(tokio::time::Instant::now());
        match super::launch::resolve_spawn_race(spawn, already_elapsed, Some(100), &gate).await {
            super::launch::SpawnRace::Finished(Ok("live-child")) => {}
            super::launch::SpawnRace::Finished(other) => {
                panic!("expected Finished(Ok(\"live-child\")), got {other:?}")
            }
            super::launch::SpawnRace::AbortedBeforeSpawn(ms) => {
                panic!("must not return AbortedBeforeSpawn({ms}) once SPAWN_STARTED is set")
            }
        }
    }

    // Conversely, when the blocking task is still before the pre-spawn gate,
    // deadline expiry atomically flips SPAWN_PENDING -> SPAWN_ABORTED and
    // prevents the command from ever starting.
    let gate = Arc::new(AtomicU8::new(super::launch::SPAWN_PENDING));
    let gate_bg = Arc::clone(&gate);
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let spawn = tokio::task::spawn_blocking(move || {
        let _ = release_rx.recv_timeout(Duration::from_secs(2));
        gate_bg
            .compare_exchange(
                super::launch::SPAWN_PENDING,
                super::launch::SPAWN_STARTED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    });
    let deadline = Some(tokio::time::Instant::now() + Duration::from_millis(20));
    match super::launch::resolve_spawn_race(spawn, deadline, Some(20), &gate).await {
        super::launch::SpawnRace::AbortedBeforeSpawn(20) => {}
        super::launch::SpawnRace::AbortedBeforeSpawn(other) => {
            panic!("expected AbortedBeforeSpawn(20), got {other}")
        }
        super::launch::SpawnRace::Finished(res) => {
            panic!("expected AbortedBeforeSpawn(20), got Finished({res:?})")
        }
    }
    assert_eq!(gate.load(Ordering::Acquire), super::launch::SPAWN_ABORTED);
    let _ = release_tx.send(());
}

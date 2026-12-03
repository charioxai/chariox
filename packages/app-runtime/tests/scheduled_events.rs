use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;

use chariox_app_runtime::scheduled_events::{
    CronSchedule, EventFilterExpr, ScheduleLimits, ScheduleSpec, ScheduledEventStore,
    UpsertFilterRuleRequest, UpsertScheduleRequest, DEFAULT_MAX_SCHEDULES_PER_INSTALLATION,
    DEFAULT_MIN_INTERVAL_MS, STAGE2_ATTESTATION_SCHEMA,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "chariox-sched-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn schedules_filters_missed_fires_and_stage2_attestation_persist_across_sqlite_reopen() {
    let tmp = TempDir::new("persist");
    let db_path = tmp.path().join("scheduled.sqlite");
    let attestation = format!("signatures/reviews/{STAGE2_ATTESTATION_SCHEMA}#sha256:abcd1234");
    let t0: i64 = 1_700_000_000_000;

    {
        let store = ScheduledEventStore::open(&db_path).unwrap();
        store
            .set_subscription_active("owner-1", "inst-github", true, t0)
            .unwrap();

        let sched = store
            .upsert_schedule(
                UpsertScheduleRequest {
                    owner_id: "owner-1".to_string(),
                    installation_id: "inst-github".to_string(),
                    schedule_id: "morning-digest".to_string(),
                    event_name: "digest.due".to_string(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    filter: Some(EventFilterExpr::Eq {
                        field: "channel".to_string(),
                        value: json!("daily"),
                    }),
                    enabled: true,
                    subscription_gated: true,
                    attestation_ref: Some(attestation.clone()),
                },
                t0,
            )
            .unwrap();
        assert_eq!(sched.next_fire_at_ms, t0 + 60_000);
        assert_eq!(sched.attestation_ref.as_deref(), Some(attestation.as_str()));

        // Fire after 3 missed slots so missed_fires & last_fired_at_ms are persisted.
        let due = store.poll_due_occurrences(t0 + 250_000).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].missed_fires_in_gap, 3);
        assert_eq!(due[0].slot_ms, t0 + 240_000);
        assert_eq!(due[0].next_fire_at_ms, t0 + 300_000);

        store
            .upsert_filter_rule(
                UpsertFilterRuleRequest {
                    owner_id: "owner-1".to_string(),
                    installation_id: "inst-github".to_string(),
                    rule_id: "pr-route".to_string(),
                    source_event: "github.pull_request".to_string(),
                    target_event: "workflow.pr_review".to_string(),
                    filter: EventFilterExpr::Eq {
                        field: "repository.full_name".to_string(),
                        value: json!("charioxai/chariox"),
                    },
                    enabled: true,
                    subscription_gated: true,
                    attestation_ref: Some(attestation.clone()),
                },
                t0,
            )
            .unwrap();
    }

    // Reopen fresh SQLite connection and verify all persisted state.
    let reopened = ScheduledEventStore::open(&db_path).unwrap();
    assert!(reopened
        .is_subscription_active("owner-1", "inst-github")
        .unwrap());

    let schedules = reopened.list_schedules("owner-1", "inst-github").unwrap();
    assert_eq!(schedules.len(), 1);
    assert_eq!(schedules[0].schedule_id, "morning-digest");
    assert_eq!(schedules[0].next_fire_at_ms, t0 + 300_000);
    assert_eq!(schedules[0].last_fired_at_ms, Some(t0 + 240_000));
    assert_eq!(schedules[0].missed_fires, 3);
    assert_eq!(
        schedules[0].attestation_ref.as_deref(),
        Some(attestation.as_str())
    );

    let rules = reopened
        .list_filter_rules("owner-1", "inst-github")
        .unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].rule_id, "pr-route");
    assert_eq!(
        rules[0].attestation_ref.as_deref(),
        Some(attestation.as_str())
    );

    // Invalid Stage 2 attestation references are cleanly rejected.
    for bad in ["", "has space", "../escape", "bad\x07ctrl"] {
        let err = reopened
            .upsert_schedule(
                UpsertScheduleRequest {
                    owner_id: "owner-1".to_string(),
                    installation_id: "inst-github".to_string(),
                    schedule_id: "bad-att".to_string(),
                    event_name: "tick".to_string(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    filter: None,
                    enabled: true,
                    subscription_gated: true,
                    attestation_ref: Some(bad.to_string()),
                },
                t0,
            )
            .unwrap_err();
        assert_eq!(err.code(), "INVALID_ATTESTATION_REF");
    }
}

#[test]
fn subscription_gating_blocks_dormant_apps_and_rearms_cleanly_without_burst() {
    let store = ScheduledEventStore::open_in_memory(ScheduleLimits {
        min_interval_ms: 1_000,
        ..ScheduleLimits::default()
    })
    .unwrap();
    let t0 = 10_000;

    // Register schedule and filter rule BEFORE activating subscription (dormant/unsubscribed).
    store
        .upsert_schedule(
            UpsertScheduleRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-dormant".to_string(),
                schedule_id: "hourly".to_string(),
                event_name: "sync.tick".to_string(),
                spec: ScheduleSpec::Interval { interval_ms: 1_000 },
                filter: None,
                enabled: true,
                subscription_gated: true,
                attestation_ref: None,
            },
            t0,
        )
        .unwrap();
    store
        .upsert_filter_rule(
            UpsertFilterRuleRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-dormant".to_string(),
                rule_id: "gh-pr".to_string(),
                source_event: "github.pull_request".to_string(),
                target_event: "app.pr".to_string(),
                filter: EventFilterExpr::Eq {
                    field: "action".to_string(),
                    value: json!("opened"),
                },
                enabled: true,
                subscription_gated: true,
                attestation_ref: None,
            },
            t0,
        )
        .unwrap();

    // Unsubscribed installation emits ZERO due occurrences and ZERO filtered matches!
    assert!(store.poll_due_occurrences(t0 + 50_000).unwrap().is_empty());
    let matches = store
        .evaluate_incoming_event(
            "owner-1",
            "github.pull_request",
            &json!({ "action": "opened" }),
        )
        .unwrap();
    assert!(
        matches.is_empty(),
        "unsubscribed installation must not match filtered events"
    );

    // Activate subscription at t0 + 50_500: stale schedule MUST re-arm strictly into the future
    // without bursting any overdue catch-up occurrence!
    store
        .set_subscription_active("owner-1", "inst-dormant", true, t0 + 50_500)
        .unwrap();
    assert!(
        store.poll_due_occurrences(t0 + 50_500).unwrap().is_empty(),
        "reactivating subscription must not emit catch-up burst"
    );
    let armed = store.list_schedules("owner-1", "inst-dormant").unwrap();
    assert!(armed[0].next_fire_at_ms > t0 + 50_500);
    assert_eq!(armed[0].next_fire_at_ms, t0 + 51_000);

    // At the next future slot, it fires cleanly once.
    let due = store.poll_due_occurrences(t0 + 51_000).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(
        due[0].occurrence_id,
        format!("sched:hourly:{}", t0 + 51_000)
    );
    assert_eq!(due[0].missed_fires_in_gap, 0);

    // Filtered events now match while subscribed.
    let matches = store
        .evaluate_incoming_event(
            "owner-1",
            "github.pull_request",
            &json!({ "action": "opened" }),
        )
        .unwrap();
    assert_eq!(matches.len(), 1);

    // Pausing (disabling) the schedule suppresses wakes, and re-enabling re-arms cleanly into future.
    store
        .set_schedule_enabled("owner-1", "inst-dormant", "hourly", false, t0 + 51_100)
        .unwrap();
    assert!(store.poll_due_occurrences(t0 + 80_500).unwrap().is_empty());
    store
        .set_schedule_enabled("owner-1", "inst-dormant", "hourly", true, t0 + 80_500)
        .unwrap();
    assert!(store.poll_due_occurrences(t0 + 80_500).unwrap().is_empty());
    let due = store.poll_due_occurrences(t0 + 81_000).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].slot_ms, t0 + 81_000);

    // Removing installation deletes schedules, rules, and standing cleanly.
    store
        .remove_installation("owner-1", "inst-dormant")
        .unwrap();
    assert!(store
        .list_schedules("owner-1", "inst-dormant")
        .unwrap()
        .is_empty());
    assert!(store
        .list_filter_rules("owner-1", "inst-dormant")
        .unwrap()
        .is_empty());
}

#[test]
fn downtime_coalescing_emits_at_most_one_idempotent_occurrence_for_interval_and_cron() {
    let store = ScheduledEventStore::open_in_memory(ScheduleLimits {
        min_interval_ms: 1_000,
        ..ScheduleLimits::default()
    })
    .unwrap();
    // Exact UTC minute boundary: 2026-01-05T08:00:00Z (Monday).
    let base_ms: i64 = 1_767_600_000_000;
    store
        .set_subscription_active("owner-1", "inst-1", true, base_ms)
        .unwrap();

    // 1) Interval schedule: jump forward by 10 intervals -> 1 coalesced occurrence, 9 missed.
    store
        .upsert_schedule(
            UpsertScheduleRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                schedule_id: "poll-1s".to_string(),
                event_name: "interval.tick".to_string(),
                spec: ScheduleSpec::Interval { interval_ms: 1_000 },
                filter: None,
                enabled: true,
                subscription_gated: true,
                attestation_ref: None,
            },
            base_ms,
        )
        .unwrap();

    let jump_ms = base_ms + 10_500;
    let first_poll = store.poll_due_occurrences(jump_ms).unwrap();
    assert_eq!(first_poll.len(), 1);
    assert_eq!(first_poll[0].slot_ms, base_ms + 10_000);
    assert_eq!(
        first_poll[0].occurrence_id,
        format!("sched:poll-1s:{}", base_ms + 10_000)
    );
    assert_eq!(first_poll[0].missed_fires_in_gap, 9);
    assert_eq!(first_poll[0].total_missed_fires, 9);
    assert_eq!(first_poll[0].next_fire_at_ms, base_ms + 11_000);

    // Polling again at the same timestamp is idempotent (emits 0 occurrences).
    assert!(store.poll_due_occurrences(jump_ms).unwrap().is_empty());

    // 2) Cron schedule (`*/5 * * * *`): jump forward 52 minutes (10 five-minute slots) -> 1 coalesced occurrence, 9 missed.
    store
        .upsert_schedule(
            UpsertScheduleRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                schedule_id: "every-5m".to_string(),
                event_name: "cron.tick".to_string(),
                spec: ScheduleSpec::Cron {
                    expr: "*/5 * * * *".to_string(),
                },
                filter: None,
                enabled: true,
                subscription_gated: true,
                attestation_ref: None,
            },
            base_ms,
        )
        .unwrap();

    // Disable poll-1s so we observe only every-5m.
    store
        .set_schedule_enabled("owner-1", "inst-1", "poll-1s", false, base_ms)
        .unwrap();

    // Slots in (base_ms, base_ms + 52m]: +5m, +10m, ..., +50m (10 slots => 9 skipped + 1 coalesced at +50m).
    let cron_due = store.poll_due_occurrences(base_ms + 52 * 60_000).unwrap();
    assert_eq!(cron_due.len(), 1);
    assert_eq!(cron_due[0].slot_ms, base_ms + 50 * 60_000);
    assert_eq!(
        cron_due[0].occurrence_id,
        format!("sched:every-5m:{}", base_ms + 50 * 60_000)
    );
    assert_eq!(cron_due[0].missed_fires_in_gap, 9);
    assert_eq!(cron_due[0].next_fire_at_ms, base_ms + 55 * 60_000);

    // Invalid cron expressions fail closed with INVALID_SCHEDULE.
    for bad_cron in [
        "* * *",
        "60 * * * *",
        "* 24 * * *",
        "0 0 31 2 *",
        "*/0 * * * *",
    ] {
        assert_eq!(
            CronSchedule::parse(bad_cron).unwrap_err().code(),
            "INVALID_SCHEDULE",
            "expected INVALID_SCHEDULE for {bad_cron:?}"
        );
    }
}

#[test]
fn deterministic_filters_match_github_events_and_reject_deep_or_malformed_expressions() {
    let store = ScheduledEventStore::open_in_memory(ScheduleLimits::default()).unwrap();
    let now = 1_700_000_000_000;
    store
        .set_subscription_active("owner-1", "inst-gh", true, now)
        .unwrap();

    // Standalone Event Generator independence: when no matching App rules exist, returns empty cleanly.
    assert!(store
        .evaluate_incoming_event(
            "owner-1",
            "security.urgent",
            &json!({ "severity": "critical" })
        )
        .unwrap()
        .is_empty());

    // Complex structured rule for GitHub PRs targeting main/release-* on charioxai/* repos (non-draft).
    let pr_filter = EventFilterExpr::All {
        clauses: vec![
            EventFilterExpr::Glob {
                field: "repository.full_name".to_string(),
                pattern: "charioxai/chariox*".to_string(),
            },
            EventFilterExpr::Any {
                clauses: vec![
                    EventFilterExpr::Eq {
                        field: "pull_request.base.ref".to_string(),
                        value: json!("main"),
                    },
                    EventFilterExpr::Prefix {
                        field: "pull_request.base.ref".to_string(),
                        prefix: "release/".to_string(),
                    },
                ],
            },
            EventFilterExpr::In {
                field: "action".to_string(),
                values: vec![
                    json!("opened"),
                    json!("synchronize"),
                    json!("ready_for_review"),
                ],
            },
            EventFilterExpr::Not {
                clause: Box::new(EventFilterExpr::Eq {
                    field: "pull_request.draft".to_string(),
                    value: json!(true),
                }),
            },
            EventFilterExpr::Exists {
                field: "pull_request.number".to_string(),
            },
        ],
    };

    store
        .upsert_filter_rule(
            UpsertFilterRuleRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-gh".to_string(),
                rule_id: "route-pr-review".to_string(),
                source_event: "github.pull_request".to_string(),
                target_event: "workflow.code_review".to_string(),
                filter: pr_filter,
                enabled: true,
                subscription_gated: true,
                attestation_ref: None,
            },
            now,
        )
        .unwrap();

    // Matching non-draft PR on charioxai/chariox -> release/v2.
    let hit = store
        .evaluate_incoming_event(
            "owner-1",
            "github.pull_request",
            &json!({
                "action": "opened",
                "repository": { "full_name": "charioxai/chariox-cloud" },
                "pull_request": { "number": 42, "draft": false, "base": { "ref": "release/v2" } }
            }),
        )
        .unwrap();
    assert_eq!(hit.len(), 1);
    assert_eq!(hit[0].target_event, "workflow.code_review");

    // Draft PR rejected by `not`.
    let miss_draft = store
        .evaluate_incoming_event(
            "owner-1",
            "github.pull_request",
            &json!({
                "action": "opened",
                "repository": { "full_name": "charioxai/chariox" },
                "pull_request": { "number": 42, "draft": true, "base": { "ref": "main" } }
            }),
        )
        .unwrap();
    assert!(miss_draft.is_empty());

    // Wrong repo rejected by `glob`.
    let miss_repo = store
        .evaluate_incoming_event(
            "owner-1",
            "github.pull_request",
            &json!({
                "action": "opened",
                "repository": { "full_name": "otherorg/other" },
                "pull_request": { "number": 42, "draft": false, "base": { "ref": "main" } }
            }),
        )
        .unwrap();
    assert!(miss_repo.is_empty());

    // Depth > 8 rejected with FILTER_TOO_DEEP.
    let mut deep = EventFilterExpr::Eq {
        field: "a".to_string(),
        value: json!(1),
    };
    for _ in 0..8 {
        deep = EventFilterExpr::Not {
            clause: Box::new(deep),
        };
    }
    let err = store
        .upsert_filter_rule(
            UpsertFilterRuleRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-gh".to_string(),
                rule_id: "too-deep".to_string(),
                source_event: "github.check_run".to_string(),
                target_event: "out".to_string(),
                filter: deep,
                enabled: true,
                subscription_gated: true,
                attestation_ref: None,
            },
            now,
        )
        .unwrap_err();
    assert_eq!(err.code(), "FILTER_TOO_DEEP");

    // Clause count > 64 rejected with FILTER_TOO_COMPLEX.
    let too_many = EventFilterExpr::Any {
        clauses: (0..65)
            .map(|i| EventFilterExpr::Eq {
                field: "id".to_string(),
                value: json!(i),
            })
            .collect(),
    };
    let err = store
        .upsert_filter_rule(
            UpsertFilterRuleRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-gh".to_string(),
                rule_id: "too-complex".to_string(),
                source_event: "github.check_run".to_string(),
                target_event: "out".to_string(),
                filter: too_many,
                enabled: true,
                subscription_gated: true,
                attestation_ref: None,
            },
            now,
        )
        .unwrap_err();
    assert_eq!(err.code(), "FILTER_TOO_COMPLEX");

    // Malformed field path, non-scalar value, and excessive glob wildcards rejected with INVALID_FILTER.
    for bad_filter in [
        EventFilterExpr::Eq {
            field: "bad..path".to_string(),
            value: json!(1),
        },
        EventFilterExpr::Eq {
            field: "obj".to_string(),
            value: json!({ "nested": true }),
        },
        EventFilterExpr::Glob {
            field: "name".to_string(),
            pattern: "a*b*c*d*e*f*g*h*i*j".to_string(),
        },
        EventFilterExpr::In {
            field: "x".to_string(),
            values: vec![],
        },
    ] {
        let err = store
            .upsert_filter_rule(
                UpsertFilterRuleRequest {
                    owner_id: "owner-1".to_string(),
                    installation_id: "inst-gh".to_string(),
                    rule_id: "bad".to_string(),
                    source_event: "github.check_run".to_string(),
                    target_event: "out".to_string(),
                    filter: bad_filter,
                    enabled: true,
                    subscription_gated: true,
                    attestation_ref: None,
                },
                now,
            )
            .unwrap_err();
        assert_eq!(err.code(), "INVALID_FILTER");
    }
}

#[test]
fn production_minimum_interval_and_per_installation_caps_are_enforced() {
    let store = ScheduledEventStore::open_in_memory(ScheduleLimits::default()).unwrap();
    let now = 1_700_000_000_000;

    // Interval below 60_000 ms floor is rejected with INTERVAL_TOO_SHORT.
    let err = store
        .upsert_schedule(
            UpsertScheduleRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-cap".to_string(),
                schedule_id: "too-fast".to_string(),
                event_name: "tick".to_string(),
                spec: ScheduleSpec::Interval {
                    interval_ms: DEFAULT_MIN_INTERVAL_MS - 1,
                },
                filter: None,
                enabled: true,
                subscription_gated: true,
                attestation_ref: None,
            },
            now,
        )
        .unwrap_err();
    assert_eq!(err.code(), "INTERVAL_TOO_SHORT");

    // Fill up to per-installation cap (32 schedules).
    for i in 0..DEFAULT_MAX_SCHEDULES_PER_INSTALLATION {
        store
            .upsert_schedule(
                UpsertScheduleRequest {
                    owner_id: "owner-1".to_string(),
                    installation_id: "inst-cap".to_string(),
                    schedule_id: format!("sched-{i}"),
                    event_name: "tick".to_string(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: DEFAULT_MIN_INTERVAL_MS,
                    },
                    filter: None,
                    enabled: true,
                    subscription_gated: true,
                    attestation_ref: None,
                },
                now,
            )
            .unwrap();
    }

    // 33rd distinct schedule is refused with SCHEDULE_LIMIT_EXCEEDED.
    let err = store
        .upsert_schedule(
            UpsertScheduleRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-cap".to_string(),
                schedule_id: "sched-overflow".to_string(),
                event_name: "tick".to_string(),
                spec: ScheduleSpec::Interval {
                    interval_ms: DEFAULT_MIN_INTERVAL_MS,
                },
                filter: None,
                enabled: true,
                subscription_gated: true,
                attestation_ref: None,
            },
            now,
        )
        .unwrap_err();
    assert_eq!(err.code(), "SCHEDULE_LIMIT_EXCEEDED");

    // Updating an existing schedule ID while at the cap still succeeds.
    store
        .upsert_schedule(
            UpsertScheduleRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-cap".to_string(),
                schedule_id: "sched-0".to_string(),
                event_name: "tick.updated".to_string(),
                spec: ScheduleSpec::Interval {
                    interval_ms: DEFAULT_MIN_INTERVAL_MS * 2,
                },
                filter: None,
                enabled: true,
                subscription_gated: true,
                attestation_ref: None,
            },
            now,
        )
        .unwrap();
}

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
                    enabled: true,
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
        assert_eq!(due[0].payload["scheduleId"], "morning-digest");
        assert_eq!(due[0].payload["missedFires"], 3);
        assert!(store
            .ack_occurrence(
                "owner-1",
                "inst-github",
                &due[0].occurrence_id,
                t0 + 250_001
            )
            .unwrap());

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
    assert!(reopened.list_pending_occurrences().unwrap().is_empty());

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
                    enabled: true,
                    attestation_ref: Some(bad.to_string()),
                },
                t0,
            )
            .unwrap_err();
        assert_eq!(err.code(), "INVALID_ATTESTATION_REF");
    }
}

#[test]
fn durable_outbox_redelivers_unacked_occurrence_across_restart_without_skip_or_duplication() {
    let tmp = TempDir::new("outbox-restart");
    let db_path = tmp.path().join("scheduled.sqlite");
    let t0: i64 = 1_700_000_000_000;

    let first_occ = {
        let store = ScheduledEventStore::open_with_limits(
            &db_path,
            ScheduleLimits {
                min_interval_ms: 1_000,
                ..ScheduleLimits::default()
            },
        )
        .unwrap();
        store
            .set_subscription_active("owner-1", "inst-durable", true, t0)
            .unwrap();
        store
            .upsert_schedule(
                UpsertScheduleRequest {
                    owner_id: "owner-1".to_string(),
                    installation_id: "inst-durable".to_string(),
                    schedule_id: "heartbeat".to_string(),
                    event_name: "heartbeat.due".to_string(),
                    spec: ScheduleSpec::Interval { interval_ms: 5_000 },
                    enabled: true,
                    attestation_ref: None,
                },
                t0,
            )
            .unwrap();

        // Poll commits next_fire_at_ms AND writes outbox atomically, then simulate crash BEFORE ack!
        let due = store.poll_due_occurrences(t0 + 5_000).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].slot_ms, t0 + 5_000);
        assert_eq!(due[0].next_fire_at_ms, t0 + 10_000);
        // Schedule has already advanced in SQLite, while occurrence remains unacked in outbox.
        assert_eq!(
            store.list_schedules("owner-1", "inst-durable").unwrap()[0].next_fire_at_ms,
            t0 + 10_000
        );
        due.into_iter().next().unwrap()
    };

    // Simulate kernel restart: reopen SQLite and poll again at the same timestamp (or slightly later).
    let reopened = ScheduledEventStore::open_with_limits(
        &db_path,
        ScheduleLimits {
            min_interval_ms: 1_000,
            ..ScheduleLimits::default()
        },
    )
    .unwrap();
    let redelivered = reopened.poll_due_occurrences(t0 + 6_000).unwrap();
    assert_eq!(
        redelivered.len(),
        1,
        "unacked occurrence must be redelivered after restart without skipping or duplicating"
    );
    assert_eq!(redelivered[0], first_occ);

    // Once durably acknowledged, subsequent polls return empty until the next slot arrives.
    assert!(reopened
        .ack_occurrence(
            "owner-1",
            "inst-durable",
            &first_occ.occurrence_id,
            t0 + 6_010
        )
        .unwrap());
    // Acking a second time is idempotent (returns false).
    assert!(!reopened
        .ack_occurrence(
            "owner-1",
            "inst-durable",
            &first_occ.occurrence_id,
            t0 + 6_020
        )
        .unwrap());
    assert!(reopened
        .poll_due_occurrences(t0 + 9_999)
        .unwrap()
        .is_empty());

    // Next slot fires cleanly once at t0 + 10_000.
    let next_due = reopened.poll_due_occurrences(t0 + 10_000).unwrap();
    assert_eq!(next_due.len(), 1);
    assert_eq!(next_due[0].slot_ms, t0 + 10_000);
}

#[test]
fn subscription_standing_blocks_absent_and_revoked_apps_and_rearms_cleanly_without_burst() {
    let store = ScheduledEventStore::open_in_memory(ScheduleLimits {
        min_interval_ms: 1_000,
        ..ScheduleLimits::default()
    })
    .unwrap();
    let t0 = 10_000;

    // Register schedule and filter rule with ABSENT subscription standing row.
    store
        .upsert_schedule(
            UpsertScheduleRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-dormant".to_string(),
                schedule_id: "hourly".to_string(),
                event_name: "sync.tick".to_string(),
                spec: ScheduleSpec::Interval { interval_ms: 1_000 },
                enabled: true,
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
                attestation_ref: None,
            },
            t0,
        )
        .unwrap();

    // Absent subscription emits ZERO due occurrences and ZERO filtered matches!
    assert!(store.poll_due_occurrences(t0 + 50_000).unwrap().is_empty());
    assert!(store
        .evaluate_incoming_event(
            "owner-1",
            "github.pull_request",
            &json!({ "action": "opened" }),
        )
        .unwrap()
        .is_empty());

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
    assert!(store
        .ack_occurrence(
            "owner-1",
            "inst-dormant",
            &due[0].occurrence_id,
            t0 + 51_001
        )
        .unwrap());

    // Filtered events now match while subscribed.
    let matches = store
        .evaluate_incoming_event(
            "owner-1",
            "github.pull_request",
            &json!({ "action": "opened" }),
        )
        .unwrap();
    assert_eq!(matches.len(), 1);

    // Revoking subscription immediately suppresses BOTH schedules and filter rules!
    store
        .set_subscription_active("owner-1", "inst-dormant", false, t0 + 51_500)
        .unwrap();
    assert!(
        store.poll_due_occurrences(t0 + 60_000).unwrap().is_empty(),
        "revoked subscription must suppress due schedules"
    );
    assert!(
        store
            .evaluate_incoming_event(
                "owner-1",
                "github.pull_request",
                &json!({ "action": "opened" }),
            )
            .unwrap()
            .is_empty(),
        "revoked subscription must suppress filtered events"
    );

    // Reactivating again re-arms strictly past now_ms without catch-up burst.
    store
        .set_subscription_active("owner-1", "inst-dormant", true, t0 + 60_500)
        .unwrap();
    assert!(store.poll_due_occurrences(t0 + 60_500).unwrap().is_empty());

    // Pausing (disabling) the schedule suppresses wakes, and re-enabling re-arms cleanly into future.
    store
        .set_schedule_enabled("owner-1", "inst-dormant", "hourly", false, t0 + 60_600)
        .unwrap();
    assert!(store.poll_due_occurrences(t0 + 80_500).unwrap().is_empty());
    store
        .set_schedule_enabled("owner-1", "inst-dormant", "hourly", true, t0 + 80_500)
        .unwrap();
    assert!(store.poll_due_occurrences(t0 + 80_500).unwrap().is_empty());
    let due = store.poll_due_occurrences(t0 + 81_000).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].slot_ms, t0 + 81_000);

    // Removing installation deletes schedules, outbox, rules, and standing cleanly.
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
    assert!(store.list_pending_occurrences().unwrap().is_empty());
}

#[test]
fn downtime_coalescing_emits_at_most_one_idempotent_occurrence_and_keeps_cron_on_exact_slot() {
    let store = ScheduledEventStore::open_in_memory(ScheduleLimits {
        min_interval_ms: 1_000,
        ..ScheduleLimits::default()
    })
    .unwrap();
    // Exact UTC minute boundary: 2026-01-05T08:00:00Z (Monday, even minute 0).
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
                enabled: true,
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

    // Acknowledge occurrence -> polling again at the same timestamp is idempotent (0 occurrences).
    assert!(store
        .ack_occurrence("owner-1", "inst-1", &first_poll[0].occurrence_id, jump_ms)
        .unwrap());
    assert!(store.poll_due_occurrences(jump_ms).unwrap().is_empty());

    // 2) Cron schedule (`*/5 * * * *`): jump forward 52 minutes -> 1 coalesced occurrence, 9 missed.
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
                enabled: true,
                attestation_ref: None,
            },
            base_ms,
        )
        .unwrap();

    store
        .set_schedule_enabled("owner-1", "inst-1", "poll-1s", false, base_ms)
        .unwrap();

    let cron_due = store.poll_due_occurrences(base_ms + 52 * 60_000).unwrap();
    assert_eq!(cron_due.len(), 1);
    assert_eq!(cron_due[0].slot_ms, base_ms + 50 * 60_000);
    assert_eq!(
        cron_due[0].occurrence_id,
        format!("sched:every-5m:{}", base_ms + 50 * 60_000)
    );
    assert_eq!(cron_due[0].missed_fires_in_gap, 9);
    assert_eq!(cron_due[0].next_fire_at_ms, base_ms + 55 * 60_000);
    assert!(store
        .ack_occurrence(
            "owner-1",
            "inst-1",
            &cron_due[0].occurrence_id,
            base_ms + 52 * 60_000
        )
        .unwrap());
    store
        .set_schedule_enabled("owner-1", "inst-1", "every-5m", false, base_ms)
        .unwrap();

    // 3) Cron coalescing across > 5 years of downtime (`*/2 * * * *`, > 1,300,000 slots!)
    //    ending on an ODD minute: MUST land on an exact EVEN minute <= now_ms with exact missed count!
    store
        .upsert_schedule(
            UpsertScheduleRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                schedule_id: "every-2m".to_string(),
                event_name: "cron.even".to_string(),
                spec: ScheduleSpec::Cron {
                    expr: "*/2 * * * *".to_string(),
                },
                enabled: true,
                attestation_ref: None,
            },
            base_ms,
        )
        .unwrap();

    // 5 years + 3 minutes + 17 seconds -> odd minute (minute 3)!
    let five_years_ms: i64 = (5 * 365 + 1) * 86_400_000;
    let far_future_odd_ms = base_ms + five_years_ms + 3 * 60_000 + 17_000;
    let far_due = store.poll_due_occurrences(far_future_odd_ms).unwrap();
    assert_eq!(far_due.len(), 1);
    let expected_slot_ms = base_ms + five_years_ms + 2 * 60_000;
    assert_eq!(
        far_due[0].slot_ms, expected_slot_ms,
        "coalesced cron slot must land on an exact matching even minute"
    );
    assert_eq!(
        (far_due[0].slot_ms / 60_000) % 2,
        0,
        "slot minute must match */2"
    );
    assert_eq!(far_due[0].next_fire_at_ms, expected_slot_ms + 2 * 60_000);
    // First due slot was base_ms + 2m; slots in [base_ms + 2m, expected_slot_ms) = five_years / 2m.
    let expected_missed = (five_years_ms / 120_000) as u64;
    assert!(
        expected_missed > 1_300_000,
        "must exceed the legacy 1,000,000-tick cap"
    );
    assert_eq!(far_due[0].missed_fires_in_gap, expected_missed);
    assert!(!far_due[0].missed_fires_truncated);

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
fn deterministic_filters_match_github_events_wildcards_exact_numbers_and_reject_bad_asts() {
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

    // Wildcard '*' precedence over literal '*' in event string: pattern `*a` MUST match `*ba`!
    let glob_star = EventFilterExpr::Glob {
        field: "tag".to_string(),
        pattern: "*a".to_string(),
    };
    assert!(glob_star.matches(&json!({ "tag": "*ba" })));
    assert!(glob_star.matches(&json!({ "tag": "*a" })));
    assert!(glob_star.matches(&json!({ "tag": "a" })));
    assert!(!glob_star.matches(&json!({ "tag": "*b" })));
    let glob_mid = EventFilterExpr::Glob {
        field: "tag".to_string(),
        pattern: "a*b".to_string(),
    };
    assert!(glob_mid.matches(&json!({ "tag": "a*xb" })));

    // Exact mixed-number equality: NEVER alias 2^53 + 1 (9007199254740993) with 9007199254740992.0!
    let eq_float = EventFilterExpr::Eq {
        field: "id".to_string(),
        value: json!(9007199254740992.0_f64),
    };
    let in_float = EventFilterExpr::In {
        field: "id".to_string(),
        values: vec![json!(9007199254740992.0_f64)],
    };
    assert!(
        !eq_float.matches(&json!({ "id": 9007199254740993_i64 })),
        "eq must not alias 2^53+1 with 2^53.0"
    );
    assert!(
        !in_float.matches(&json!({ "id": 9007199254740993_i64 })),
        "in must not alias 2^53+1 with 2^53.0"
    );
    assert!(eq_float.matches(&json!({ "id": 9007199254740992_i64 })));
    assert!(in_float.matches(&json!({ "id": 9007199254740992_i64 })));

    let eq_int = EventFilterExpr::Eq {
        field: "id".to_string(),
        value: json!(9007199254740993_i64),
    };
    assert!(!eq_int.matches(&json!({ "id": 9007199254740992.0_f64 })));
    assert!(eq_int.matches(&json!({ "id": 9007199254740993_i64 })));

    // Also test u64::MAX vs 2^64 as f64, and normal integral float 42 vs 42.0 / 42.5.
    let eq_u64_max = EventFilterExpr::Eq {
        field: "id".to_string(),
        value: json!(u64::MAX),
    };
    assert!(!eq_u64_max.matches(&json!({ "id": 18446744073709551616.0_f64 })));
    let eq_42 = EventFilterExpr::Eq {
        field: "n".to_string(),
        value: json!(42),
    };
    assert!(eq_42.matches(&json!({ "n": 42.0 })));
    assert!(!eq_42.matches(&json!({ "n": 42.5 })));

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
                attestation_ref: None,
            },
            now,
        )
        .unwrap();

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
                enabled: true,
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
                    enabled: true,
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
                enabled: true,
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
                enabled: true,
                attestation_ref: None,
            },
            now,
        )
        .unwrap();
}

#[test]
fn schedule_id_length_boundary_bounds_derived_occurrence_id_within_128_bytes() {
    use chariox_app_runtime::scheduled_events::MAX_SCHEDULE_ID_LEN;

    let store = ScheduledEventStore::open_in_memory(ScheduleLimits::default()).unwrap();
    let now: i64 = 1_700_000_000_000;
    store
        .set_subscription_active("owner-1", "inst-len", true, now)
        .unwrap();

    // Exact maximum (96 bytes) MUST succeed and produce an occurrence/wake ID <= 128 bytes.
    let max_ok = "s".repeat(MAX_SCHEDULE_ID_LEN);
    store
        .upsert_schedule(
            UpsertScheduleRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-len".to_string(),
                schedule_id: max_ok.clone(),
                event_name: "tick".to_string(),
                spec: ScheduleSpec::Interval {
                    interval_ms: DEFAULT_MIN_INTERVAL_MS,
                },
                enabled: true,
                attestation_ref: None,
            },
            now,
        )
        .unwrap();
    let due = store
        .poll_due_occurrences(now + DEFAULT_MIN_INTERVAL_MS as i64)
        .unwrap();
    assert_eq!(due.len(), 1);
    assert!(
        due[0].occurrence_id.len() <= 128,
        "derived occurrence/wake ID {} bytes must stay <= 128 bytes",
        due[0].occurrence_id.len()
    );

    // 97 bytes and 110 bytes MUST be rejected at registration time (and dry-run validation).
    for bad_len in [MAX_SCHEDULE_ID_LEN + 1, 110] {
        let req = UpsertScheduleRequest {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-len".to_string(),
            schedule_id: "s".repeat(bad_len),
            event_name: "tick".to_string(),
            spec: ScheduleSpec::Interval {
                interval_ms: DEFAULT_MIN_INTERVAL_MS,
            },
            enabled: true,
            attestation_ref: None,
        };
        assert_eq!(
            store
                .validate_schedule_request(&req, now)
                .unwrap_err()
                .code(),
            "INVALID_SCHEDULE"
        );
        assert_eq!(
            store.upsert_schedule(req, now).unwrap_err().code(),
            "INVALID_SCHEDULE"
        );
    }
}

#[test]
fn explicit_route_association_preserves_ordinary_filter_prefixed_routes() {
    use chariox_app_runtime::scheduled_events::RouteFilterDecision;

    let store = ScheduledEventStore::open_in_memory(ScheduleLimits::default()).unwrap();
    let now: i64 = 1_700_000_000_000;
    store
        .set_subscription_active("owner-1", "inst-route", true, now)
        .unwrap();

    // Ordinary route legitimately named `filter:deploy` with NO associated rule MUST NOT be filtered.
    assert_eq!(
        store
            .evaluate_rule_for_route(
                "owner-1",
                "inst-route",
                "filter:deploy",
                "github.push",
                &json!({ "ref": "refs/heads/main" }),
            )
            .unwrap(),
        RouteFilterDecision::NotFiltered
    );

    // Explicitly associate a filter rule with `filter:urgent-pr`.
    let saved = store
        .upsert_filter_rule_with_route(
            UpsertFilterRuleRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-route".to_string(),
                rule_id: "urgent-pr".to_string(),
                source_event: "github.pull_request".to_string(),
                target_event: "received".to_string(),
                filter: EventFilterExpr::Eq {
                    field: "priority".to_string(),
                    value: json!("high"),
                },
                enabled: true,
                attestation_ref: None,
            },
            Some("filter:urgent-pr"),
            now,
        )
        .unwrap();
    assert_eq!(saved.route_id.as_deref(), Some("filter:urgent-pr"));

    // Matching payload -> Matched; non-matching -> Suppressed; ordinary `filter:deploy` -> still NotFiltered!
    assert!(matches!(
        store
            .evaluate_rule_for_route(
                "owner-1",
                "inst-route",
                "filter:urgent-pr",
                "github.pull_request",
                &json!({ "priority": "high" }),
            )
            .unwrap(),
        RouteFilterDecision::Matched(_)
    ));
    assert_eq!(
        store
            .evaluate_rule_for_route(
                "owner-1",
                "inst-route",
                "filter:urgent-pr",
                "github.pull_request",
                &json!({ "priority": "low" }),
            )
            .unwrap(),
        RouteFilterDecision::Suppressed
    );
    assert_eq!(
        store
            .evaluate_rule_for_route(
                "owner-1",
                "inst-route",
                "filter:deploy",
                "github.pull_request",
                &json!({ "priority": "low" }),
            )
            .unwrap(),
        RouteFilterDecision::NotFiltered
    );
}

#[test]
fn subscription_standing_and_lifecycle_standing_are_independent_and_route_cleanup_works() {
    use chariox_app_runtime::scheduled_events::{
        validate_schedule_event_schema, LifecycleStanding, RouteFilterDecision,
    };

    let store = ScheduledEventStore::open_in_memory(ScheduleLimits {
        min_interval_ms: 1_000,
        ..ScheduleLimits::default()
    })
    .unwrap();
    let now: i64 = 1_760_000_000_000;

    // Initialize Stage 1 lifecycle standing -> active = true, lifecycle = Allowed.
    let s1 = store
        .set_lifecycle_standing("owner-1", "inst-1", LifecycleStanding::Allowed, true, now)
        .unwrap();
    assert!(s1.active);
    assert_eq!(s1.lifecycle_standing, LifecycleStanding::Allowed);
    assert!(s1.is_eligible());

    store
        .upsert_schedule(
            UpsertScheduleRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                schedule_id: "hb".to_string(),
                event_name: "scheduled_tick".to_string(),
                spec: ScheduleSpec::Interval {
                    interval_ms: 10_000,
                },
                enabled: true,
                attestation_ref: None,
            },
            now,
        )
        .unwrap();

    // UserStopped suspends eligibility while preserving subscription `active = true`.
    let stopped = store
        .set_lifecycle_standing(
            "owner-1",
            "inst-1",
            LifecycleStanding::UserStopped,
            true,
            now + 5_000,
        )
        .unwrap();
    assert!(stopped.active);
    assert_eq!(stopped.lifecycle_standing, LifecycleStanding::UserStopped);
    assert!(!stopped.is_eligible());
    assert!(store.poll_due_occurrences(now + 60_000).unwrap().is_empty());

    // Lifting UserStopped -> Allowed restores eligibility and re-arms stale schedules with zero burst!
    let resumed = store
        .set_lifecycle_standing(
            "owner-1",
            "inst-1",
            LifecycleStanding::Allowed,
            true,
            now + 60_000,
        )
        .unwrap();
    assert!(resumed.active);
    assert!(resumed.is_eligible());
    assert!(
        store.poll_due_occurrences(now + 60_000).unwrap().is_empty(),
        "re-arming after UserStopped must not burst"
    );
    let fired = store.poll_due_occurrences(now + 70_000).unwrap();
    assert_eq!(fired.len(), 1);

    // Terminal failure settlement removes the occurrence from pending outbox and records reason.
    assert!(store
        .settle_occurrence_failed(
            "owner-1",
            "inst-1",
            &fired[0].occurrence_id,
            "incompatible_event_schema",
            now + 70_000,
        )
        .unwrap());
    assert!(store.list_pending_occurrences().unwrap().is_empty());
    let failed = store
        .list_terminal_failed_occurrences("owner-1", "inst-1")
        .unwrap();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].reason, "incompatible_event_schema");

    // Explicitly revoke subscription: subsequent lifecycle Allowed MUST NOT re-enable it!
    let revoked = store
        .set_subscription_active("owner-1", "inst-1", false, now + 75_000)
        .unwrap();
    assert!(!revoked.active);
    assert!(!revoked.is_eligible());
    let after_start = store
        .set_lifecycle_standing(
            "owner-1",
            "inst-1",
            LifecycleStanding::Allowed,
            true,
            now + 80_000,
        )
        .unwrap();
    assert!(
        !after_start.active,
        "lifecycle Allowed must never undo subscription revocation"
    );
    assert!(!after_start.is_eligible());
    assert!(store
        .poll_due_occurrences(now + 120_000)
        .unwrap()
        .is_empty());

    // Structural AST schema validation rejects const/enum/maximum/minimum>0/pattern/combinators
    // narrowing dynamic schedule fields, and accepts valid unrestricted integer/boolean schemas.
    assert!(validate_schedule_event_schema(&json!({
        "type": "object",
        "properties": { "slotMs": { "const": 1760000000000_i64 } }
    }))
    .is_err());
    assert!(validate_schedule_event_schema(&json!({
        "type": "object",
        "properties": { "totalMissedFires": { "type": "integer", "maximum": 100 } }
    }))
    .is_err());
    assert!(validate_schedule_event_schema(&json!({
        "type": "object",
        "properties": { "missedFires": { "enum": [0, 1] } }
    }))
    .is_err());
    assert!(validate_schedule_event_schema(&json!({
        "type": "object",
        "properties": { "missedFires": { "type": "integer", "minimum": 1 } }
    }))
    .is_err());
    assert!(validate_schedule_event_schema(&json!({
        "type": "object",
        "properties": { "occurrenceId": { "type": "string", "pattern": "^fixed$" } }
    }))
    .is_err());
    // Draft-7 `dependencies` on an otherwise closed schema declaring all 8 fields MUST be rejected!
    assert!(validate_schedule_event_schema(&json!({
        "type": "object",
        "additionalProperties": false,
        "required": [
            "scheduleId",
            "occurrenceId",
            "eventName",
            "slotMs",
            "firedAtMs",
            "missedFires",
            "totalMissedFires",
            "missedFiresTruncated"
        ],
        "properties": {
            "scheduleId": { "type": "string" },
            "occurrenceId": { "type": "string" },
            "eventName": { "type": "string" },
            "slotMs": { "type": "integer" },
            "firedAtMs": { "type": "integer" },
            "missedFires": { "type": "integer", "minimum": 0 },
            "totalMissedFires": { "type": "integer", "minimum": 0 },
            "missedFiresTruncated": { "type": "boolean" }
        },
        "dependencies": {
            "slotMs": {
                "properties": {
                    "totalMissedFires": { "maximum": 50000 }
                }
            }
        }
    }))
    .is_err());
    assert!(validate_schedule_event_schema(&json!({
        "type": "object",
        "properties": {
            "scheduleId": { "type": "string" },
            "occurrenceId": { "type": "string" },
            "eventName": { "type": "string" },
            "slotMs": { "type": "integer" },
            "firedAtMs": { "type": "integer" },
            "missedFires": { "type": "integer", "minimum": 0 },
            "totalMissedFires": { "type": "integer", "minimum": 0 },
            "missedFiresTruncated": { "type": "boolean" }
        }
    }))
    .is_ok());

    // Route deletion and route_instance_id mismatch both clean up stale filter rules cleanly.
    store
        .set_subscription_active("owner-1", "inst-1", true, now + 130_000)
        .unwrap();
    store
        .upsert_filter_rule_with_route_instance(
            UpsertFilterRuleRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                rule_id: "reuse".to_string(),
                source_event: "github.push".to_string(),
                target_event: "received".to_string(),
                filter: EventFilterExpr::Eq {
                    field: "priority".to_string(),
                    value: json!("high"),
                },
                enabled: true,
                attestation_ref: None,
            },
            Some("filter:reuse"),
            Some("inst-v1"),
            false,
            now + 130_000,
        )
        .unwrap();
    assert_eq!(
        store
            .evaluate_rule_for_route_instance(
                "owner-1",
                "inst-1",
                "filter:reuse",
                Some("inst-v1"),
                "github.push",
                &json!({ "priority": "low" }),
            )
            .unwrap(),
        RouteFilterDecision::Suppressed
    );
    // Mismatched route instance ID (e.g. route removed & recreated after failed cleanup) MUST
    // return NotFiltered and purge the stale rule automatically!
    assert_eq!(
        store
            .evaluate_rule_for_route_instance(
                "owner-1",
                "inst-1",
                "filter:reuse",
                Some("inst-v2"),
                "github.push",
                &json!({ "priority": "low" }),
            )
            .unwrap(),
        RouteFilterDecision::NotFiltered
    );
    assert!(store
        .list_filter_rules("owner-1", "inst-1")
        .unwrap()
        .is_empty());
}

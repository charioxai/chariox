// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use rusqlite::Connection;
use serde_json::json;

use crate::app::{DaemonApp, KernelSessionService};
use crate::config::DaemonConfig;
use crate::durable_snapshot::{DurableSnapshotScheduler, DurableSnapshotSources};
use crate::durable_state::{DurableCheckpointEntity, DurableKernelStateStore};
use crate::history::SessionHistoryEntryKind;
use crate::provider::AgentPermissionLevel;
use crate::session::{CollaborationLevel, CreateSessionRequest, SessionInvite};

fn room_notices(app: &DaemonApp, room_id: &str) -> Vec<String> {
    app.operational_history_store()
        .load_session_history_entries(room_id, None)
        .unwrap()
        .into_iter()
        .filter(|entry| entry.kind == SessionHistoryEntryKind::Notice)
        .map(|entry| entry.text)
        .collect()
}

fn raw_event_payload(db_path: &std::path::Path, sequence: u64) -> Option<String> {
    let conn = Connection::open(db_path).unwrap();
    conn.query_row(
        "SELECT payload_json FROM durable_state_events WHERE sequence = ?1",
        [sequence as i64],
        |row| row.get::<_, String>(0),
    )
    .ok()
}

fn corrupt_event_payload(db_path: &std::path::Path, sequence: u64, raw: &str) {
    let conn = Connection::open(db_path).unwrap();
    conn.execute(
        "UPDATE durable_state_events SET payload_json = ?1 WHERE sequence = ?2",
        rusqlite::params![raw, sequence as i64],
    )
    .unwrap();
}

#[test]
fn damaged_record_at_front_middle_and_end_keeps_machine_starting_and_disk_untouched() {
    for position in ["front", "middle", "end"] {
        let config = DaemonConfig::for_tests();
        let (room_a, room_b, damaged_seq, bad_raw) = {
            let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
            let store = app.durable_state_store();
            let mut svc = KernelSessionService::new(&mut app);
            let front_seq = if position == "front" {
                Some(
                    store
                        .append_event(
                            "session.activity.updated",
                            Some("early-room".into()),
                            json!({}),
                        )
                        .unwrap()
                        .sequence,
                )
            } else {
                None
            };
            let (a, _) = svc
                .create_session(CreateSessionRequest::new("alpha", "alpha"))
                .unwrap();
            let middle_seq = if position == "middle" {
                Some(
                    store
                        .append_event(
                            "session.activity.updated",
                            Some(a.id().to_string()),
                            json!({ "last_activity_at_ms": 12345 }),
                        )
                        .unwrap()
                        .sequence,
                )
            } else {
                None
            };
            let (b, _) = svc
                .create_session(CreateSessionRequest::new("beta", "beta"))
                .unwrap();
            let end_seq = if position == "end" {
                Some(
                    store
                        .append_event(
                            "session.activity.updated",
                            Some(a.id().to_string()),
                            json!({ "last_activity_at_ms": 99999 }),
                        )
                        .unwrap()
                        .sequence,
                )
            } else {
                None
            };
            let seq = front_seq.or(middle_seq).or(end_seq).unwrap();
            let bad = "{truncated-json";
            (a.id().to_string(), b.id().to_string(), seq, bad)
        };
        corrupt_event_payload(&config.durable_state_path(), damaged_seq, bad_raw);

        let app = DaemonApp::bootstrap(config.clone()).unwrap_or_else(|e| {
            panic!("start must succeed with damaged record at {position}: {e}")
        });
        assert!(
            app.sessions().has_session(&room_a),
            "{position}: room A restored"
        );
        assert!(
            app.sessions().has_session(&room_b),
            "{position}: room B restored"
        );
        assert_eq!(
            raw_event_payload(&config.durable_state_path(), damaged_seq).as_deref(),
            Some(bad_raw),
            "{position}: damaged record must stay untouched on disk"
        );
        let snap = app.durable_state_store().startup_set_aside().snapshot();
        assert_eq!(snap.damaged_total, 1, "{position}: {snap:?}");
        assert_eq!(snap.unknown_kind_total, 0, "{position}: {snap:?}");

        if position != "front" {
            let notices_a = room_notices(&app, &room_a);
            assert_eq!(
                notices_a.len(),
                1,
                "{position}: one plain sentence on room A: {notices_a:?}"
            );
            assert!(
                notices_a[0].contains("could not be read"),
                "{position}: plain sentence: {:?}",
                notices_a[0]
            );
            assert!(
                !notices_a[0].contains("durable_state_events")
                    && !notices_a[0].contains("payload_json"),
                "{position}: no internal names in user notice: {:?}",
                notices_a[0]
            );
            assert!(
                room_notices(&app, &room_b).is_empty(),
                "{position}: healthy room B gets no warning notice"
            );
        }
    }
}

#[test]
fn middle_damage_then_work_in_other_room_and_checkpoint_then_repair_recovers_everything() {
    let config = DaemonConfig::for_tests();
    let (room_a, room_b, middle_seq, original_payload) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (a, _) = svc
            .create_session(CreateSessionRequest::new("alpha", "alpha"))
            .unwrap();
        let mut pinned_a = a.clone();
        pinned_a.set_pinned(true);
        let mid = store
            .append_event(
                "session.updated",
                Some(a.id().to_string()),
                json!({ "session": pinned_a, "reason": "pin_alpha" }),
            )
            .unwrap();
        let (b, _) = svc
            .create_session(CreateSessionRequest::new("beta", "beta"))
            .unwrap();
        let orig = raw_event_payload(&config.durable_state_path(), mid.sequence).unwrap();
        (a.id().to_string(), b.id().to_string(), mid.sequence, orig)
    };

    // Corrupt Room A's middle pin record before Start 1.
    corrupt_event_payload(&config.durable_state_path(), middle_seq, "{broken-pin");

    // Start 1: boot succeeds, Room A is not pinned (middle record set aside),
    // do real work in Room B, and attempt checkpoints.
    {
        let app = DaemonApp::bootstrap(config.clone()).expect("Start 1 succeeds");
        assert!(app.sessions().has_session(&room_a));
        assert!(app.sessions().has_session(&room_b));
        assert!(!app.sessions().get_session(&room_a).unwrap().pinned());
        assert!(app.durable_state_store().has_startup_set_aside_records());

        // Work in Room B persists normally as a new durable event.
        let mut pinned_b = app.sessions().get_session(&room_b).unwrap();
        pinned_b.set_pinned(true);
        app.durable_state_store()
            .append_event(
                "session.updated",
                Some(room_b.clone()),
                json!({ "session": pinned_b, "reason": "work_in_beta" }),
            )
            .unwrap();

        // Trigger both manual snapshot and periodic checkpoint scheduler.
        app.save_durable_state_snapshot().unwrap();
        let scheduler = DurableSnapshotScheduler::new(
            config.daemon_id.clone(),
            DurableSnapshotSources {
                durable_state: app.durable_state_store(),
                sessions: app.session_state_store(),
                agents: app.agents.clone(),
                slices: app.slices(),
                metaagent_events: app.metaagent_events.clone(),
                prompts: app.prompt_state_owner.clone(),
            },
            1,
        );
        let tick = scheduler.tick_once().unwrap();
        assert!(
            !tick.wrote_snapshot,
            "checkpoint must not overwrite or advance past set-aside records"
        );
    }

    // Verify Room A's damaged record is still untouched on disk after Stop 1,
    // and survives a second degraded restart after Room B's work + checkpoint attempt.
    assert_eq!(
        raw_event_payload(&config.durable_state_path(), middle_seq).as_deref(),
        Some("{broken-pin")
    );
    {
        let app_degraded_2 =
            DaemonApp::bootstrap(config.clone()).expect("second degraded restart succeeds");
        assert!(app_degraded_2.sessions().has_session(&room_a));
        assert!(app_degraded_2
            .sessions()
            .get_session(&room_b)
            .unwrap()
            .pinned());
        assert!(app_degraded_2
            .durable_state_store()
            .has_startup_set_aside_records());
        assert_eq!(
            raw_event_payload(&config.durable_state_path(), middle_seq).as_deref(),
            Some("{broken-pin")
        );
    }

    // Repair Room A's record by hand in SQLite.
    corrupt_event_payload(&config.durable_state_path(), middle_seq, &original_payload);

    // Start 2: BOTH Room A's repaired pin AND Room B's post-Start-1 work are restored!
    let app2 = DaemonApp::bootstrap(config).expect("Start 2 after manual repair succeeds");
    assert!(!app2.durable_state_store().has_startup_set_aside_records());
    assert!(
        app2.sessions().get_session(&room_a).unwrap().pinned(),
        "Room A's repaired middle record must replay again"
    );
    assert!(
        app2.sessions().get_session(&room_b).unwrap().pinned(),
        "Room B's work done during degraded Start 1 must survive"
    );
}

#[test]
fn damaged_permission_and_sharing_records_fail_closed_with_plain_sentence() {
    let config = DaemonConfig::for_tests();
    let (room_id, agent_id, revoke_seq, share_seq) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, mut agent) = svc
            .create_session(CreateSessionRequest::new("shared-room", "shared-room"))
            .unwrap();
        let mut shared = app.sessions().get_session(room.id()).unwrap();
        shared.add_member(
            "guest-user",
            Some(shared.owner_user_id().to_string()),
            CollaborationLevel::Full,
        );
        shared.add_invite(SessionInvite::new(
            "invite-1",
            room.id(),
            shared.owner_user_id(),
            100,
            None,
            None,
            CollaborationLevel::Full,
        ));
        store
            .append_event(
                "session.updated",
                Some(room.id().to_string()),
                json!({ "session": shared, "reason": "share_room" }),
            )
            .unwrap();

        agent.grant_mcp("calendar-mcp");
        agent.set_permission_level_override(Some(AgentPermissionLevel::Yolo));
        store
            .append_event(
                "agent.updated",
                Some(agent.id().to_string()),
                json!({ "agent": agent, "source": "grant_mcp" }),
            )
            .unwrap();

        // Later revocation & sharing removal events become unreadable on disk.
        let revoke = store
            .append_event("agent.mcp_revoked", Some(agent.id().to_string()), json!({}))
            .unwrap();
        let share = store
            .append_event("session.updated", Some(room.id().to_string()), json!({}))
            .unwrap();
        (
            room.id().to_string(),
            agent.id().to_string(),
            revoke.sequence,
            share.sequence,
        )
    };
    corrupt_event_payload(&config.durable_state_path(), revoke_seq, "{bad-revoke");
    corrupt_event_payload(&config.durable_state_path(), share_seq, "{bad-share");

    let app = DaemonApp::bootstrap(config.clone()).expect("must start failing permissions closed");
    let room = app.sessions().get_session(&room_id).unwrap();
    let agent = app.agents.get_agent(&agent_id).unwrap();
    assert!(
        agent.mcp_grants().is_empty(),
        "damaged mcp_revoked must never leave MCP grant open: {:?}",
        agent.mcp_grants()
    );
    assert!(
        !room.has_member("guest-user"),
        "damaged session.updated must close non-owner guest access"
    );
    assert!(
        room.invites().is_empty(),
        "damaged session.updated must close open invites"
    );
    let notices = room_notices(&app, &room_id);
    assert_eq!(notices.len(), 1);
    assert!(
        notices[0].contains("access or sharing") && notices[0].contains("kept closed"),
        "plain access fail-closed sentence expected, got: {:?}",
        notices[0]
    );
    // Original damaged rows remain untouched on disk.
    assert_eq!(
        raw_event_payload(&config.durable_state_path(), revoke_seq).as_deref(),
        Some("{bad-revoke")
    );
}

#[test]
fn damaged_closure_and_deletion_records_do_not_silently_revive() {
    let config = DaemonConfig::for_tests();
    let (room_id, agent_id, del_agent_seq, end_room_seq) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, agent) = svc
            .create_session(CreateSessionRequest::new("closing-room", "closing-room"))
            .unwrap();
        let del = store
            .append_event("agent.deleted", Some(agent.id().to_string()), json!({}))
            .unwrap();
        let ended = store
            .append_event("session.ended", Some(room.id().to_string()), json!({}))
            .unwrap();
        (
            room.id().to_string(),
            agent.id().to_string(),
            del.sequence,
            ended.sequence,
        )
    };
    corrupt_event_payload(&config.durable_state_path(), del_agent_seq, "{bad-del");
    corrupt_event_payload(&config.durable_state_path(), end_room_seq, "{bad-end");

    let app = DaemonApp::bootstrap(config.clone()).expect("must start on damaged closure records");
    assert!(
        app.agents.get_agent(&agent_id).is_err(),
        "agent with damaged agent.deleted must not come back to life"
    );
    let notices = room_notices(&app, &room_id);
    assert_eq!(notices.len(), 1, "Room must be clearly marked: {notices:?}");
    assert!(notices[0].contains("could not be read"));
    assert_eq!(
        raw_event_payload(&config.durable_state_path(), end_room_seq).as_deref(),
        Some("{bad-end")
    );
}

#[test]
fn unknown_newer_version_kinds_are_set_aside_and_counted_without_user_error() {
    let config = DaemonConfig::for_tests();
    let (room_id, unknown_seq) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, _) = svc
            .create_session(CreateSessionRequest::new("future-room", "future-room"))
            .unwrap();
        let evt = store
            .append_event(
                "future.feature.recorded",
                Some(room.id().to_string()),
                json!({ "session_id": room.id(), "v": 99 }),
            )
            .unwrap();
        store
            .save_entity_checkpoint(
                &config.daemon_id,
                evt.sequence,
                vec![
                    DurableCheckpointEntity {
                        kind: "sessions".into(),
                        id: room.id().to_string(),
                        payload_json: serde_json::to_string(&room).unwrap(),
                    },
                    DurableCheckpointEntity {
                        kind: "future_widgets".into(),
                        id: "widget-1".into(),
                        payload_json: json!({ "session_id": room.id(), "x": 1 }).to_string(),
                    },
                ],
            )
            .unwrap();
        // Also append another unknown event AFTER the checkpoint so both checkpoint and replay see one.
        let after = store
            .append_event(
                "future.feature.after_checkpoint",
                Some(room.id().to_string()),
                json!({ "session_id": room.id(), "v": 100 }),
            )
            .unwrap();
        (room.id().to_string(), after.sequence)
    };

    let app = DaemonApp::bootstrap(config.clone()).expect("unknown newer kinds must boot cleanly");
    assert!(app.sessions().has_session(&room_id));
    let snap = app.durable_state_store().startup_set_aside().snapshot();
    assert_eq!(
        snap.damaged_total, 0,
        "unknown kinds are not damage: {snap:?}"
    );
    assert_eq!(
        snap.unknown_kind_total, 2,
        "checkpoint + replay unknown kinds counted: {snap:?}"
    );
    assert!(
        room_notices(&app, &room_id).is_empty(),
        "unknown kinds from a newer version must never show an error notice to the person"
    );
    assert!(raw_event_payload(&config.durable_state_path(), unknown_seq).is_some());
}

#[test]
fn damaged_checkpoint_entity_and_legacy_old_database_still_boot_other_rooms() {
    let config = DaemonConfig::for_tests();
    let (healthy_id, broken_id) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let mut svc = KernelSessionService::new(&mut app);
        let (healthy, _) = svc
            .create_session(CreateSessionRequest::new("healthy", "healthy"))
            .unwrap();
        let (broken, _) = svc
            .create_session(CreateSessionRequest::new("broken", "broken"))
            .unwrap();
        // Simulate an older-format database with an unscoped legacy checkpoint table
        // containing one healthy Room and one corrupted Room row, plus a damaged
        // retired_sessions row and a damaged legacy snapshot row.
        let conn = Connection::open(config.durable_state_path()).unwrap();
        conn.execute(
            "INSERT INTO durable_state_checkpoint_manifest(sequence, timestamp_ms)
             VALUES (100, 1000)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO durable_state_checkpoint_entities(entity_kind, entity_id, checkpoint_sequence, payload_json)
             VALUES ('sessions', ?1, 100, ?2)",
            rusqlite::params![healthy.id(), serde_json::to_string(&healthy).unwrap()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO durable_state_checkpoint_entities(entity_kind, entity_id, checkpoint_sequence, payload_json)
             VALUES ('sessions', ?1, 100, '{corrupt-old-checkpoint-row')",
            rusqlite::params![broken.id()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO durable_state_snapshots(sequence, timestamp_ms, payload_json)
             VALUES (101, 1001, '{corrupt-legacy-snapshot')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO retired_sessions(owner_id, session_id, project_id, payload)
             VALUES (?1, 'retired-corrupt-1', 'proj-1', '{corrupt-retired-session')",
            rusqlite::params![&config.daemon_id],
        )
        .unwrap();
        (healthy.id().to_string(), broken.id().to_string())
    };

    let app = DaemonApp::bootstrap(config.clone()).expect("old DB with one corrupt entity boots");
    assert!(app.sessions().has_session(&healthy_id));
    assert!(!app.sessions().has_session(&broken_id));
    let snap = app.durable_state_store().startup_set_aside().snapshot();
    assert!(snap.damaged_total >= 3, "{snap:?}");
    // Corrupt rows remain untouched in SQLite (both checkpoint and retired_sessions).
    let conn = Connection::open(config.durable_state_path()).unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM durable_state_checkpoint_entities WHERE entity_id = ?1",
            [&broken_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
    let retired_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM retired_sessions WHERE session_id = 'retired-corrupt-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(retired_count, 1);
}

#[test]
fn big_history_resilient_replay_prints_overhead_comparison() {
    let config = DaemonConfig::for_tests();
    {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let mut room_ids = Vec::new();
        for i in 0..10 {
            let (room, _) = svc
                .create_session(CreateSessionRequest::new(
                    format!("perf-room-{i}"),
                    format!("perf-room-{i}"),
                ))
                .unwrap();
            room_ids.push(room.id().to_string());
        }
        for i in 0..1_500_u64 {
            let rid = &room_ids[(i as usize) % room_ids.len()];
            store
                .append_event(
                    "session.activity.updated",
                    Some(rid.clone()),
                    json!({ "last_activity_at_ms": 1_000_000 + i }),
                )
                .unwrap();
        }
    }
    let store = DurableKernelStateStore::open(config.durable_state_path()).unwrap();
    let mut strict_us = Vec::new();
    let mut resilient_us = Vec::new();
    // Warm up once.
    let _ = crate::app::durable_runtime_state::replay::check_durable_replay_with_mode(
        &config.daemon_id,
        &store,
        false,
    )
    .unwrap();
    for round in 0..9 {
        if round % 2 == 0 {
            let t0 = std::time::Instant::now();
            crate::app::durable_runtime_state::replay::check_durable_replay_with_mode(
                &config.daemon_id,
                &store,
                false,
            )
            .unwrap();
            strict_us.push(t0.elapsed().as_micros());

            let t1 = std::time::Instant::now();
            crate::app::durable_runtime_state::replay::check_durable_replay_with_mode(
                &config.daemon_id,
                &store,
                true,
            )
            .unwrap();
            resilient_us.push(t1.elapsed().as_micros());
        } else {
            let t1 = std::time::Instant::now();
            crate::app::durable_runtime_state::replay::check_durable_replay_with_mode(
                &config.daemon_id,
                &store,
                true,
            )
            .unwrap();
            resilient_us.push(t1.elapsed().as_micros());

            let t0 = std::time::Instant::now();
            crate::app::durable_runtime_state::replay::check_durable_replay_with_mode(
                &config.daemon_id,
                &store,
                false,
            )
            .unwrap();
            strict_us.push(t0.elapsed().as_micros());
        }
        assert!(!store.has_startup_set_aside_records());
    }
    strict_us.sort_unstable();
    resilient_us.sort_unstable();
    eprintln!(
        "ROW3248_REPLAY_BENCH: strict_median_us={} resilient_median_us={} delta_pct={:.2}%",
        strict_us[4],
        resilient_us[4],
        ((resilient_us[4] as f64 - strict_us[4] as f64) / (strict_us[4].max(1) as f64)) * 100.0
    );
}

#[test]
fn fatal_wrong_database_user_version_still_stops_startup() {
    let config = DaemonConfig::for_tests();
    {
        let _app = DaemonApp::bootstrap(config.clone()).unwrap();
    }
    let conn = Connection::open(config.durable_state_path()).unwrap();
    conn.pragma_update(None, "user_version", 99_i32).unwrap();
    drop(conn);

    let err = DaemonApp::bootstrap(config)
        .err()
        .expect("wrong database version must still stop startup");
    assert!(!err.to_string().is_empty());
}

#[test]
fn damaged_newest_session_and_profile_updates_keep_last_readable_updates() {
    let config = DaemonConfig::for_tests();
    let (room_id, agent_id, bad_session_seq, bad_profile_seq) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, mut agent) = svc
            .create_session(CreateSessionRequest::new("alpha", "alpha"))
            .unwrap();

        // Healthy intermediate Room update: rename to "beta-renamed" and pin it.
        let mut renamed = room.clone();
        renamed.set_alias(Some("beta-renamed".into()));
        renamed.set_pinned(true);
        store
            .append_event(
                "session.updated",
                Some(room.id().to_string()),
                json!({ "session": renamed, "reason": "rename_room" }),
            )
            .unwrap();

        // Healthy intermediate agent runtime profile update: switch model to "model-b".
        agent.set_model(Some("model-b".into()));
        agent.set_permission_level_override(Some(AgentPermissionLevel::Yolo));
        store
            .append_event(
                "agent.runtime_profile_updated",
                Some(agent.id().to_string()),
                json!({ "agent": agent }),
            )
            .unwrap();

        // Later updates for both subjects become unreadable on disk (one truncated JSON,
        // one valid JSON with invalid schema).
        let bad_session = store
            .append_event("session.updated", Some(room.id().to_string()), json!({}))
            .unwrap();
        let bad_profile = store
            .append_event(
                "agent.runtime_profile_updated",
                Some(agent.id().to_string()),
                json!({ "agent": { "broken": true } }),
            )
            .unwrap();
        (
            room.id().to_string(),
            agent.id().to_string(),
            bad_session.sequence,
            bad_profile.sequence,
        )
    };
    corrupt_event_payload(
        &config.durable_state_path(),
        bad_session_seq,
        "{truncated-latest-session",
    );

    let app = DaemonApp::bootstrap(config.clone())
        .expect("startup must recover last readable updates when newest update is damaged");
    let room = app.sessions().get_session(&room_id).unwrap();
    assert_eq!(
        room.alias(),
        Some("beta-renamed"),
        "healthy Room rename before damaged newest update must be preserved"
    );
    assert!(
        room.pinned(),
        "healthy Room pin before damaged newest update must be preserved"
    );

    let agent = app.agents.get_agent(&agent_id).unwrap();
    assert_eq!(
        agent.model(),
        Some("model-b"),
        "healthy agent runtime profile before damaged newest update must be preserved"
    );
    assert_eq!(
        agent.permission_level_override(),
        Some(AgentPermissionLevel::Required),
        "fail-closed permission restriction must still apply after recovering prior profile"
    );

    let notices = room_notices(&app, &room_id);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("could not be read"));
    assert_eq!(
        raw_event_payload(&config.durable_state_path(), bad_session_seq).as_deref(),
        Some("{truncated-latest-session")
    );
    assert!(raw_event_payload(&config.durable_state_path(), bad_profile_seq).is_some());
}

#[test]
fn damaged_session_update_after_end_or_delete_does_not_reopen_or_resurrect_room() {
    let config = DaemonConfig::for_tests();
    let (ended_id, deleted_id, bad_after_end_seq, bad_after_delete_seq) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (ended_room, _) = svc
            .create_session(CreateSessionRequest::new("ended-room", "ended-room"))
            .unwrap();
        let (deleted_room, _) = svc
            .create_session(CreateSessionRequest::new("deleted-room", "deleted-room"))
            .unwrap();

        // Healthy open `session.updated` before each terminal event.
        let mut open_ended = ended_room.clone();
        open_ended.set_alias(Some("was-open".into()));
        store
            .append_event(
                "session.updated",
                Some(ended_room.id().to_string()),
                json!({ "session": open_ended, "reason": "rename_room" }),
            )
            .unwrap();
        let mut open_deleted = deleted_room.clone();
        open_deleted.set_alias(Some("was-alive".into()));
        store
            .append_event(
                "session.updated",
                Some(deleted_room.id().to_string()),
                json!({ "session": open_deleted, "reason": "rename_room" }),
            )
            .unwrap();

        // Intervening terminal events: end one Room, delete the other.
        svc.end_session(ended_room.id()).unwrap();
        store
            .append_event(
                "session.deleted",
                Some(deleted_room.id().to_string()),
                json!({ "session": deleted_room }),
            )
            .unwrap();

        // Later damaged `session.updated` after each terminal event.
        let bad_after_end = store
            .append_event(
                "session.updated",
                Some(ended_room.id().to_string()),
                json!({}),
            )
            .unwrap();
        let bad_after_delete = store
            .append_event(
                "session.updated",
                Some(deleted_room.id().to_string()),
                json!({}),
            )
            .unwrap();
        (
            ended_room.id().to_string(),
            deleted_room.id().to_string(),
            bad_after_end.sequence,
            bad_after_delete.sequence,
        )
    };
    corrupt_event_payload(
        &config.durable_state_path(),
        bad_after_end_seq,
        "{broken-end",
    );
    corrupt_event_payload(
        &config.durable_state_path(),
        bad_after_delete_seq,
        "{broken-del",
    );

    let app = DaemonApp::bootstrap(config).expect("startup succeeds with damaged trailing updates");
    assert!(
        !app.sessions().has_session(&ended_id),
        "replaying a prior session.updated before session.ended must never reopen the ended Room"
    );
    assert!(
        !app.sessions().has_session(&deleted_id),
        "replaying a prior session.updated before session.deleted must never resurrect the deleted Room"
    );
}

#[test]
fn damaged_snapshot_session_and_agent_records_set_missed_closure_and_access_guards() {
    let config = DaemonConfig::for_tests();
    let (healthy_id, broken_room_id, broken_agent_room_id) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let mut svc = KernelSessionService::new(&mut app);
        let (healthy, _) = svc
            .create_session(CreateSessionRequest::new("healthy-snap", "healthy-snap"))
            .unwrap();
        let (broken_room, _) = svc
            .create_session(CreateSessionRequest::new("broken-snap", "broken-snap"))
            .unwrap();
        let (agent_room, _) = svc
            .create_session(CreateSessionRequest::new("agent-snap", "agent-snap"))
            .unwrap();
        let conn = Connection::open(config.durable_state_path()).unwrap();
        let snapshot_json = json!({
            "daemon_id": &config.daemon_id,
            "sessions": [
                healthy,
                { "id": broken_room.id(), "broken_room": true },
                agent_room
            ],
            "agents": [
                { "id": "agent-bad-snap", "session_id": agent_room.id(), "broken_agent": true }
            ]
        });
        conn.execute(
            "INSERT INTO durable_state_snapshots(sequence, timestamp_ms, payload_json)
             VALUES (500, 5000, ?1)",
            rusqlite::params![snapshot_json.to_string()],
        )
        .unwrap();
        (
            healthy.id().to_string(),
            broken_room.id().to_string(),
            agent_room.id().to_string(),
        )
    };

    let app = DaemonApp::bootstrap(config).expect("damaged snapshot entries set aside cleanly");
    assert!(app.sessions().has_session(&healthy_id));
    let snap = app.durable_state_store().startup_set_aside().snapshot();
    let broken_room_info = snap
        .affected_rooms
        .get(&broken_room_id)
        .expect("damaged snapshot Room must be tracked");
    assert!(broken_room_info.missed_closure);
    assert!(broken_room_info.missed_access_change);
    let agent_room_info = snap
        .affected_rooms
        .get(&broken_agent_room_id)
        .expect("damaged snapshot agent must track its Room");
    assert!(agent_room_info.missed_closure);
    assert!(agent_room_info.missed_access_change);
    let notices = room_notices(&app, &broken_agent_room_id);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(
        notices[0].contains("access or sharing"),
        "expected access-closed notice for damaged snapshot agent: {notices:?}"
    );
}

#[test]
fn interleaved_agent_rename_survives_recovered_prior_profile_update() {
    let config = DaemonConfig::for_tests();
    let (agent_id, bad_profile_seq) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (_, mut agent) = svc
            .create_session(CreateSessionRequest::new("alpha", "alpha"))
            .unwrap();

        // Sequence A: healthy runtime profile update with the original alias.
        agent.set_alias(Some("original-alias".into()));
        agent.set_model(Some("model-b".into()));
        agent.set_permission_level_override(Some(AgentPermissionLevel::Yolo));
        store
            .append_event(
                "agent.runtime_profile_updated",
                Some(agent.id().to_string()),
                json!({ "agent": agent }),
            )
            .unwrap();

        // Sequence B: intervening agent rename recorded as `agent.updated`.
        agent.set_alias(Some("renamed-after-profile".into()));
        store
            .append_event(
                "agent.updated",
                Some(agent.id().to_string()),
                json!({ "agent": agent }),
            )
            .unwrap();

        // Sequence C: later runtime profile update becomes unreadable on disk.
        let bad_profile = store
            .append_event(
                "agent.runtime_profile_updated",
                Some(agent.id().to_string()),
                json!({}),
            )
            .unwrap();
        (agent.id().to_string(), bad_profile.sequence)
    };
    corrupt_event_payload(
        &config.durable_state_path(),
        bad_profile_seq,
        "{truncated-profile-after-rename",
    );

    let app = DaemonApp::bootstrap(config.clone())
        .expect("startup must recover prior profile update at its original replay position");
    let agent = app.agents.get_agent(&agent_id).unwrap();
    assert_eq!(
        agent.alias(),
        Some("renamed-after-profile"),
        "intervening agent.updated rename must not be clobbered by earlier profile recovery"
    );
    assert_eq!(
        agent.model(),
        Some("model-b"),
        "earlier readable runtime profile update must still be restored"
    );
    assert_eq!(
        agent.permission_level_override(),
        Some(AgentPermissionLevel::Required),
        "fail-closed permission restriction from the damaged newest profile update must still apply"
    );
    assert_eq!(
        raw_event_payload(&config.durable_state_path(), bad_profile_seq).as_deref(),
        Some("{truncated-profile-after-rename")
    );
}

#[test]
fn answered_interaction_and_unknown_kind_do_not_mark_room_or_stop_checkpoints() {
    let config = DaemonConfig::for_tests();
    let (room_id, future_evt_seq) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, _) = svc
            .create_session(CreateSessionRequest::new("answered-room", "answered-room"))
            .unwrap();
        // Daily non-replay event kind written by main (`interaction.answered`).
        store
            .append_event(
                "interaction.answered",
                Some(room.id().to_string()),
                json!({ "session_id": room.id(), "interaction_id": "ix-1" }),
            )
            .unwrap();
        let checkpoint_seq = store.latest_event_sequence().unwrap();
        store
            .save_entity_checkpoint(
                &config.daemon_id,
                checkpoint_seq,
                vec![
                    DurableCheckpointEntity {
                        kind: "sessions".into(),
                        id: room.id().to_string(),
                        payload_json: serde_json::to_string(&room).unwrap(),
                    },
                    DurableCheckpointEntity {
                        kind: "future_widgets".into(),
                        id: "widget-1".into(),
                        payload_json: json!({ "v": 99 }).to_string(),
                    },
                ],
            )
            .unwrap();
        // Also append another `interaction.answered` plus a genuinely unknown future event kind
        // AFTER the checkpoint.
        store
            .append_event(
                "interaction.answered",
                Some(room.id().to_string()),
                json!({ "session_id": room.id(), "interaction_id": "ix-2" }),
            )
            .unwrap();
        let future_evt = store
            .append_event(
                "future.version.unknown_event",
                Some(room.id().to_string()),
                json!({ "session_id": room.id(), "v": 2 }),
            )
            .unwrap();
        (room.id().to_string(), future_evt.sequence)
    };

    let app = DaemonApp::bootstrap(config.clone()).expect("restart succeeds cleanly");
    let store = app.durable_state_store();
    assert!(
        !store.has_startup_set_aside_records(),
        "ordinary non-replay events and unknown newer-version kinds must not pause checkpoints"
    );
    assert!(
        !store.is_room_set_aside(&room_id),
        "unknown or non-replay kinds must never mark a Room"
    );
    let snap = store.startup_set_aside().snapshot();
    assert_eq!(snap.damaged_total, 0, "{snap:?}");
    // Exactly 2 unknown records: `future_widgets` in checkpoint + `future.version.unknown_event`;
    // `interaction.answered` must NOT be counted as unknown.
    assert_eq!(snap.unknown_kind_total, 2, "{snap:?}");

    // Write another ordinary Room update and verify a checkpoint is actually written.
    let mut updated = app.sessions().get_session(&room_id).unwrap();
    updated.set_pinned(true);
    store
        .append_event(
            "session.updated",
            Some(room_id.clone()),
            json!({ "session": updated, "reason": "pin_after_restart" }),
        )
        .unwrap();
    let scheduler = DurableSnapshotScheduler::new(
        config.daemon_id.clone(),
        DurableSnapshotSources {
            durable_state: app.durable_state_store(),
            sessions: app.session_state_store(),
            agents: app.agents.clone(),
            slices: app.slices(),
            metaagent_events: app.metaagent_events.clone(),
            prompts: app.prompt_state_owner.clone(),
        },
        1,
    );
    let tick = scheduler.tick_once().unwrap();
    assert!(
        tick.wrote_snapshot,
        "checkpoints must keep running after ordinary and unknown-kind events"
    );

    // Both the unknown event row and the unknown checkpoint entity row must remain on disk.
    assert!(raw_event_payload(&config.durable_state_path(), future_evt_seq).is_some());
    let conn = Connection::open(config.durable_state_path()).unwrap();
    let widget_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM durable_state_owner_checkpoint_entities
             WHERE owner_id = ?1 AND entity_kind = 'future_widgets' AND entity_id = 'widget-1'",
            rusqlite::params![&config.daemon_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        widget_count, 1,
        "writing a new checkpoint must keep unknown newer-version checkpoint entities on disk"
    );
}

#[test]
fn marked_room_still_reconciles_running_turn_on_restart() {
    let config = DaemonConfig::for_tests();
    let (room_id, bad_seq) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, _) = svc
            .create_session(CreateSessionRequest::new(
                "reconcile-room",
                "reconcile-room",
            ))
            .unwrap();
        let wf = app
            .sessions_mut()
            .create_workflow(room.id(), Some("reconcile-wf".into()))
            .unwrap();
        let mut running_session = app.sessions().get_session(room.id()).unwrap();
        running_session.set_active_provider_run(Some("provider-run-before-crash".into()));
        let mut run = crate::session::WorkflowRun::new(
            "run-orphaned-on-crash",
            wf.id(),
            "endpoint-1",
            "node-1",
            Some("running when kernel crashed".into()),
            None,
            Vec::new(),
            Vec::new(),
        );
        run.set_status(crate::session::WorkflowRunStatus::Running);
        running_session.create_workflow_run(run);
        store
            .append_event(
                "session.updated",
                Some(room.id().to_string()),
                json!({ "session": &running_session, "reason": "provider_turn_started" }),
            )
            .unwrap();
        store
            .persist_workflow_runtime_transition(&running_session, "workflow_run_started")
            .unwrap();

        // Mark this Room with one damaged event so startup sets it aside.
        let bad = store
            .append_event(
                "session.activity.updated",
                Some(room.id().to_string()),
                json!({}),
            )
            .unwrap();
        (room.id().to_string(), bad.sequence)
    };
    corrupt_event_payload(&config.durable_state_path(), bad_seq, "{corrupt-activity");

    let app = DaemonApp::bootstrap(config.clone())
        .expect("startup succeeds and reconciles marked Room's running turn");
    assert!(app.durable_state_store().is_room_set_aside(&room_id));
    let session = app.sessions().get_session(&room_id).unwrap();
    assert!(
        session.active_provider_run_id().is_none(),
        "an active provider run in a marked Room must be reconciled on restart, not left running forever"
    );
    let reconciled_run = session
        .workflow_runs()
        .iter()
        .find(|r| r.id() == "run-orphaned-on-crash")
        .expect("orphaned workflow run must remain visible after reconciliation");
    assert_eq!(
        reconciled_run.status(),
        crate::session::WorkflowRunStatus::Stopped,
        "an orphaned running workflow run in a marked Room must be settled on restart"
    );
    assert_eq!(
        raw_event_payload(&config.durable_state_path(), bad_seq).as_deref(),
        Some("{corrupt-activity")
    );
}

#[test]
fn ordinary_update_on_access_closed_room_preserves_members_invites_and_permissions_on_disk() {
    let config = DaemonConfig::for_tests();
    let (room_id, agent_id, revoke_seq, revoke_orig, share_seq, share_orig) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, mut agent) = svc
            .create_session(CreateSessionRequest::new(
                "keep-disk-access",
                "keep-disk-access",
            ))
            .unwrap();
        let mut shared = app.sessions().get_session(room.id()).unwrap();
        shared.add_member(
            "guest-user",
            Some(shared.owner_user_id().to_string()),
            CollaborationLevel::Full,
        );
        shared.add_invite(SessionInvite::new(
            "invite-1",
            room.id(),
            shared.owner_user_id(),
            100,
            None,
            None,
            CollaborationLevel::Full,
        ));
        store
            .append_event(
                "session.updated",
                Some(room.id().to_string()),
                json!({ "session": shared, "reason": "share_room" }),
            )
            .unwrap();

        agent.grant_mcp("calendar-mcp");
        agent.set_permission_level_override(Some(AgentPermissionLevel::Yolo));
        store
            .append_event(
                "agent.updated",
                Some(agent.id().to_string()),
                json!({ "agent": agent, "source": "grant_mcp" }),
            )
            .unwrap();

        let revoke = store
            .append_event(
                "agent.mcp_revoked",
                Some(agent.id().to_string()),
                json!({ "agent": agent, "mcp": "unrelated-mcp" }),
            )
            .unwrap();
        let share = store
            .append_event(
                "session.updated",
                Some(room.id().to_string()),
                json!({ "session": shared, "reason": "later_touch" }),
            )
            .unwrap();
        let revoke_orig = raw_event_payload(&config.durable_state_path(), revoke.sequence).unwrap();
        let share_orig = raw_event_payload(&config.durable_state_path(), share.sequence).unwrap();
        (
            room.id().to_string(),
            agent.id().to_string(),
            revoke.sequence,
            revoke_orig,
            share.sequence,
            share_orig,
        )
    };
    corrupt_event_payload(&config.durable_state_path(), revoke_seq, "{bad-revoke");
    corrupt_event_payload(&config.durable_state_path(), share_seq, "{bad-share");

    // Degraded Start 1: closed in memory, then perform ordinary Room & agent updates.
    {
        let app = DaemonApp::bootstrap(config.clone()).expect("degraded start succeeds");
        let mut room = app.sessions().get_session(&room_id).unwrap();
        let mut agent = app.agents.get_agent(&agent_id).unwrap();
        assert!(!room.has_member("guest-user"));
        assert!(room.invites().is_empty());
        assert!(agent.mcp_grants().is_empty());

        room.set_alias(Some("renamed-while-degraded".into()));
        room.set_pinned(true);
        app.durable_state_store()
            .append_event(
                "session.updated",
                Some(room_id.clone()),
                json!({ "session": room, "reason": "rename_room" }),
            )
            .unwrap();

        agent.set_alias(Some("agent-renamed-while-degraded".into()));
        app.durable_state_store()
            .append_event(
                "agent.updated",
                Some(agent_id.clone()),
                json!({ "agent": agent, "source": "alias_agent" }),
            )
            .unwrap();

        // In-memory state remains closed after the ordinary updates.
        assert!(!app
            .sessions()
            .get_session(&room_id)
            .unwrap()
            .has_member("guest-user"));
        assert!(app
            .agents
            .get_agent(&agent_id)
            .unwrap()
            .mcp_grants()
            .is_empty());
    }

    // Repair the two corrupted records on disk and restart cleanly.
    corrupt_event_payload(&config.durable_state_path(), revoke_seq, &revoke_orig);
    corrupt_event_payload(&config.durable_state_path(), share_seq, &share_orig);

    let repaired = DaemonApp::bootstrap(config).expect("repaired start succeeds");
    assert!(!repaired
        .durable_state_store()
        .has_startup_set_aside_records());
    let room = repaired.sessions().get_session(&room_id).unwrap();
    assert_eq!(room.alias(), Some("renamed-while-degraded"));
    assert!(room.pinned());
    assert!(
        room.has_member("guest-user"),
        "ordinary update on an access-closed Room must not wipe stored members on disk"
    );
    assert_eq!(
        room.invites().len(),
        1,
        "ordinary update on an access-closed Room must not wipe stored invites on disk"
    );

    let agent = repaired.agents.get_agent(&agent_id).unwrap();
    assert_eq!(agent.alias(), Some("agent-renamed-while-degraded"));
    assert!(
        agent.mcp_grants().iter().any(|g| g == "calendar-mcp"),
        "ordinary update on a restricted agent must not wipe stored MCP grants on disk: {:?}",
        agent.mcp_grants()
    );
    assert_eq!(
        agent.permission_level_override(),
        Some(AgentPermissionLevel::Yolo),
        "ordinary update on a restricted agent must not wipe stored permission override on disk"
    );
}

#[test]
fn second_start_without_repair_after_rename_keeps_agent_and_room_restricted() {
    let config = DaemonConfig::for_tests();
    let (room_id, agent_id, revoke_seq, revoke_orig, share_seq, share_orig) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, mut agent) = svc
            .create_session(CreateSessionRequest::new(
                "re-restrict-room",
                "re-restrict-room",
            ))
            .unwrap();
        let mut shared = app.sessions().get_session(room.id()).unwrap();
        shared.add_member(
            "guest-user",
            Some(shared.owner_user_id().to_string()),
            CollaborationLevel::Full,
        );
        shared.add_invite(SessionInvite::new(
            "invite-1",
            room.id(),
            shared.owner_user_id(),
            100,
            None,
            None,
            CollaborationLevel::Full,
        ));
        store
            .append_event(
                "session.updated",
                Some(room.id().to_string()),
                json!({ "session": shared, "reason": "share_room" }),
            )
            .unwrap();

        agent.grant_mcp("calendar-mcp");
        agent.grant_extension(crate::extension::ExtensionGrant::app("helper-app"));
        agent.set_permission_level_override(Some(AgentPermissionLevel::Yolo));
        store
            .append_event(
                "agent.updated",
                Some(agent.id().to_string()),
                json!({ "agent": agent, "source": "grant_initial" }),
            )
            .unwrap();

        let revoke = store
            .append_event(
                "agent.mcp_revoked",
                Some(agent.id().to_string()),
                json!({ "agent": agent, "capability_name": "unrelated-mcp" }),
            )
            .unwrap();
        let share = store
            .append_event(
                "session.updated",
                Some(room.id().to_string()),
                json!({ "session": shared, "reason": "later_touch" }),
            )
            .unwrap();
        let revoke_orig = raw_event_payload(&config.durable_state_path(), revoke.sequence).unwrap();
        let share_orig = raw_event_payload(&config.durable_state_path(), share.sequence).unwrap();
        (
            room.id().to_string(),
            agent.id().to_string(),
            revoke.sequence,
            revoke_orig,
            share.sequence,
            share_orig,
        )
    };
    corrupt_event_payload(&config.durable_state_path(), revoke_seq, "{bad-revoke");
    corrupt_event_payload(&config.durable_state_path(), share_seq, "{bad-share");

    // Degraded Start 1: rename both the Room and the agent, writing ordinary updates after the
    // damaged records (these carry preserved grants/members on disk so repair restores them).
    {
        let app = DaemonApp::bootstrap(config.clone()).expect("degraded start 1 succeeds");
        let mut room = app.sessions().get_session(&room_id).unwrap();
        let mut agent = app.agents.get_agent(&agent_id).unwrap();
        assert!(!room.has_member("guest-user"));
        assert!(room.invites().is_empty());
        assert!(agent.mcp_grants().is_empty());

        room.set_alias(Some("room-renamed".into()));
        app.durable_state_store()
            .append_event(
                "session.updated",
                Some(room_id.clone()),
                json!({ "session": room, "reason": "rename_room" }),
            )
            .unwrap();

        agent.set_alias(Some("agent-renamed".into()));
        app.durable_state_store()
            .append_event(
                "agent.updated",
                Some(agent_id.clone()),
                json!({ "agent": agent, "source": "alias_agent" }),
            )
            .unwrap();
    }

    // Degraded Start 2 WITHOUT repairing the damaged records: the later rename record at M > N
    // must NOT reopen the revoked MCP grant or closed Room access.
    {
        let second = DaemonApp::bootstrap(config.clone()).expect("degraded start 2 succeeds");
        assert!(second.durable_state_store().has_startup_set_aside_records());
        let room = second.sessions().get_session(&room_id).unwrap();
        assert_eq!(room.alias(), Some("room-renamed"));
        assert!(
            !room.has_member("guest-user"),
            "second start without repair must keep Room extra access closed after later rename"
        );
        assert!(room.invites().is_empty());

        let agent = second.agents.get_agent(&agent_id).unwrap();
        assert_eq!(agent.alias(), Some("agent-renamed"));
        assert!(
            agent.mcp_grants().is_empty(),
            "second start without repair must keep damaged agent.mcp_revoked grant revoked after later rename: {:?}",
            agent.mcp_grants()
        );
        assert!(
            agent.extension_grants().iter().any(|g| {
                g.kind == crate::extension::ExtensionKind::App && g.name == "helper-app"
            }),
            "non-MCP grants untouched by damaged agent.mcp_revoked stay present"
        );
    }

    // Repair and restart: stored access and MCP grant come back along with both renames.
    corrupt_event_payload(&config.durable_state_path(), revoke_seq, &revoke_orig);
    corrupt_event_payload(&config.durable_state_path(), share_seq, &share_orig);

    let repaired = DaemonApp::bootstrap(config).expect("repaired start succeeds");
    assert!(!repaired
        .durable_state_store()
        .has_startup_set_aside_records());
    let room = repaired.sessions().get_session(&room_id).unwrap();
    assert_eq!(room.alias(), Some("room-renamed"));
    assert!(room.has_member("guest-user"));
    assert_eq!(room.invites().len(), 1);
    let agent = repaired.agents.get_agent(&agent_id).unwrap();
    assert_eq!(agent.alias(), Some("agent-renamed"));
    assert!(agent.mcp_grants().iter().any(|g| g == "calendar-mcp"));
}

#[test]
fn explicit_revocations_grants_permission_and_member_changes_during_degraded_run_survive_repair() {
    let config = DaemonConfig::for_tests();
    let (room_id, agent_id, revoke_seq, revoke_orig, share_seq, share_orig) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, mut agent) = svc
            .create_session(CreateSessionRequest::new(
                "explicit-edits-room",
                "explicit-edits-room",
            ))
            .unwrap();
        let mut shared = app.sessions().get_session(room.id()).unwrap();
        shared.add_member(
            "guest-keep",
            Some(shared.owner_user_id().to_string()),
            CollaborationLevel::Full,
        );
        shared.add_member(
            "guest-remove",
            Some(shared.owner_user_id().to_string()),
            CollaborationLevel::Full,
        );
        store
            .append_event(
                "session.updated",
                Some(room.id().to_string()),
                json!({ "session": shared, "reason": "share_room" }),
            )
            .unwrap();

        agent.grant_mcp("calendar-mcp");
        agent.grant_mcp("slack-mcp");
        agent.grant_extension(crate::extension::ExtensionGrant::app("helper-app"));
        agent.set_permission_level_override(Some(AgentPermissionLevel::Yolo));
        store
            .append_event(
                "agent.updated",
                Some(agent.id().to_string()),
                json!({ "agent": agent, "source": "grant_initial" }),
            )
            .unwrap();

        let revoke = store
            .append_event(
                "agent.mcp_revoked",
                Some(agent.id().to_string()),
                json!({ "agent": agent, "capability_name": "unrelated-mcp" }),
            )
            .unwrap();
        let share = store
            .append_event(
                "session.updated",
                Some(room.id().to_string()),
                json!({ "session": shared, "reason": "later_touch" }),
            )
            .unwrap();
        let revoke_orig = raw_event_payload(&config.durable_state_path(), revoke.sequence).unwrap();
        let share_orig = raw_event_payload(&config.durable_state_path(), share.sequence).unwrap();
        (
            room.id().to_string(),
            agent.id().to_string(),
            revoke.sequence,
            revoke_orig,
            share.sequence,
            share_orig,
        )
    };
    corrupt_event_payload(&config.durable_state_path(), revoke_seq, "{bad-revoke");
    corrupt_event_payload(&config.durable_state_path(), share_seq, "{bad-share");

    // Degraded Start 1: person revokes an untouched App grant, revokes a startup-hidden MCP grant,
    // adds a new App grant, changes permission level, adds a new member, removes a member, and
    // then performs ordinary renames on both the Room and the agent.
    {
        let app = DaemonApp::bootstrap(config.clone()).expect("degraded start succeeds");
        let store = app.durable_state_store();

        let mut agent = app.agents.get_agent(&agent_id).unwrap();
        assert!(agent.mcp_grants().is_empty());
        assert!(agent
            .extension_grants()
            .iter()
            .any(|g| g.kind == crate::extension::ExtensionKind::App && g.name == "helper-app"));

        // 1. Revoke untouched App grant ("helper-app").
        agent.revoke_extension(crate::extension::ExtensionKind::App, "helper-app");
        store
            .append_event(
                "agent.extension_revoked",
                Some(agent_id.clone()),
                json!({ "agent": agent, "capability_name": "app:helper-app" }),
            )
            .unwrap();

        // 2. Explicitly revoke a startup-hidden MCP grant ("slack-mcp").
        agent.revoke_mcp("slack-mcp");
        store
            .append_event(
                "agent.mcp_revoked",
                Some(agent_id.clone()),
                json!({ "agent": agent, "capability_name": "slack-mcp" }),
            )
            .unwrap();

        // 3. Grant a new App ("new-app").
        agent.grant_extension(crate::extension::ExtensionGrant::app("new-app"));
        store
            .append_event(
                "agent.extension_granted",
                Some(agent_id.clone()),
                json!({ "agent": agent, "capability_name": "app:new-app" }),
            )
            .unwrap();

        // 4. Change permission level override from Yolo to Required.
        agent.set_permission_level_override(Some(AgentPermissionLevel::Required));
        store
            .append_event(
                "agent.updated",
                Some(agent_id.clone()),
                json!({ "agent": agent, "source": "update_agent_config" }),
            )
            .unwrap();

        // 5. Ordinary rename afterward must NOT undo any of the explicit changes above.
        agent.set_alias(Some("agent-after-edits".into()));
        store
            .append_event(
                "agent.updated",
                Some(agent_id.clone()),
                json!({ "agent": agent, "source": "alias_agent" }),
            )
            .unwrap();

        // 6. Add new member ("new-guest"), explicitly remove ("guest-remove"), then rename Room.
        let mut room = app.sessions().get_session(&room_id).unwrap();
        room.add_member(
            "new-guest",
            Some(room.owner_user_id().to_string()),
            CollaborationLevel::Full,
        );
        store
            .append_event(
                "session.updated",
                Some(room_id.clone()),
                json!({ "session": room, "reason": "invite_joined" }),
            )
            .unwrap();

        store
            .append_event(
                "session.updated",
                Some(room_id.clone()),
                json!({
                    "session": room,
                    "reason": "member_removed",
                    "user_id": "guest-remove"
                }),
            )
            .unwrap();

        room.set_alias(Some("room-after-edits".into()));
        store
            .append_event(
                "session.updated",
                Some(room_id.clone()),
                json!({ "session": room, "reason": "rename_room" }),
            )
            .unwrap();
    }

    // Repair and restart: explicit revocations, member removal, new grant, new member, and new
    // permission level MUST all hold, while untouched startup-hidden items (calendar-mcp and
    // guest-keep) return.
    corrupt_event_payload(&config.durable_state_path(), revoke_seq, &revoke_orig);
    corrupt_event_payload(&config.durable_state_path(), share_seq, &share_orig);

    let repaired = DaemonApp::bootstrap(config).expect("repaired start succeeds");
    assert!(!repaired
        .durable_state_store()
        .has_startup_set_aside_records());

    let agent = repaired.agents.get_agent(&agent_id).unwrap();
    assert_eq!(agent.alias(), Some("agent-after-edits"));
    assert!(
        !agent
            .extension_grants()
            .iter()
            .any(|g| g.kind == crate::extension::ExtensionKind::App && g.name == "helper-app"),
        "explicitly revoked App grant must stay gone after repair: {:?}",
        agent.extension_grants()
    );
    assert!(
        !agent.mcp_grants().iter().any(|g| g == "slack-mcp"),
        "explicitly revoked MCP grant must stay gone after repair: {:?}",
        agent.mcp_grants()
    );
    assert!(
        agent.mcp_grants().iter().any(|g| g == "calendar-mcp"),
        "unrevoked startup-hidden MCP grant must return after repair: {:?}",
        agent.mcp_grants()
    );
    assert!(
        agent
            .extension_grants()
            .iter()
            .any(|g| g.kind == crate::extension::ExtensionKind::App && g.name == "new-app"),
        "newly granted App must survive repair: {:?}",
        agent.extension_grants()
    );
    assert_eq!(
        agent.permission_level_override(),
        Some(AgentPermissionLevel::Required),
        "explicit permission level change must survive repair"
    );

    let room = repaired.sessions().get_session(&room_id).unwrap();
    assert_eq!(room.alias(), Some("room-after-edits"));
    assert!(
        !room.has_member("guest-remove"),
        "explicitly removed member must stay gone after repair"
    );
    assert!(
        room.has_member("guest-keep"),
        "unremoved startup-hidden member must return after repair"
    );
    assert!(
        room.has_member("new-guest"),
        "newly added member must survive repair"
    );
}

#[test]
fn full_agent_restriction_preserves_override_on_rename_but_respects_explicit_level_change() {
    let config = DaemonConfig::for_tests();
    let (agent_id, bad_seq, bad_orig) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (_room, mut agent) = svc
            .create_session(CreateSessionRequest::new(
                "full-restrict-room",
                "full-restrict-room",
            ))
            .unwrap();
        agent.set_permission_level_override(Some(AgentPermissionLevel::Yolo));
        agent.set_parent_limit_waived(true);
        store
            .append_event(
                "agent.updated",
                Some(agent.id().to_string()),
                json!({ "agent": agent, "source": "initial_elevated" }),
            )
            .unwrap();
        let bad = store
            .append_event(
                "agent.updated",
                Some(agent.id().to_string()),
                json!({ "agent": agent, "source": "later_touch" }),
            )
            .unwrap();
        let bad_orig = raw_event_payload(&config.durable_state_path(), bad.sequence).unwrap();
        (agent.id().to_string(), bad.sequence, bad_orig)
    };
    corrupt_event_payload(&config.durable_state_path(), bad_seq, "{bad-agent-update");

    // Degraded Start 1: full restriction forces Required + parent_limit_waived=false in memory.
    // An ordinary rename preserves Yolo on disk, then Start 2 without repair re-restricts it.
    {
        let app = DaemonApp::bootstrap(config.clone()).expect("degraded start 1 succeeds");
        let mut agent = app.agents.get_agent(&agent_id).unwrap();
        assert_eq!(
            agent.permission_level_override(),
            Some(AgentPermissionLevel::Required)
        );
        assert!(!agent.parent_limit_waived());
        agent.set_alias(Some("renamed-full".into()));
        app.durable_state_store()
            .append_event(
                "agent.updated",
                Some(agent_id.clone()),
                json!({ "agent": agent, "source": "alias_agent" }),
            )
            .unwrap();
    }

    // Degraded Start 2 without repair: still Required + parent_limit_waived=false; now person
    // explicitly lowers permission_level_override to Required (same as guard value) via
    // note_explicit_agent_permission_level_change + agent.updated.
    {
        let app = DaemonApp::bootstrap(config.clone()).expect("degraded start 2 succeeds");
        let agent = app.agents.get_agent(&agent_id).unwrap();
        assert_eq!(agent.alias(), Some("renamed-full"));
        assert_eq!(
            agent.permission_level_override(),
            Some(AgentPermissionLevel::Required),
            "second start without repair must keep full agent restriction active after rename"
        );
        assert!(!agent.parent_limit_waived());

        app.durable_state_store()
            .startup_set_aside()
            .note_explicit_agent_permission_level_change(&agent_id);
        app.durable_state_store()
            .append_event(
                "agent.updated",
                Some(agent_id.clone()),
                json!({ "agent": agent, "source": "alias_after_explicit_required" }),
            )
            .unwrap();
    }

    // Repair and restart: explicit Required stays Required (not reverted to Yolo), while
    // untouched parent_limit_waived=true was preserved on disk.
    corrupt_event_payload(&config.durable_state_path(), bad_seq, &bad_orig);
    let repaired = DaemonApp::bootstrap(config).expect("repaired start succeeds");
    let agent = repaired.agents.get_agent(&agent_id).unwrap();
    assert_eq!(
        agent.permission_level_override(),
        Some(AgentPermissionLevel::Required),
        "explicit Required choice must survive repair even though it matched the startup guard value"
    );
    assert!(
        agent.parent_limit_waived(),
        "untouched parent_limit_waived must be preserved on disk until repaired"
    );
}

#[test]
fn damaged_workflow_tables_and_unknown_workflow_entity_kind_keep_machine_starting_and_disk_untouched(
) {
    let config = DaemonConfig::for_tests();
    let (room_a, room_b) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let mut svc = KernelSessionService::new(&mut app);
        let (a, _) = svc
            .create_session(CreateSessionRequest::new("wf-alpha", "wf-alpha"))
            .unwrap();
        let (b, _) = svc
            .create_session(CreateSessionRequest::new("wf-beta", "wf-beta"))
            .unwrap();
        (a.id().to_string(), b.id().to_string())
    };

    let conn = Connection::open(config.durable_state_path()).unwrap();
    conn.execute(
        "INSERT INTO durable_workflow_hot_entities
            (owner_id, session_id, entity_kind, entity_id, updated_at_ms, payload_json)
         VALUES (?1, ?2, 'workflow', 'wf-bad-1', 1000, '{corrupt-workflow')",
        rusqlite::params![&config.daemon_id, &room_a],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO durable_workflow_hot_entities
            (owner_id, session_id, entity_kind, entity_id, updated_at_ms, payload_json)
         VALUES (?1, ?2, 'future_trigger', 'trig-1', 1000, '{\"v\":99}')",
        rusqlite::params![&config.daemon_id, &room_b],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO durable_workflow_runs
            (owner_id, session_id, run_id, workflow_id, status, created_at_ms, completed_at_ms, updated_at_ms, payload_json)
         VALUES (?1, ?2, 'run-bad-running', 'wf-1', 'Running', 1000, NULL, 1000, '{\"corrupt\":\"run\"}')",
        rusqlite::params![&config.daemon_id, &room_a],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO durable_workflow_runs
            (owner_id, session_id, run_id, workflow_id, status, created_at_ms, completed_at_ms, updated_at_ms, payload_json)
         VALUES (?1, ?2, 'run-bad-failed', 'wf-1', 'Failed', 1001, 1002, 1002, '{\"attention\":1,\"corrupt\":\"failed-run\"}')",
        rusqlite::params![&config.daemon_id, &room_a],
    )
    .unwrap();
    let future_expiry = crate::session::unix_epoch_ms() + 600_000;
    conn.execute(
        "INSERT INTO durable_event_delivery_receipts
            (owner_id, session_id, delivery_id, binding_id, expires_at_ms, payload_json)
         VALUES (?1, ?2, 'deliv-bad-1', 'bind-1', ?3, '{corrupt-receipt')",
        rusqlite::params![&config.daemon_id, &room_a, future_expiry as i64],
    )
    .unwrap();
    drop(conn);

    let app = DaemonApp::bootstrap(config.clone())
        .expect("startup must succeed despite corrupt workflow runtime rows");
    assert!(app.sessions().has_session(&room_a));
    assert!(app.sessions().has_session(&room_b));

    let snap = app.durable_state_store().startup_set_aside().snapshot();
    assert_eq!(snap.damaged_total, 4, "{snap:?}");
    assert_eq!(snap.unknown_kind_total, 1, "{snap:?}");

    // Room A gets one plain sentence; Room B (only unknown newer-version kind) gets no error notice.
    let notices_a = room_notices(&app, &room_a);
    assert_eq!(notices_a.len(), 1, "{notices_a:?}");
    assert!(notices_a[0].contains("could not be read"));
    assert!(
        !notices_a[0].contains("durable_workflow"),
        "no internal names: {:?}",
        notices_a[0]
    );
    assert!(
        room_notices(&app, &room_b).is_empty(),
        "unknown newer-version workflow entity kind must never show an error notice"
    );

    // Writing a workflow runtime transition on affected Room A must NOT delete its corrupt rows.
    let session_a = app.sessions().get_session(&room_a).unwrap();
    app.durable_state_store()
        .persist_workflow_runtime_transition(&session_a, "test_no_overwrite")
        .unwrap();

    let conn = Connection::open(config.durable_state_path()).unwrap();
    let hot_raw: String = conn
        .query_row(
            "SELECT payload_json FROM durable_workflow_hot_entities WHERE entity_id = 'wf-bad-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hot_raw, "{corrupt-workflow");
    let run_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM durable_workflow_runs WHERE run_id IN ('run-bad-running', 'run-bad-failed')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(run_count, 2);
    let receipt_raw: String = conn
        .query_row(
            "SELECT payload_json FROM durable_event_delivery_receipts WHERE delivery_id = 'deliv-bad-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(receipt_raw, "{corrupt-receipt");
}

#[test]
fn damaged_room_setup_and_room_environment_fail_safe_and_leave_rows_on_disk() {
    let config = DaemonConfig::for_tests();
    let (room_a, room_b) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (a, _) = svc
            .create_session(CreateSessionRequest::new("env-alpha", "env-alpha"))
            .unwrap();
        let mut shared = a.clone();
        shared.add_member(
            "guest-user",
            Some(shared.owner_user_id().to_string()),
            CollaborationLevel::Full,
        );
        shared.add_invite(SessionInvite::new(
            "invite-env-1",
            a.id(),
            shared.owner_user_id(),
            100,
            None,
            None,
            CollaborationLevel::Full,
        ));
        store
            .append_event(
                "session.updated",
                Some(a.id().to_string()),
                json!({ "session": shared, "reason": "share_before_env_damage" }),
            )
            .unwrap();
        let (b, _) = svc
            .create_session(CreateSessionRequest::new("env-beta", "env-beta"))
            .unwrap();
        (a.id().to_string(), b.id().to_string())
    };

    let conn = Connection::open(config.durable_state_path()).unwrap();
    conn.execute(
        "INSERT INTO durable_room_setups (owner_id, session_id, agent_id, state_json)
         VALUES (?1, ?2, 'setup-agent', '{corrupt-setup')",
        rusqlite::params![&config.daemon_id, &room_a],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO durable_room_environments (owner_id, session_id, payload_json)
         VALUES (?1, ?2, '{corrupt-environment')",
        rusqlite::params![&config.daemon_id, &room_a],
    )
    .unwrap();
    drop(conn);

    let app = DaemonApp::bootstrap(config.clone())
        .expect("startup must succeed with corrupt room_setup and room_environment rows");
    assert!(app.sessions().has_session(&room_a));
    assert!(app.sessions().has_session(&room_b));

    let restored_a = app.sessions().get_session(&room_a).unwrap();
    assert!(
        !restored_a.has_member("guest-user"),
        "damaged room_environment must close extra access in memory"
    );
    assert!(restored_a.invites().is_empty());

    let notices_a = room_notices(&app, &room_a);
    assert_eq!(notices_a.len(), 1, "{notices_a:?}");
    assert!(
        notices_a[0].contains("access or sharing") && notices_a[0].contains("kept closed"),
        "{:?}",
        notices_a[0]
    );
    assert!(room_notices(&app, &room_b).is_empty());

    let conn = Connection::open(config.durable_state_path()).unwrap();
    let setup_raw: String = conn
        .query_row(
            "SELECT state_json FROM durable_room_setups WHERE session_id = ?1",
            [&room_a],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(setup_raw, "{corrupt-setup");
    let env_raw: String = conn
        .query_row(
            "SELECT payload_json FROM durable_room_environments WHERE session_id = ?1",
            [&room_a],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(env_raw, "{corrupt-environment");
}

#[test]
fn damaged_remote_prompt_settlement_and_worker_receipts_keep_machine_starting() {
    let config = DaemonConfig::for_tests();
    let (room_a, room_b) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let mut svc = KernelSessionService::new(&mut app);
        let (a, _) = svc
            .create_session(CreateSessionRequest::new("lease-alpha", "lease-alpha"))
            .unwrap();
        let (b, _) = svc
            .create_session(CreateSessionRequest::new("lease-beta", "lease-beta"))
            .unwrap();
        (a.id().to_string(), b.id().to_string())
    };

    let conn = Connection::open(config.durable_state_path()).unwrap();
    conn.execute(
        "INSERT INTO durable_remote_prompt_settlements (session_id, prompt_id, settlement_json)
         VALUES (?1, 'prompt-bad-1', '{corrupt-settlement')",
        [&room_a],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO durable_state_events (event_id, kind, subject_id, timestamp_ms, payload_json)
         VALUES ('bad-prompt-rcpt', 'remote_lease.prompt_admission_receipt', 'leased-1', 1000, '{corrupt-prompt-rcpt')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO durable_state_events (event_id, kind, subject_id, timestamp_ms, payload_json)
         VALUES ('bad-steer-rcpt', 'remote_lease.queued_prompt_steer_receipt', 'leased-1', 1001, '{corrupt-steer-rcpt')",
        [],
    )
    .unwrap();
    drop(conn);

    // Strict check_durable_replay still rejects the corrupt worker prompt receipt.
    assert!(crate::app::durable_runtime_state::check_durable_replay(
        &config.daemon_id,
        &DurableKernelStateStore::open(config.durable_state_path()).unwrap(),
    )
    .is_err());

    let app = DaemonApp::bootstrap(config.clone())
        .expect("startup must succeed despite corrupt remote settlement and worker receipts");
    assert!(app.sessions().has_session(&room_a));
    assert!(app.sessions().has_session(&room_b));

    let snap = app.durable_state_store().startup_set_aside().snapshot();
    assert!(
        snap.counts
            .get(&(
                "durable_remote_prompt_settlements".into(),
                "remote_prompt_settlement".into()
            ))
            .copied()
            == Some(1),
        "{snap:?}"
    );
    assert!(
        snap.counts
            .get(&(
                "worker_prompt_receipts".into(),
                "remote_lease.prompt_admission_receipt".into()
            ))
            .copied()
            == Some(1),
        "{snap:?}"
    );
    assert!(
        snap.counts
            .get(&(
                "worker_steer_receipts".into(),
                "remote_lease.queued_prompt_steer_receipt".into()
            ))
            .copied()
            == Some(1),
        "{snap:?}"
    );
    assert_eq!(room_notices(&app, &room_a).len(), 1);
    assert!(room_notices(&app, &room_b).is_empty());

    let conn = Connection::open(config.durable_state_path()).unwrap();
    let settlement_raw: String = conn
        .query_row(
            "SELECT settlement_json FROM durable_remote_prompt_settlements WHERE prompt_id = 'prompt-bad-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(settlement_raw, "{corrupt-settlement");
}

#[test]
fn damaged_agent_move_journal_file_is_set_aside_and_left_untouched_on_disk() {
    let config = DaemonConfig::for_tests();
    let room_id = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, _) = svc
            .create_session(CreateSessionRequest::new("move-room", "move-room"))
            .unwrap();
        room.id().to_string()
    };

    let move_dir = config.private_runtime_state_root().join("agent-moves");
    std::fs::create_dir_all(&move_dir).unwrap();
    let corrupt_file = move_dir.join("0000corrupt.home.json");
    std::fs::write(&corrupt_file, b"{corrupt-move-journal").unwrap();

    let app = DaemonApp::bootstrap(config.clone())
        .expect("startup must succeed despite corrupt agent move journal file");
    assert!(app.sessions().has_session(&room_id));
    assert_eq!(
        std::fs::read(&corrupt_file).unwrap(),
        b"{corrupt-move-journal",
        "corrupt move journal must remain untouched on disk"
    );
    let snap = app.durable_state_store().startup_set_aside().snapshot();
    assert_eq!(
        snap.counts
            .get(&("agent_move".into(), "home".into()))
            .copied(),
        Some(1),
        "{snap:?}"
    );
    assert!(
        app.agent_moves.has_startup_set_aside(),
        "AgentMoveStore must retain startup_set_aside flag for later archive guards"
    );
}

#[test]
fn workflow_transition_and_room_setup_writes_preserve_set_aside_rows_on_disk() {
    let config = DaemonConfig::for_tests();
    let room_id = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, _) = svc
            .create_session(CreateSessionRequest::new("preserve-room", "preserve-room"))
            .unwrap();
        room.id().to_string()
    };

    let conn = Connection::open(config.durable_state_path()).unwrap();
    conn.execute(
        "INSERT INTO durable_workflow_hot_entities
            (owner_id, session_id, entity_kind, entity_id, updated_at_ms, payload_json)
         VALUES (?1, ?2, 'workflow', 'wf-damaged', 1000, '{corrupt-wf')",
        rusqlite::params![&config.daemon_id, &room_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO durable_workflow_hot_entities
            (owner_id, session_id, entity_kind, entity_id, updated_at_ms, payload_json)
         VALUES (?1, ?2, 'future_kind_v99', 'fk-1', 1000, '{\"future\":true}')",
        rusqlite::params![&config.daemon_id, &room_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO durable_room_setups (owner_id, session_id, agent_id, state_json)
         VALUES (?1, ?2, 'setup-agent', '{corrupt-setup')",
        rusqlite::params![&config.daemon_id, &room_id],
    )
    .unwrap();
    drop(conn);

    let app = DaemonApp::bootstrap(config.clone()).expect("startup succeeds");
    let store = app.durable_state_store();

    // 1. Trigger a direct DurableWriteOperation::WorkflowRuntimeTransition (replace_session = true).
    let room = app.sessions().get_session(&room_id).unwrap();
    let encoded = crate::durable_state::workflow_runtime::encode_workflow_session(&room).unwrap();
    store
        .writer_for_test_execute_workflow_transition(
            &config.daemon_id,
            room.owner_user_id(),
            &room_id,
            encoded,
        )
        .unwrap();

    // 2. Trigger both save_room_setup(Some(...)) and save_room_setup(None) on the Room with a
    //    damaged setup row: both must refuse to overwrite/delete instead of falsely succeeding.
    assert!(
        store
            .save_room_setup(
                &config.daemon_id,
                &room_id,
                Some((
                    "setup-agent",
                    &crate::session::RoomSetupState { steps: Vec::new() },
                )),
            )
            .is_err(),
        "saving over a set-aside room_setup row must return an error"
    );
    assert!(
        store
            .save_room_setup(&config.daemon_id, &room_id, None)
            .is_err(),
        "clearing a set-aside room_setup row must return an error"
    );

    // Both damaged & unknown-kind workflow hot entities AND the damaged room_setup must remain untouched.
    let conn = Connection::open(config.durable_state_path()).unwrap();
    let wf_damaged: String = conn
        .query_row(
            "SELECT payload_json FROM durable_workflow_hot_entities
             WHERE owner_id = ?1 AND session_id = ?2 AND entity_kind = 'workflow' AND entity_id = 'wf-damaged'",
            rusqlite::params![&config.daemon_id, &room_id],
            |r| r.get(0),
        )
        .expect("damaged workflow hot entity must not be deleted by replace_session");
    assert_eq!(wf_damaged, "{corrupt-wf");

    let wf_future: String = conn
        .query_row(
            "SELECT payload_json FROM durable_workflow_hot_entities
             WHERE owner_id = ?1 AND session_id = ?2 AND entity_kind = 'future_kind_v99' AND entity_id = 'fk-1'",
            rusqlite::params![&config.daemon_id, &room_id],
            |r| r.get(0),
        )
        .expect("unknown-kind workflow hot entity must not be deleted by replace_session");
    assert_eq!(wf_future, "{\"future\":true}");

    let setup_json: String = conn
        .query_row(
            "SELECT state_json FROM durable_room_setups WHERE owner_id = ?1 AND session_id = ?2",
            rusqlite::params![&config.daemon_id, &room_id],
            |r| r.get(0),
        )
        .expect("damaged room_setup row must not be overwritten or deleted");
    assert_eq!(setup_json, "{corrupt-setup");
}

#[test]
fn damaged_move_journal_with_readable_room_id_attaches_room_notice() {
    let config = DaemonConfig::for_tests();
    let room_id = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, _) = svc
            .create_session(CreateSessionRequest::new("move-notice", "move-notice"))
            .unwrap();
        room.id().to_string()
    };

    let move_dir = config
        .durable_state_path()
        .parent()
        .unwrap()
        .join("agent-moves");
    std::fs::create_dir_all(&move_dir).unwrap();
    let bad_file = move_dir.join("0000badop.home.json");
    let bad_json = json!({
        "identity": { "home_session_id": &room_id },
        "corrupt": true
    });
    std::fs::write(&bad_file, bad_json.to_string()).unwrap();

    let app = DaemonApp::bootstrap(config).expect("startup succeeds with partial move journal");
    assert!(app.agent_moves.has_startup_set_aside());
    let notices = room_notices(&app, &room_id);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("could not be read"));
}

#[test]
fn workflow_prompt_transition_and_sibling_edits_persist_beside_set_aside_workflow() {
    let config = DaemonConfig::for_tests();
    let (room_id, agent_id, sibling_wf_id) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, agent) = svc
            .create_session(CreateSessionRequest::new(
                "wf-sibling-room",
                "wf-sibling-room",
            ))
            .unwrap();
        let wf = app
            .sessions_mut()
            .create_workflow(room.id(), Some("before".into()))
            .unwrap();
        let session = app.sessions().get_session(room.id()).unwrap();
        app.durable_state_store()
            .persist_workflow_runtime_transition(&session, "create_sibling_workflow")
            .unwrap();
        (
            room.id().to_string(),
            agent.id().to_string(),
            wf.id().to_string(),
        )
    };

    // Inject both a damaged workflow row and an unknown-kind workflow hot entity in the same Room.
    let conn = Connection::open(config.durable_state_path()).unwrap();
    conn.execute(
        "INSERT INTO durable_workflow_hot_entities
            (owner_id, session_id, entity_kind, entity_id, updated_at_ms, payload_json)
         VALUES (?1, ?2, 'workflow', 'wf-damaged', 1000, '{corrupt-wf')",
        rusqlite::params![&config.daemon_id, &room_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO durable_workflow_hot_entities
            (owner_id, session_id, entity_kind, entity_id, updated_at_ms, payload_json)
         VALUES (?1, ?2, 'future_kind_v99', 'fk-1', 1000, '{\"future\":true}')",
        rusqlite::params![&config.daemon_id, &room_id],
    )
    .unwrap();
    drop(conn);

    let app = DaemonApp::bootstrap(config.clone())
        .expect("startup succeeds with damaged and unknown workflow hot entities");
    let store = app.durable_state_store();

    // Mutate the healthy sibling workflow and persist through the real production helper.
    app.sessions_mut()
        .assign_workflow_alias(&room_id, &sibling_wf_id, "after".into())
        .unwrap();
    let updated_session = app.sessions().get_session(&room_id).unwrap();
    store
        .persist_workflow_runtime_transition(&updated_session, "alias_sibling_workflow")
        .expect("healthy sibling workflow edit must persist beside set-aside workflow rows");

    // Persist a workflow prompt transition through the real production helper and confirm the
    // append-only prompt ownership record is written rather than skipped.
    let prompt_seq = store
        .persist_workflow_prompt_transitions(
            &app.prompt_state_owner,
            &updated_session,
            std::slice::from_ref(&agent_id),
            "workflow_prompt_ownership",
        )
        .expect("workflow prompt transition must persist beside set-aside workflow rows");

    let conn = Connection::open(config.durable_state_path()).unwrap();
    let prompt_kind: String = conn
        .query_row(
            "SELECT kind FROM durable_state_events WHERE sequence = ?1",
            rusqlite::params![prompt_seq as i64],
            |row| row.get(0),
        )
        .expect("prompt ownership event must be committed at returned sequence");
    assert_eq!(
        prompt_kind,
        crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND
    );

    // Attempting to overwrite the colliding set-aside workflow id must fail instead of silently
    // succeeding or touching disk bytes.
    let mut colliding = updated_session.clone();
    colliding.create_workflow(crate::session::WorkflowDefinition::new(
        "wf-damaged".to_string(),
        Some("OverwriteAttempt".into()),
    ));
    assert!(
        store
            .persist_workflow_runtime_transition(&colliding, "collide_damaged_workflow")
            .is_err(),
        "writing a colliding set-aside workflow id must return an error"
    );
    drop(conn);
    drop(store);
    drop(app);

    // Restart and confirm the sibling edit survived AND set-aside rows stayed byte-identical.
    let restarted = DaemonApp::bootstrap(config.clone()).expect("second restart succeeds");
    let restored_room = restarted.sessions().get_session(&room_id).unwrap();
    let restored_sibling = restored_room
        .workflow(&sibling_wf_id)
        .expect("sibling workflow must survive restart");
    assert_eq!(restored_sibling.alias(), Some("after"));

    let conn = Connection::open(config.durable_state_path()).unwrap();
    let wf_damaged: String = conn
        .query_row(
            "SELECT payload_json FROM durable_workflow_hot_entities
             WHERE owner_id = ?1 AND session_id = ?2 AND entity_kind = 'workflow' AND entity_id = 'wf-damaged'",
            rusqlite::params![&config.daemon_id, &room_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(wf_damaged, "{corrupt-wf");
    let wf_future: String = conn
        .query_row(
            "SELECT payload_json FROM durable_workflow_hot_entities
             WHERE owner_id = ?1 AND session_id = ?2 AND entity_kind = 'future_kind_v99' AND entity_id = 'fk-1'",
            rusqlite::params![&config.daemon_id, &room_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(wf_future, "{\"future\":true}");
}

#[test]
fn starting_room_environment_after_damaged_row_preserves_disk_bytes_and_refuses() {
    let config = DaemonConfig::for_tests();
    let room_id = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, _) = svc
            .create_session(CreateSessionRequest::new(
                "env-damaged-room",
                "env-damaged-room",
            ))
            .unwrap();
        room.id().to_string()
    };

    let conn = Connection::open(config.durable_state_path()).unwrap();
    conn.execute(
        "INSERT INTO durable_room_environments (owner_id, session_id, payload_json)
         VALUES (?1, ?2, '{corrupt-room-env')",
        rusqlite::params![&config.daemon_id, &room_id],
    )
    .unwrap();
    drop(conn);

    let app = DaemonApp::bootstrap(config.clone())
        .expect("startup must succeed when durable_room_environments row is damaged");
    assert!(app.sessions().room_environment_snapshot(&room_id).is_err());

    let viewport = crate::session::CanonicalViewport::new(1280, 800, 1, 1280, 800).unwrap();
    let err = app
        .sessions_mut()
        .start_room_environment(&room_id, viewport)
        .expect_err("starting a Room Environment over a damaged stored row must fail instead of overwriting it");
    assert_eq!(
        err,
        crate::session::EnvironmentError::DurableStateUnavailable
    );
    assert!(
        app.sessions().room_environment_snapshot(&room_id).is_err(),
        "failed environment start must roll back in-memory state cleanly"
    );

    let conn = Connection::open(config.durable_state_path()).unwrap();
    let stored: String = conn
        .query_row(
            "SELECT payload_json FROM durable_room_environments WHERE owner_id = ?1 AND session_id = ?2",
            rusqlite::params![&config.daemon_id, &room_id],
            |row| row.get(0),
        )
        .expect("damaged durable_room_environments row must remain on disk");
    assert_eq!(stored, "{corrupt-room-env");
}

#[test]
fn marked_room_persists_new_workflow_run_and_room_setup_across_restart() {
    let config = DaemonConfig::for_tests();
    let (room_id, agent_id, wf_id) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, agent) = svc
            .create_session(CreateSessionRequest::new(
                "marked-work-room",
                "marked-work-room",
            ))
            .unwrap();
        let wf = app
            .sessions_mut()
            .create_workflow(room.id(), Some("healthy-wf".into()))
            .unwrap();
        let session = app.sessions().get_session(room.id()).unwrap();
        app.durable_state_store()
            .persist_workflow_runtime_transition(&session, "create_workflow")
            .unwrap();
        (
            room.id().to_string(),
            agent.id().to_string(),
            wf.id().to_string(),
        )
    };

    // Inject one damaged workflow row into this Room so startup marks the Room.
    let conn = Connection::open(config.durable_state_path()).unwrap();
    conn.execute(
        "INSERT INTO durable_workflow_hot_entities
            (owner_id, session_id, entity_kind, entity_id, updated_at_ms, payload_json)
         VALUES (?1, ?2, 'workflow', 'wf-corrupt-sibling', 1000, '{corrupt-wf-sibling')",
        rusqlite::params![&config.daemon_id, &room_id],
    )
    .unwrap();
    drop(conn);

    // Start 1: Room is marked; start a new workflow run AND change the Room's setup.
    {
        let app = DaemonApp::bootstrap(config.clone()).expect("degraded start succeeds");
        let store = app.durable_state_store();
        assert!(store.is_room_set_aside(&room_id));

        let mut session = app.sessions().get_session(&room_id).unwrap();
        let run = crate::session::WorkflowRun::new(
            "run-after-marked-1",
            &wf_id,
            "endpoint-1",
            "node-1",
            Some("run after mark".into()),
            None,
            Vec::new(),
            Vec::new(),
        );
        session.create_workflow_run(run);
        store
            .persist_workflow_runtime_transition(&session, "start_run_in_marked_room")
            .expect("starting a workflow run in a marked Room must persist");

        let setup_state = crate::session::RoomSetupState {
            steps: vec![crate::session::RoomSetupStep {
                id: crate::session::RoomSetupStepId::GitInit,
                state: crate::session::RoomSetupStepState::Done,
                message: None,
            }],
        };
        store
            .save_room_setup(&config.daemon_id, &room_id, Some((&agent_id, &setup_state)))
            .expect(
                "changing Room setup in a marked Room (whose own setup row is healthy) must persist",
            );
    }

    // Start 2: BOTH the new workflow run AND the updated Room setup are restored, AND the
    // damaged sibling workflow row remains byte-identical on disk.
    let restarted = DaemonApp::bootstrap(config.clone()).expect("second restart succeeds");
    let restored_room = restarted.sessions().get_session(&room_id).unwrap();
    assert!(
        restored_room
            .workflow_runs()
            .iter()
            .any(|r| r.id() == "run-after-marked-1"),
        "workflow run started in marked Room must survive restart: {:?}",
        restored_room.workflow_runs()
    );
    let setups = restarted
        .durable_state_store()
        .load_room_setups_resilient(&config.daemon_id)
        .unwrap();
    let restored_setup = setups
        .iter()
        .find(|s| s.session_id == room_id)
        .expect("updated Room setup in marked Room must survive restart");
    assert_eq!(restored_setup.state.steps.len(), 1);
    assert_eq!(
        restored_setup.state.steps[0].id,
        crate::session::RoomSetupStepId::GitInit
    );

    let conn = Connection::open(config.durable_state_path()).unwrap();
    let damaged_raw: String = conn
        .query_row(
            "SELECT payload_json FROM durable_workflow_hot_entities
             WHERE owner_id = ?1 AND session_id = ?2 AND entity_kind = 'workflow' AND entity_id = 'wf-corrupt-sibling'",
            rusqlite::params![&config.daemon_id, &room_id],
            |r| r.get(0),
        )
        .expect("damaged sibling workflow row must remain untouched on disk");
    assert_eq!(damaged_raw, "{corrupt-wf-sibling");
}

#[test]
fn table_only_workflow_publication_survives_workflow_write_and_repair() {
    let config = DaemonConfig::for_tests();
    let (room_id, pub_id, bad_share_seq) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, agent) = svc
            .create_session(CreateSessionRequest::new(
                "pub-hot-only-room",
                "pub-hot-only-room",
            ))
            .unwrap();
        let room_id = room.id().to_string();
        let agent_id = agent.id().to_string();

        let wf = app
            .sessions_mut()
            .create_workflow(&room_id, Some("pub-wf".into()))
            .unwrap();
        let node = app
            .sessions_mut()
            .add_workflow_node(&room_id, wf.id(), &agent_id)
            .unwrap();
        let mut session = app.sessions().get_session(&room_id).unwrap();
        session
            .workflow_mut(wf.id())
            .unwrap()
            .node_mut(node.id())
            .unwrap()
            .set_can_complete_workflow_run(true);
        app.sessions().restore_session(session);
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(&room_id, wf.id(), node.id(), Some("main".into()))
            .unwrap();
        let publication = app
            .sessions_mut()
            .create_workflow_publication_idempotent(
                &room_id,
                wf.id(),
                endpoint.id(),
                None,
                None,
                Some("default".into()),
                Some("hot-only-pub".into()),
                Some("event_based".into()),
                None,
                vec![],
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                vec![agent.clone()],
                "local".into(),
            )
            .unwrap();
        // Persist ONLY via workflow.runtime.updated (no session.updated carries the publication),
        // so the publication exists solely in durable_workflow_hot_entities.
        let session = app.sessions().get_session(&room_id).unwrap();
        store
            .persist_workflow_runtime_transition(&session, "create_workflow_publication")
            .unwrap();

        let bad_share = store
            .append_event("session.updated", Some(room_id.clone()), json!({}))
            .unwrap();
        (room_id, publication.id().to_string(), bad_share.sequence)
    };
    corrupt_event_payload(&config.durable_state_path(), bad_share_seq, "{bad-share");

    // Start 1 (degraded): publication is closed in memory, then a later workflow write runs.
    {
        let app = DaemonApp::bootstrap(config.clone()).expect("degraded start succeeds");
        let room = app.sessions().get_session(&room_id).unwrap();
        assert!(
            room.workflow_publications().is_empty(),
            "damaged access record must close table-only workflow publication: {:?}",
            room.workflow_publications()
        );

        app.sessions_mut()
            .create_workflow(&room_id, Some("sibling-wf-after-start".into()))
            .unwrap();
        let updated = app.sessions().get_session(&room_id).unwrap();
        app.durable_state_store()
            .persist_workflow_runtime_transition(&updated, "sibling_workflow_write")
            .expect("sibling workflow write must succeed while protecting closed publication row");
    }

    // Repair: remove the damaged access event from durable_state_events.
    let conn = Connection::open(config.durable_state_path()).unwrap();
    conn.execute(
        "DELETE FROM durable_state_events WHERE sequence = ?1",
        rusqlite::params![bad_share_seq as i64],
    )
    .unwrap();
    drop(conn);

    // Start 2 (after repair): BOTH the table-only publication AND its snapshot must return,
    // survive restore_session + a workflow write, and still be present on Start 3.
    {
        let repaired = DaemonApp::bootstrap(config.clone()).expect("repaired start succeeds");
        let room = repaired.sessions().get_session(&room_id).unwrap();
        assert!(
            room.workflow_publications()
                .iter()
                .any(|p| p.id() == pub_id),
            "table-only workflow publication must survive degraded workflow write and return after repair: {:?}",
            room.workflow_publications()
        );
        assert!(
            room.workflow_publication_snapshot(&pub_id).is_some(),
            "table-only workflow publication snapshot must also survive degraded workflow write and return after repair"
        );
        let restored = repaired.sessions().restore_session(room);
        repaired
            .durable_state_store()
            .persist_workflow_runtime_transition(&restored, "post_repair_workflow_write")
            .unwrap();
    }

    let restarted =
        DaemonApp::bootstrap(config).expect("third start after post-repair write succeeds");
    let room = restarted.sessions().get_session(&room_id).unwrap();
    assert!(
        room.workflow_publications()
            .iter()
            .any(|p| p.id() == pub_id),
        "publication must still be present after post-repair restore_session + workflow write"
    );
    assert!(
        room.workflow_publication_snapshot(&pub_id).is_some(),
        "publication snapshot must still be present after post-repair restore_session + workflow write"
    );
}

#[test]
fn damaged_checkpoint_agent_without_session_id_closes_table_workflow_publication() {
    let config = DaemonConfig::for_tests();
    let (room_id, pub_id) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, agent) = svc
            .create_session(CreateSessionRequest::new(
                "agent-no-room-id-snap",
                "agent-no-room-id-snap",
            ))
            .unwrap();
        let room_id = room.id().to_string();
        let agent_id = agent.id().to_string();

        let wf = app
            .sessions_mut()
            .create_workflow(&room_id, Some("snap-pub-wf".into()))
            .unwrap();
        let node = app
            .sessions_mut()
            .add_workflow_node(&room_id, wf.id(), &agent_id)
            .unwrap();
        let mut session = app.sessions().get_session(&room_id).unwrap();
        session
            .workflow_mut(wf.id())
            .unwrap()
            .node_mut(node.id())
            .unwrap()
            .set_can_complete_workflow_run(true);
        app.sessions().restore_session(session);
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(&room_id, wf.id(), node.id(), Some("main".into()))
            .unwrap();
        let publication = app
            .sessions_mut()
            .create_workflow_publication_idempotent(
                &room_id,
                wf.id(),
                endpoint.id(),
                None,
                None,
                Some("default".into()),
                Some("snap-table-pub".into()),
                Some("event_based".into()),
                None,
                vec![],
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                vec![agent.clone()],
                "local".into(),
            )
            .unwrap();
        let session = app.sessions().get_session(&room_id).unwrap();
        store
            .persist_workflow_runtime_transition(&session, "create_snap_table_publication")
            .unwrap();

        // Append a later readable `agent.updated` restoring the agent with its real `session_id`,
        // then plant a checkpoint snapshot immediately before it containing the Room plus a
        // damaged agent row WITHOUT `session_id` (so the Room is not listed in `affected_rooms`,
        // yet the post-replay pass closes the Room via the restricted agent).
        let update_evt = store
            .append_event(
                "agent.updated",
                Some(agent_id.clone()),
                json!({ "agent": agent, "source": "rename_after_damaged_snap" }),
            )
            .unwrap();
        let snapshot_seq = update_evt.sequence.saturating_sub(1);
        let snapshot_json = json!({
            "daemon_id": &config.daemon_id,
            "sessions": [room],
            "agents": [
                { "id": &agent_id, "broken_agent": true }
            ]
        });
        let conn = Connection::open(config.durable_state_path()).unwrap();
        conn.execute(
            "INSERT INTO durable_state_snapshots(sequence, timestamp_ms, payload_json)
             VALUES (?1, 5000, ?2)",
            rusqlite::params![snapshot_seq as i64, snapshot_json.to_string()],
        )
        .unwrap();
        (room_id, publication.id().to_string())
    };

    let app =
        DaemonApp::bootstrap(config.clone()).expect("startup succeeds with damaged snap agent");
    let snap = app.durable_state_store().startup_set_aside().snapshot();
    assert!(
        !snap.affected_rooms.contains_key(&room_id),
        "test precondition: Room must not be in affected_rooms when checkpoint agent row lacked session_id"
    );
    let room = app.sessions().get_session(&room_id).unwrap();
    assert!(
        room.workflow_publications().is_empty(),
        "table publication must stay closed when Room was closed via restricted agent without session_id: {:?}",
        room.workflow_publications()
    );
    assert!(
        app.durable_state_store()
            .startup_set_aside()
            .preserved_workflow_hot_entities(&room_id)
            .iter()
            .any(|(kind, id)| kind == "publication" && id == &pub_id),
        "closed table publication must be recorded as preserved hot entity"
    );
    assert!(
        app.durable_state_store()
            .startup_set_aside()
            .preserved_workflow_hot_entities(&room_id)
            .iter()
            .any(|(kind, id)| kind == "publication_snapshot" && id == &pub_id),
        "closed table publication snapshot must be recorded as preserved hot entity"
    );
}

#[test]
fn damaged_publication_snapshot_row_preserves_both_hot_rows_across_workflow_write() {
    let config = DaemonConfig::for_tests();
    let (room_id, pub_id) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, agent) = svc
            .create_session(CreateSessionRequest::new(
                "damaged-pub-snap-room",
                "damaged-pub-snap-room",
            ))
            .unwrap();
        let room_id = room.id().to_string();
        let agent_id = agent.id().to_string();

        let wf = app
            .sessions_mut()
            .create_workflow(&room_id, Some("pub-snap-wf".into()))
            .unwrap();
        let node = app
            .sessions_mut()
            .add_workflow_node(&room_id, wf.id(), &agent_id)
            .unwrap();
        let mut session = app.sessions().get_session(&room_id).unwrap();
        session
            .workflow_mut(wf.id())
            .unwrap()
            .node_mut(node.id())
            .unwrap()
            .set_can_complete_workflow_run(true);
        app.sessions().restore_session(session);
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(&room_id, wf.id(), node.id(), Some("main".into()))
            .unwrap();
        let publication = app
            .sessions_mut()
            .create_workflow_publication_idempotent(
                &room_id,
                wf.id(),
                endpoint.id(),
                None,
                None,
                Some("default".into()),
                Some("damaged-snap-pub".into()),
                Some("event_based".into()),
                None,
                vec![],
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                vec![agent.clone()],
                "local".into(),
            )
            .unwrap();
        let session = app.sessions().get_session(&room_id).unwrap();
        store
            .persist_workflow_runtime_transition(&session, "create_pub_with_snapshot")
            .unwrap();
        (room_id, publication.id().to_string())
    };

    // Corrupt ONLY the publication_snapshot row; the paired publication row remains readable.
    let conn = Connection::open(config.durable_state_path()).unwrap();
    let changed = conn
        .execute(
            "UPDATE durable_workflow_hot_entities
             SET payload_json = '{corrupt-pub-snap'
             WHERE owner_id = ?1 AND session_id = ?2
               AND entity_kind = 'publication_snapshot' AND entity_id = ?3",
            rusqlite::params![&config.daemon_id, &room_id, &pub_id],
        )
        .unwrap();
    assert_eq!(changed, 1);
    drop(conn);

    // Start (degraded): restore_session purges the publication lacking its snapshot,
    // then a sibling workflow write runs. Both rows must remain on disk untouched.
    let app = DaemonApp::bootstrap(config.clone()).expect("startup succeeds with damaged pub snap");
    let room = app.sessions().get_session(&room_id).unwrap();
    let restored = app.sessions().restore_session(room);
    assert!(
        restored.workflow_publications().is_empty(),
        "publication with damaged snapshot is purged from live memory on restore_session"
    );

    app.sessions_mut()
        .create_workflow(&room_id, Some("sibling-after-damaged-snap".into()))
        .unwrap();
    let updated = app.sessions().get_session(&room_id).unwrap();
    app.durable_state_store()
        .persist_workflow_runtime_transition(&updated, "sibling_write_after_damaged_snap")
        .expect("sibling workflow write must succeed while preserving both publication rows");

    let conn = Connection::open(config.durable_state_path()).unwrap();
    let pub_row: String = conn
        .query_row(
            "SELECT payload_json FROM durable_workflow_hot_entities
             WHERE owner_id = ?1 AND session_id = ?2
               AND entity_kind = 'publication' AND entity_id = ?3",
            rusqlite::params![&config.daemon_id, &room_id, &pub_id],
            |r| r.get(0),
        )
        .expect("paired publication row must not be deleted by workflow write");
    assert!(pub_row.contains(&pub_id));

    let snap_row: String = conn
        .query_row(
            "SELECT payload_json FROM durable_workflow_hot_entities
             WHERE owner_id = ?1 AND session_id = ?2
               AND entity_kind = 'publication_snapshot' AND entity_id = ?3",
            rusqlite::params![&config.daemon_id, &room_id, &pub_id],
            |r| r.get(0),
        )
        .expect("damaged publication_snapshot row must remain untouched on disk");
    assert_eq!(snap_row, "{corrupt-pub-snap");
}

#[test]
fn damaged_access_event_with_publication_pair_and_reconciled_run_starts_cleanly_and_preserves_disk()
{
    let config = DaemonConfig::for_tests();
    let (room_id, pub_id, bad_access_seq, orig_pub_json, orig_snap_json) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, agent) = svc
            .create_session(CreateSessionRequest::new(
                "pub-access-reconcile",
                "pub-access-reconcile",
            ))
            .unwrap();
        let room_id = room.id().to_string();
        let agent_id = agent.id().to_string();

        // Add non-owner member so we can verify Room access stays closed after restart.
        let mut shared = app.sessions().get_session(&room_id).unwrap();
        shared.add_member(
            "guest-user",
            Some(shared.owner_user_id().to_string()),
            CollaborationLevel::Full,
        );
        app.sessions().restore_session(shared.clone());
        store
            .append_event(
                "session.updated",
                Some(room_id.clone()),
                json!({ "session": &shared, "reason": "member_added" }),
            )
            .unwrap();

        // Create a healthy publication + publication_snapshot pair.
        let wf = app
            .sessions_mut()
            .create_workflow(&room_id, Some("pub-access-wf".into()))
            .unwrap();
        let node = app
            .sessions_mut()
            .add_workflow_node(&room_id, wf.id(), &agent_id)
            .unwrap();
        let mut session = app.sessions().get_session(&room_id).unwrap();
        session
            .workflow_mut(wf.id())
            .unwrap()
            .node_mut(node.id())
            .unwrap()
            .set_can_complete_workflow_run(true);
        app.sessions().restore_session(session);
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(&room_id, wf.id(), node.id(), Some("main".into()))
            .unwrap();
        let publication = app
            .sessions_mut()
            .create_workflow_publication_idempotent(
                &room_id,
                wf.id(),
                endpoint.id(),
                None,
                None,
                Some("default".into()),
                Some("healthy-pub-on-damaged-access".into()),
                Some("event_based".into()),
                None,
                vec![],
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                vec![agent.clone()],
                "local".into(),
            )
            .unwrap();

        // Also leave a Running workflow run + active provider run that must be reconciled on restart.
        let mut running = app.sessions().get_session(&room_id).unwrap();
        running.set_active_provider_run(Some("provider-run-before-access-damage".into()));
        let mut run = crate::session::WorkflowRun::new(
            "run-needs-reconcile-with-pub",
            wf.id(),
            endpoint.id(),
            node.id(),
            Some("interrupted before restart".into()),
            None,
            Vec::new(),
            Vec::new(),
        );
        run.set_status(crate::session::WorkflowRunStatus::Running);
        running.create_workflow_run(run);
        app.sessions().restore_session(running.clone());
        store
            .append_event(
                "session.updated",
                Some(room_id.clone()),
                json!({ "session": &running, "reason": "provider_turn_started" }),
            )
            .unwrap();
        store
            .persist_workflow_runtime_transition(&running, "pub_and_running_workflow")
            .unwrap();

        // Append a session.updated access event that we will corrupt on disk.
        let bad = store
            .append_event(
                "session.updated",
                Some(room_id.clone()),
                json!({ "session": &running, "reason": "member_updated" }),
            )
            .unwrap();

        let conn = Connection::open(config.durable_state_path()).unwrap();
        let orig_pub: String = conn
            .query_row(
                "SELECT payload_json FROM durable_workflow_hot_entities
                 WHERE owner_id = ?1 AND session_id = ?2
                   AND entity_kind = 'publication' AND entity_id = ?3",
                rusqlite::params![&config.daemon_id, &room_id, publication.id()],
                |r| r.get(0),
            )
            .unwrap();
        let orig_snap: String = conn
            .query_row(
                "SELECT payload_json FROM durable_workflow_hot_entities
                 WHERE owner_id = ?1 AND session_id = ?2
                   AND entity_kind = 'publication_snapshot' AND entity_id = ?3",
                rusqlite::params![&config.daemon_id, &room_id, publication.id()],
                |r| r.get(0),
            )
            .unwrap();
        (
            room_id,
            publication.id().to_string(),
            bad.sequence,
            orig_pub,
            orig_snap,
        )
    };

    corrupt_event_payload(
        &config.durable_state_path(),
        bad_access_seq,
        "{corrupt-access",
    );

    // Whole kernel start MUST succeed.
    let app = DaemonApp::bootstrap(config.clone()).expect(
        "startup must succeed when access-damaged Room has publication pair and run to reconcile",
    );

    let room = app.sessions().get_session(&room_id).unwrap();
    assert!(
        !room.has_member("guest-user"),
        "Room extra access must stay closed after startup"
    );
    assert!(
        room.workflow_publications().is_empty(),
        "publications must stay closed in live memory when access record is damaged"
    );
    assert!(
        room.durable_workflow_hot_state()
            .workflow_publication_snapshots
            .is_empty(),
        "publication snapshots must also be cleared from live memory when access is closed"
    );
    assert!(
        room.active_provider_run_id().is_none(),
        "active provider run must be cleared by startup reconciliation"
    );
    let reconciled_run = room
        .workflow_runs()
        .iter()
        .find(|r| r.id() == "run-needs-reconcile-with-pub")
        .expect("interrupted workflow run must remain visible");
    assert_eq!(
        reconciled_run.status(),
        crate::session::WorkflowRunStatus::Stopped,
        "interrupted workflow run must be reconciled to Stopped"
    );

    // Both healthy publication records AND the damaged access event must remain untouched on disk.
    let conn = Connection::open(config.durable_state_path()).unwrap();
    let pub_row: String = conn
        .query_row(
            "SELECT payload_json FROM durable_workflow_hot_entities
             WHERE owner_id = ?1 AND session_id = ?2
               AND entity_kind = 'publication' AND entity_id = ?3",
            rusqlite::params![&config.daemon_id, &room_id, &pub_id],
            |r| r.get(0),
        )
        .expect("publication row must remain untouched on disk");
    assert_eq!(pub_row, orig_pub_json);
    let snap_row: String = conn
        .query_row(
            "SELECT payload_json FROM durable_workflow_hot_entities
             WHERE owner_id = ?1 AND session_id = ?2
               AND entity_kind = 'publication_snapshot' AND entity_id = ?3",
            rusqlite::params![&config.daemon_id, &room_id, &pub_id],
            |r| r.get(0),
        )
        .expect("publication_snapshot row must remain untouched on disk");
    assert_eq!(snap_row, orig_snap_json);
    assert_eq!(
        raw_event_payload(&config.durable_state_path(), bad_access_seq).as_deref(),
        Some("{corrupt-access")
    );
}

#[test]
fn damaged_preserved_terminal_run_from_snapshot_does_not_fail_startup_reconciliation() {
    let config = DaemonConfig::for_tests();
    let (room_id, preserved_run_id) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, _) = svc
            .create_session(CreateSessionRequest::new(
                "preserved-run-snap",
                "preserved-run-snap",
            ))
            .unwrap();
        let room_id = room.id().to_string();
        let wf = app
            .sessions_mut()
            .create_workflow(&room_id, Some("preserved-run-wf".into()))
            .unwrap();
        let mut session = app.sessions().get_session(&room_id).unwrap();
        let mut completed_run = crate::session::WorkflowRun::new(
            "run-terminal-in-snapshot",
            wf.id(),
            "endpoint-1",
            "node-1",
            Some("completed before snapshot".into()),
            None,
            Vec::new(),
            Vec::new(),
        );
        completed_run.set_status(crate::session::WorkflowRunStatus::Completed);
        session.create_workflow_run(completed_run);
        session.set_active_provider_run(Some("provider-run-triggers-reconcile".into()));
        app.sessions().restore_session(session.clone());
        store
            .persist_workflow_runtime_transition(&session, "terminal_run_and_active_provider")
            .unwrap();
        app.save_durable_state_snapshot().unwrap();
        (room_id, "run-terminal-in-snapshot".to_string())
    };

    // Corrupt the normalized durable_workflow_runs row for the terminal run that is ALSO in the snapshot.
    let conn = Connection::open(config.durable_state_path()).unwrap();
    let changed = conn
        .execute(
            "UPDATE durable_workflow_runs
             SET payload_json = '{\"corrupt_terminal_run\":true}'
             WHERE owner_id = ?1 AND session_id = ?2 AND run_id = ?3",
            rusqlite::params![&config.daemon_id, &room_id, &preserved_run_id],
        )
        .unwrap();
    assert_eq!(changed, 1);
    drop(conn);

    // Startup must succeed even though the snapshot still held the terminal run while
    // active_provider_run triggers reconciliation.changed().
    let app = DaemonApp::bootstrap(config.clone()).expect(
        "startup must succeed when preserved terminal run was in snapshot and Room reconciles",
    );
    let room = app.sessions().get_session(&room_id).unwrap();
    assert!(
        room.active_provider_run_id().is_none(),
        "active provider run must still be reconciled"
    );
    let conn = Connection::open(config.durable_state_path()).unwrap();
    let raw_run: String = conn
        .query_row(
            "SELECT payload_json FROM durable_workflow_runs
             WHERE owner_id = ?1 AND session_id = ?2 AND run_id = ?3",
            rusqlite::params![&config.daemon_id, &room_id, &preserved_run_id],
            |r| r.get(0),
        )
        .expect("damaged run row must remain untouched on disk");
    assert_eq!(raw_run, "{\"corrupt_terminal_run\":true}");
}

#[test]
fn damaged_room_environment_preserves_healthy_publication_pair_across_workflow_write() {
    let config = DaemonConfig::for_tests();
    let (room_id, pub_id, orig_pub_json, orig_snap_json) = {
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let store = app.durable_state_store();
        let mut svc = KernelSessionService::new(&mut app);
        let (room, agent) = svc
            .create_session(CreateSessionRequest::new(
                "env-damage-pub-pair",
                "env-damage-pub-pair",
            ))
            .unwrap();
        let room_id = room.id().to_string();
        let agent_id = agent.id().to_string();

        let wf = app
            .sessions_mut()
            .create_workflow(&room_id, Some("env-pub-wf".into()))
            .unwrap();
        let node = app
            .sessions_mut()
            .add_workflow_node(&room_id, wf.id(), &agent_id)
            .unwrap();
        let mut session = app.sessions().get_session(&room_id).unwrap();
        session
            .workflow_mut(wf.id())
            .unwrap()
            .node_mut(node.id())
            .unwrap()
            .set_can_complete_workflow_run(true);
        app.sessions().restore_session(session);
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(&room_id, wf.id(), node.id(), Some("main".into()))
            .unwrap();
        let publication = app
            .sessions_mut()
            .create_workflow_publication_idempotent(
                &room_id,
                wf.id(),
                endpoint.id(),
                None,
                None,
                Some("default".into()),
                Some("healthy-pub-env-damage".into()),
                Some("event_based".into()),
                None,
                vec![],
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                vec![agent.clone()],
                "local".into(),
            )
            .unwrap();
        let session = app.sessions().get_session(&room_id).unwrap();
        store
            .persist_workflow_runtime_transition(&session, "create_pub_before_env_damage")
            .unwrap();

        let conn = Connection::open(config.durable_state_path()).unwrap();
        let orig_pub: String = conn
            .query_row(
                "SELECT payload_json FROM durable_workflow_hot_entities
                 WHERE owner_id = ?1 AND session_id = ?2
                   AND entity_kind = 'publication' AND entity_id = ?3",
                rusqlite::params![&config.daemon_id, &room_id, publication.id()],
                |r| r.get(0),
            )
            .unwrap();
        let orig_snap: String = conn
            .query_row(
                "SELECT payload_json FROM durable_workflow_hot_entities
                 WHERE owner_id = ?1 AND session_id = ?2
                   AND entity_kind = 'publication_snapshot' AND entity_id = ?3",
                rusqlite::params![&config.daemon_id, &room_id, publication.id()],
                |r| r.get(0),
            )
            .unwrap();
        (room_id, publication.id().to_string(), orig_pub, orig_snap)
    };

    // Corrupt ONLY durable_room_environments for this Room.
    let conn = Connection::open(config.durable_state_path()).unwrap();
    conn.execute(
        "INSERT INTO durable_room_environments (owner_id, session_id, payload_json)
         VALUES (?1, ?2, '{corrupt-environment')",
        rusqlite::params![&config.daemon_id, &room_id],
    )
    .unwrap();
    drop(conn);

    // Start (degraded): extra access closes in memory, then a sibling workflow write runs.
    let app = DaemonApp::bootstrap(config.clone())
        .expect("startup succeeds with damaged room_environment and healthy publication pair");
    let room = app.sessions().get_session(&room_id).unwrap();
    assert!(room.workflow_publications().is_empty());
    assert!(room
        .durable_workflow_hot_state()
        .workflow_publication_snapshots
        .is_empty());

    app.sessions_mut()
        .create_workflow(&room_id, Some("sibling-after-env-damage".into()))
        .unwrap();
    let updated = app.sessions().get_session(&room_id).unwrap();
    app.durable_state_store()
        .persist_workflow_runtime_transition(&updated, "sibling_write_after_env_damage")
        .expect("sibling workflow write must preserve healthy publication pair on disk");

    // Also verify ordinary session.updated preserves workflow_publication_snapshots in event payload.
    let seq = app
        .durable_state_store()
        .append_event(
            "session.updated",
            Some(room_id.clone()),
            json!({ "session": &updated, "reason": "room_renamed" }),
        )
        .unwrap()
        .sequence;
    let written_event: serde_json::Value =
        serde_json::from_str(&raw_event_payload(&config.durable_state_path(), seq).unwrap())
            .unwrap();
    assert!(
        written_event["session"]["workflow_publication_snapshots"]
            .get(&pub_id)
            .is_some(),
        "ordinary session.updated on access-closed Room must preserve workflow_publication_snapshots"
    );

    let conn = Connection::open(config.durable_state_path()).unwrap();
    let pub_row: String = conn
        .query_row(
            "SELECT payload_json FROM durable_workflow_hot_entities
             WHERE owner_id = ?1 AND session_id = ?2
               AND entity_kind = 'publication' AND entity_id = ?3",
            rusqlite::params![&config.daemon_id, &room_id, &pub_id],
            |r| r.get(0),
        )
        .expect("publication row must stay untouched on disk after sibling workflow write");
    assert_eq!(pub_row, orig_pub_json);
    let snap_row: String = conn
        .query_row(
            "SELECT payload_json FROM durable_workflow_hot_entities
             WHERE owner_id = ?1 AND session_id = ?2
               AND entity_kind = 'publication_snapshot' AND entity_id = ?3",
            rusqlite::params![&config.daemon_id, &room_id, &pub_id],
            |r| r.get(0),
        )
        .expect(
            "publication_snapshot row must stay untouched on disk after sibling workflow write",
        );
    assert_eq!(snap_row, orig_snap_json);
}

#[test]
fn damaging_any_workflow_store_record_kind_preserves_every_other_row_across_writes_and_recovers_on_repair(
) {
    let all_kinds = [
        "workflow",
        "queue",
        "queued_prompt",
        "runtime_instance",
        "schedule",
        "console",
        "publication",
        "publication_snapshot",
        "workflow_run",
        "delivery_receipt",
    ];
    let mut failures = Vec::new();

    for target_kind in all_kinds {
        let config = DaemonConfig::for_tests();
        let (room_id, wf_id, pub_id) = {
            let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
            let store = app.durable_state_store();
            let mut svc = KernelSessionService::new(&mut app);
            let (room, agent) = svc
                .create_session(CreateSessionRequest::new(
                    format!("wf-matrix-{target_kind}"),
                    format!("wf-matrix-{target_kind}"),
                ))
                .unwrap();
            let room_id = room.id().to_string();
            let agent_id = agent.id().to_string();

            let wf = app
                .sessions_mut()
                .create_workflow(&room_id, Some("matrix-wf".into()))
                .unwrap();
            let node = app
                .sessions_mut()
                .add_workflow_node(&room_id, wf.id(), &agent_id)
                .unwrap();
            let mut session = app.sessions().get_session(&room_id).unwrap();
            session
                .workflow_mut(wf.id())
                .unwrap()
                .node_mut(node.id())
                .unwrap()
                .set_can_complete_workflow_run(true);
            app.sessions().restore_session(session);
            let endpoint = app
                .sessions_mut()
                .create_workflow_endpoint(&room_id, wf.id(), node.id(), Some("main".into()))
                .unwrap();
            let publication = app
                .sessions_mut()
                .create_workflow_publication_idempotent(
                    &room_id,
                    wf.id(),
                    endpoint.id(),
                    None,
                    None,
                    Some("default".into()),
                    Some("matrix-pub".into()),
                    Some("event_based".into()),
                    None,
                    vec![],
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    vec![agent.clone()],
                    "local".into(),
                )
                .unwrap();

            let mut session = app.sessions().get_session(&room_id).unwrap();
            let owner_user_id = session.owner_user_id().to_string();
            let gate_definition = chariox_app_runtime::workflow_gate::Definition {
                abi: chariox_app_runtime::workflow_gate::ABI.into(),
                module_sha256: chariox_app_runtime::workflow_gate::sha256(b"matrix-gate"),
                config: Default::default(),
                config_sha256: chariox_app_runtime::workflow_gate::sha256(b"{}"),
            };
            session
                .workflow_mut(wf.id())
                .unwrap()
                .set_gate(Some(gate_definition.clone()));
            let wf_rev = session.workflow(wf.id()).unwrap().revision();
            session.add_workflow_prompt_queue(crate::session::WorkflowPromptQueueDefinition::new(
                "queue-matrix-1",
                wf.id(),
                "custom-matrix",
                0,
            ));
            session.enqueue_workflow_prompt(crate::session::WorkflowQueuedPrompt::new(
                crate::session::WorkflowQueuedPromptInput {
                    id: "qp-matrix-1".to_string(),
                    queue_id: "queue-matrix-1".to_string(),
                    workflow_id: wf.id().to_string(),
                    endpoint_id: endpoint.id().to_string(),
                    prompt: Some("waiting prompt for matrix".to_string()),
                    publication_invocation: Some(
                        crate::session::WorkflowPublicationInvocationEnvelope {
                            http_method: None,
                            publication_id: publication.id().to_string(),
                            hook_id: None,
                            invocation_id: "receipt-matrix-1".to_string(),
                            transport: "app_event".to_string(),
                            endpoint_id: endpoint.id().to_string(),
                            queue_ref: Some("queue-matrix-1".to_string()),
                            input: json!({ "event": "hello" }),
                            artifacts: Vec::new(),
                            mode: None,
                            caller: json!({
                                "owner_id": owner_user_id,
                                "installation_id": "inst-app-1",
                            }),
                        },
                    ),
                    source: crate::session::WorkflowQueuedPromptSource::Event,
                    schedule_id: None,
                },
            ));
            let mut inst = crate::session::WorkflowEndpointRuntimeInstance::new(
                "inst-matrix-1",
                wf.id(),
                endpoint.id(),
                wf_rev,
                1,
                true,
                std::collections::BTreeMap::from([(node.id().to_string(), agent_id.clone())]),
                "/workspace",
            );
            inst.claim("run-matrix-1");
            session.add_workflow_runtime_instance(inst);
            session.add_workflow_schedule(crate::session::WorkflowScheduleDefinition::new(
                "sched-matrix-1",
                wf.id(),
                endpoint.id(),
                60,
                "tick",
                crate::session::WorkflowScheduleOverlapPolicy::Skip,
                None,
            ));
            let _ = session.ensure_workflow_console(wf.id());
            let mut run = crate::session::WorkflowRun::new(
                "run-matrix-1",
                wf.id(),
                endpoint.id(),
                node.id(),
                Some("waiting matrix run".into()),
                None,
                Vec::new(),
                Vec::new(),
            );
            run.set_status(crate::session::WorkflowRunStatus::Waiting);
            run.set_runtime_instance_context(
                "inst-matrix-1",
                crate::session::WorkflowQueuedPromptSource::Event,
                std::collections::BTreeMap::from([(node.id().to_string(), agent_id.clone())]),
            );
            session.create_workflow_run(run);
            let now_ms = crate::session::unix_epoch_ms();
            session.record_workflow_event_delivery_receipt(
                crate::session::WorkflowEventDeliveryReceipt {
                    delivery_id: "delivery-matrix-1".to_string(),
                    binding_id: publication.id().to_string(),
                    occurrence_id: "occ-matrix-1".to_string(),
                    queued_prompt_id: "qp-matrix-1".to_string(),
                    accepted_at_ms: now_ms,
                    expires_at_ms: now_ms.saturating_add(3_600_000),
                },
            );
            app.sessions().restore_session(session.clone());
            store
                .persist_workflow_runtime_transition(&session, "seed_all_workflow_store_kinds")
                .unwrap();

            // Seed side-table rows: app_outbox (for qp-matrix-1),
            // durable_workflow_dispatch_intents (for run-matrix-1), and
            // workflow_gate_entries (for wf + queue-matrix-1).
            let mut conn = Connection::open(config.durable_state_path()).unwrap();
            conn.execute(
                "INSERT INTO app_outbox(
                    owner_id, installation_id, receipt_id, automation_id, event_version,
                    occurrence_id, occurred_at_ms, event_name, schema_digest, content_digest,
                    automation_revision, accepted_generation, payload_json, accepted_at_ms,
                    expires_at_ms, state, revision, attempts, next_attempt_at_ms,
                    queued_session_id, queued_prompt_id, invocation_json, source_kind
                 ) VALUES (
                    ?1, 'inst-app-1', 'receipt-matrix-1', 'auto-matrix-1', 1,
                    'occ-outbox-1', ?2, 'item.created', 'schema-1', 'digest-1',
                    1, 0, '{\"event\":\"hello\"}', ?2,
                    ?3, 'queued', 1, 0, 0,
                    ?4, 'qp-matrix-1', '{\"from\":\"app\"}', 'app_event'
                 )",
                rusqlite::params![
                    &owner_user_id,
                    now_ms as i64,
                    now_ms.saturating_add(3_600_000) as i64,
                    &room_id
                ],
            )
            .unwrap();
            let intent_prompt_json = serde_json::to_string(
                session
                    .workflow_queued_prompts()
                    .iter()
                    .find(|p| p.id() == "qp-matrix-1")
                    .unwrap(),
            )
            .unwrap();
            conn.execute(
                "INSERT INTO durable_workflow_dispatch_intents(
                    owner_id, session_id, run_id, node_id, agent_id,
                    queued_json, operation_id, fingerprint, submitted, prompt_id
                 ) VALUES (
                    ?1, ?2, 'run-matrix-1', ?3, ?4,
                    ?5, 'op-intent-matrix-1', 'fp-intent-matrix-1', 0, NULL
                 )",
                rusqlite::params![
                    &config.daemon_id,
                    &room_id,
                    node.id(),
                    &agent_id,
                    &intent_prompt_json
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT OR IGNORE INTO workflow_gate_modules VALUES(?1, ?2, ?3, 0)",
                rusqlite::params![
                    &owner_user_id,
                    &gate_definition.module_sha256,
                    b"matrix-gate".as_slice()
                ],
            )
            .unwrap();
            let gate_template = crate::session::WorkflowQueuedPrompt::new(
                crate::session::WorkflowQueuedPromptInput {
                    id: "qp-gate-matrix-1".to_string(),
                    queue_id: "queue-matrix-1".to_string(),
                    workflow_id: wf.id().to_string(),
                    endpoint_id: endpoint.id().to_string(),
                    prompt: Some("gated prompt for matrix".to_string()),
                    publication_invocation: None,
                    source: crate::session::WorkflowQueuedPromptSource::Manual,
                    schedule_id: None,
                },
            );
            let gate_admission = crate::durable_state::workflow_gate::Admission::from_prompt(
                &session,
                session.workflow(wf.id()).unwrap(),
                gate_template,
                "binding-matrix-1".to_string(),
                chariox_app_runtime::workflow_gate::TriggerKind::Manual,
                "occ-gate-matrix-1".to_string(),
                now_ms.saturating_add(3_600_000),
                None,
                None,
                None,
            )
            .unwrap();
            let (sched_data, sched_schema) = crate::durable_state::workflow_gate::schedule::input(
                session
                    .workflow_schedules()
                    .iter()
                    .find(|s| s.id() == "sched-matrix-1")
                    .unwrap(),
                now_ms,
            )
            .unwrap();
            let sched_gate_template = crate::session::WorkflowQueuedPrompt::new(
                crate::session::WorkflowQueuedPromptInput {
                    id: "qp-sched-gate-matrix-1".to_string(),
                    queue_id: "queue-matrix-1".to_string(),
                    workflow_id: wf.id().to_string(),
                    endpoint_id: endpoint.id().to_string(),
                    prompt: Some("scheduled gated prompt for matrix".to_string()),
                    publication_invocation: None,
                    source: crate::session::WorkflowQueuedPromptSource::Scheduled,
                    schedule_id: None,
                },
            );
            let sched_gate_admission = crate::durable_state::workflow_gate::Admission::from_prompt(
                &session,
                session.workflow(wf.id()).unwrap(),
                sched_gate_template,
                "binding-sched-matrix-1".to_string(),
                chariox_app_runtime::workflow_gate::TriggerKind::Schedule,
                "occ-sched-gate-matrix-1".to_string(),
                now_ms.saturating_add(3_600_000),
                Some(sched_data),
                Some(sched_schema),
                None,
            )
            .unwrap();
            {
                let tx = conn.transaction().unwrap();
                crate::durable_state::workflow_gate::admission::accept_in(&tx, gate_admission)
                    .unwrap();
                crate::durable_state::workflow_gate::admission::accept_in(
                    &tx,
                    sched_gate_admission,
                )
                .unwrap();
                tx.commit().unwrap();
            }
            (room_id, wf.id().to_string(), publication.id().to_string())
        };

        let snapshot_store_rows = |db_path: &std::path::Path| {
            let conn = Connection::open(db_path).unwrap();
            let mut rows = std::collections::BTreeMap::<(String, String, String), String>::new();
            {
                let mut stmt = conn
                    .prepare(
                        "SELECT entity_kind, entity_id, payload_json
                         FROM durable_workflow_hot_entities
                         WHERE owner_id = ?1 AND session_id = ?2
                           AND entity_kind <> 'state_marker'",
                    )
                    .unwrap();
                let mut iter = stmt
                    .query(rusqlite::params![&config.daemon_id, &room_id])
                    .unwrap();
                while let Some(r) = iter.next().unwrap() {
                    rows.insert(
                        (
                            "hot".to_string(),
                            r.get::<_, String>(0).unwrap(),
                            r.get::<_, String>(1).unwrap(),
                        ),
                        r.get::<_, String>(2).unwrap(),
                    );
                }
            }
            {
                let mut stmt = conn
                    .prepare(
                        "SELECT run_id, payload_json FROM durable_workflow_runs
                         WHERE owner_id = ?1 AND session_id = ?2",
                    )
                    .unwrap();
                let mut iter = stmt
                    .query(rusqlite::params![&config.daemon_id, &room_id])
                    .unwrap();
                while let Some(r) = iter.next().unwrap() {
                    rows.insert(
                        (
                            "run".to_string(),
                            "workflow_run".to_string(),
                            r.get::<_, String>(0).unwrap(),
                        ),
                        r.get::<_, String>(1).unwrap(),
                    );
                }
            }
            {
                let mut stmt = conn
                    .prepare(
                        "SELECT delivery_id, payload_json FROM durable_event_delivery_receipts
                         WHERE owner_id = ?1 AND session_id = ?2",
                    )
                    .unwrap();
                let mut iter = stmt
                    .query(rusqlite::params![&config.daemon_id, &room_id])
                    .unwrap();
                while let Some(r) = iter.next().unwrap() {
                    rows.insert(
                        (
                            "receipt".to_string(),
                            "delivery_receipt".to_string(),
                            r.get::<_, String>(0).unwrap(),
                        ),
                        r.get::<_, String>(1).unwrap(),
                    );
                }
            }
            {
                let mut stmt = conn
                    .prepare(
                        "SELECT receipt_id, state, COALESCE(payload_json, ''), COALESCE(invocation_json, '')
                         FROM app_outbox
                         WHERE queued_session_id = ?1",
                    )
                    .unwrap();
                let mut iter = stmt.query(rusqlite::params![&room_id]).unwrap();
                while let Some(r) = iter.next().unwrap() {
                    rows.insert(
                        (
                            "outbox".to_string(),
                            "app_outbox".to_string(),
                            r.get::<_, String>(0).unwrap(),
                        ),
                        format!(
                            "{}|{}|{}",
                            r.get::<_, String>(1).unwrap(),
                            r.get::<_, String>(2).unwrap(),
                            r.get::<_, String>(3).unwrap(),
                        ),
                    );
                }
            }
            {
                let mut stmt = conn
                    .prepare(
                        "SELECT run_id, node_id, queued_json, submitted
                         FROM durable_workflow_dispatch_intents
                         WHERE owner_id = ?1 AND session_id = ?2",
                    )
                    .unwrap();
                let mut iter = stmt
                    .query(rusqlite::params![&config.daemon_id, &room_id])
                    .unwrap();
                while let Some(r) = iter.next().unwrap() {
                    rows.insert(
                        (
                            "intent".to_string(),
                            "dispatch_intent".to_string(),
                            format!(
                                "{}:{}",
                                r.get::<_, String>(0).unwrap(),
                                r.get::<_, String>(1).unwrap()
                            ),
                        ),
                        format!(
                            "{}|{}",
                            r.get::<_, String>(2).unwrap(),
                            r.get::<_, i64>(3).unwrap()
                        ),
                    );
                }
            }
            {
                let mut stmt = conn
                    .prepare(
                        "SELECT entry_id, disposition, body_json
                         FROM workflow_gate_entries
                         WHERE session_id = ?1",
                    )
                    .unwrap();
                let mut iter = stmt.query(rusqlite::params![&room_id]).unwrap();
                while let Some(r) = iter.next().unwrap() {
                    rows.insert(
                        (
                            "gate".to_string(),
                            "workflow_gate_entry".to_string(),
                            r.get::<_, String>(0).unwrap(),
                        ),
                        format!(
                            "{}|{}",
                            r.get::<_, String>(1).unwrap(),
                            r.get::<_, String>(2).unwrap()
                        ),
                    );
                }
            }
            rows
        };

        let before = snapshot_store_rows(&config.durable_state_path());
        assert_eq!(
            before.len(),
            15,
            "{target_kind}: expected all 15 workflow store + side-table rows seeded, got {:?}",
            before.keys().collect::<Vec<_>>()
        );

        let target_key = match target_kind {
            "workflow" => ("hot".to_string(), "workflow".to_string(), wf_id.clone()),
            "queue" => (
                "hot".to_string(),
                "queue".to_string(),
                "queue-matrix-1".to_string(),
            ),
            "queued_prompt" => (
                "hot".to_string(),
                "queued_prompt".to_string(),
                "qp-matrix-1".to_string(),
            ),
            "runtime_instance" => (
                "hot".to_string(),
                "runtime_instance".to_string(),
                "inst-matrix-1".to_string(),
            ),
            "schedule" => (
                "hot".to_string(),
                "schedule".to_string(),
                "sched-matrix-1".to_string(),
            ),
            "console" => ("hot".to_string(), "console".to_string(), wf_id.clone()),
            "publication" => ("hot".to_string(), "publication".to_string(), pub_id.clone()),
            "publication_snapshot" => (
                "hot".to_string(),
                "publication_snapshot".to_string(),
                pub_id.clone(),
            ),
            "workflow_run" => (
                "run".to_string(),
                "workflow_run".to_string(),
                "run-matrix-1".to_string(),
            ),
            "delivery_receipt" => (
                "receipt".to_string(),
                "delivery_receipt".to_string(),
                "delivery-matrix-1".to_string(),
            ),
            _ => unreachable!(),
        };
        let orig_target_payload = before.get(&target_key).unwrap().clone();
        let corrupt_payload = format!("{{\"corrupt_{target_kind}\":true}}");

        // Corrupt ONLY the target row on disk.
        {
            let conn = Connection::open(config.durable_state_path()).unwrap();
            let changed = match target_key.0.as_str() {
                "hot" => conn
                    .execute(
                        "UPDATE durable_workflow_hot_entities
                         SET payload_json = ?1
                         WHERE owner_id = ?2 AND session_id = ?3
                           AND entity_kind = ?4 AND entity_id = ?5",
                        rusqlite::params![
                            &corrupt_payload,
                            &config.daemon_id,
                            &room_id,
                            &target_key.1,
                            &target_key.2
                        ],
                    )
                    .unwrap(),
                "run" => conn
                    .execute(
                        "UPDATE durable_workflow_runs
                         SET payload_json = ?1
                         WHERE owner_id = ?2 AND session_id = ?3 AND run_id = ?4",
                        rusqlite::params![
                            &corrupt_payload,
                            &config.daemon_id,
                            &room_id,
                            &target_key.2
                        ],
                    )
                    .unwrap(),
                "receipt" => conn
                    .execute(
                        "UPDATE durable_event_delivery_receipts
                         SET payload_json = ?1
                         WHERE owner_id = ?2 AND session_id = ?3 AND delivery_id = ?4",
                        rusqlite::params![
                            &corrupt_payload,
                            &config.daemon_id,
                            &room_id,
                            &target_key.2
                        ],
                    )
                    .unwrap(),
                _ => unreachable!(),
            };
            assert_eq!(changed, 1, "{target_kind}: must corrupt exactly 1 row");
        }

        // Start #1 + ordinary write in that Room + Start #2.
        let sibling_wf_id = {
            let app = match DaemonApp::bootstrap(config.clone()) {
                Ok(app) => app,
                Err(e) => {
                    failures.push(format!("{target_kind}: start #1 failed: {e}"));
                    continue;
                }
            };
            let sibling = app
                .sessions_mut()
                .create_workflow(&room_id, Some("ordinary-sibling".into()))
                .unwrap();
            let updated = app.sessions().get_session(&room_id).unwrap();
            if let Err(e) = app
                .durable_state_store()
                .persist_workflow_runtime_transition(&updated, "ordinary_sibling_write")
            {
                failures.push(format!("{target_kind}: ordinary write failed: {e}"));
                continue;
            }
            sibling.id().to_string()
        };

        if let Err(e) = DaemonApp::bootstrap(config.clone()) {
            failures.push(format!("{target_kind}: start #2 failed: {e}"));
            continue;
        }

        let after_second_start = snapshot_store_rows(&config.durable_state_path());
        for (key, orig_json) in &before {
            let expected = if key == &target_key {
                &corrupt_payload
            } else {
                orig_json
            };
            match after_second_start.get(key) {
                None => failures.push(format!(
                    "{target_kind}: row {key:?} was DELETED after ordinary write + second start"
                )),
                Some(actual) if actual != expected => failures.push(format!(
                    "{target_kind}: row {key:?} was MUTATED on disk (expected len {}, got len {})",
                    expected.len(),
                    actual.len()
                )),
                Some(_) => {}
            }
        }
        assert!(
            after_second_start.contains_key(&(
                "hot".to_string(),
                "workflow".to_string(),
                sibling_wf_id.clone()
            )),
            "{target_kind}: ordinary sibling workflow write must persist"
        );

        // Repair the target row back to its original bytes, Start #3, and verify everything is back.
        {
            let conn = Connection::open(config.durable_state_path()).unwrap();
            match target_key.0.as_str() {
                "hot" => conn
                    .execute(
                        "UPDATE durable_workflow_hot_entities
                         SET payload_json = ?1
                         WHERE owner_id = ?2 AND session_id = ?3
                           AND entity_kind = ?4 AND entity_id = ?5",
                        rusqlite::params![
                            &orig_target_payload,
                            &config.daemon_id,
                            &room_id,
                            &target_key.1,
                            &target_key.2
                        ],
                    )
                    .unwrap(),
                "run" => conn
                    .execute(
                        "UPDATE durable_workflow_runs
                         SET payload_json = ?1
                         WHERE owner_id = ?2 AND session_id = ?3 AND run_id = ?4",
                        rusqlite::params![
                            &orig_target_payload,
                            &config.daemon_id,
                            &room_id,
                            &target_key.2
                        ],
                    )
                    .unwrap(),
                "receipt" => conn
                    .execute(
                        "UPDATE durable_event_delivery_receipts
                         SET payload_json = ?1
                         WHERE owner_id = ?2 AND session_id = ?3 AND delivery_id = ?4",
                        rusqlite::params![
                            &orig_target_payload,
                            &config.daemon_id,
                            &room_id,
                            &target_key.2
                        ],
                    )
                    .unwrap(),
                _ => unreachable!(),
            };
        }

        let repaired_app = DaemonApp::bootstrap(config.clone())
            .unwrap_or_else(|e| panic!("{target_kind}: start #3 after repair failed: {e}"));
        assert!(
            !repaired_app
                .durable_state_store()
                .has_startup_set_aside_records(),
            "{target_kind}: repaired start must have no set-aside records"
        );
        let room = repaired_app.sessions().get_session(&room_id).unwrap();
        let hot = room.durable_workflow_hot_state();
        if hot.workflows.iter().all(|w| w.id() != wf_id) {
            failures.push(format!("{target_kind}: workflow missing after repair"));
        }
        if hot.workflows.iter().all(|w| w.id() != sibling_wf_id) {
            failures.push(format!(
                "{target_kind}: sibling workflow missing after repair"
            ));
        }
        if hot
            .workflow_prompt_queues
            .iter()
            .all(|q| q.id() != "queue-matrix-1")
        {
            failures.push(format!("{target_kind}: queue missing after repair"));
        }
        if hot
            .workflow_queued_prompts
            .iter()
            .all(|p| p.id() != "qp-matrix-1")
        {
            failures.push(format!("{target_kind}: queued_prompt missing after repair"));
        }
        let primary_instances: Vec<_> = hot
            .workflow_runtime_instances
            .iter()
            .filter(|i| i.workflow_id() == wf_id && i.primary())
            .collect();
        if primary_instances.len() != 1
            || primary_instances[0].id() != "inst-matrix-1"
            || primary_instances[0].status()
                == crate::session::WorkflowEndpointRuntimeInstanceStatus::Stale
            || primary_instances[0].active_run_id() != Some("run-matrix-1")
        {
            failures.push(format!(
                "{target_kind}: expected exactly 1 non-stale primary runtime_instance claiming run-matrix-1 after repair, got {primary_instances:?}"
            ));
        }
        if hot
            .workflow_schedules
            .iter()
            .all(|s| s.id() != "sched-matrix-1")
        {
            failures.push(format!("{target_kind}: schedule missing after repair"));
        }
        if hot
            .workflow_consoles
            .iter()
            .all(|c| c.workflow_id() != wf_id)
        {
            failures.push(format!("{target_kind}: console missing after repair"));
        }
        if hot.workflow_publications.iter().all(|p| p.id() != pub_id) {
            failures.push(format!("{target_kind}: publication missing after repair"));
        }
        if !hot.workflow_publication_snapshots.contains_key(&pub_id) {
            failures.push(format!(
                "{target_kind}: publication_snapshot missing after repair"
            ));
        }
        if room.workflow_runs().iter().all(|r| {
            r.id() != "run-matrix-1" || r.status() != crate::session::WorkflowRunStatus::Waiting
        }) {
            failures.push(format!(
                "{target_kind}: active Waiting workflow_run missing after repair"
            ));
        }
        let repaired_rows = snapshot_store_rows(&config.durable_state_path());
        if repaired_rows.get(&(
            "outbox".to_string(),
            "app_outbox".to_string(),
            "receipt-matrix-1".to_string(),
        )) != before.get(&(
            "outbox".to_string(),
            "app_outbox".to_string(),
            "receipt-matrix-1".to_string(),
        )) {
            failures.push(format!(
                "{target_kind}: app_outbox row mutated after repair (expected {:?}, got {:?})",
                before.get(&(
                    "outbox".to_string(),
                    "app_outbox".to_string(),
                    "receipt-matrix-1".to_string(),
                )),
                repaired_rows.get(&(
                    "outbox".to_string(),
                    "app_outbox".to_string(),
                    "receipt-matrix-1".to_string(),
                ))
            ));
        }
        if !room
            .workflow_event_delivery_receipts()
            .contains_key("delivery-matrix-1")
        {
            failures.push(format!(
                "{target_kind}: delivery_receipt missing after repair"
            ));
        }
    }

    assert!(
        failures.is_empty(),
        "workflow store preservation matrix failed:\n{}",
        failures.join("\n")
    );
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2542: going back from v0.1.3 keeps the call list. v0.1.2 refuses a stored snapshot with a field it does not
//! know, and one such row makes its whole list unreadable.
use std::path::Path;

use rusqlite::{params, Connection};
use serde::Deserialize;

use super::*;
use crate::local::{
    CallAudioOwner, CallAudioRoute, CallAudit, CallDirection, CallHandler, CallState, CallTextLock,
    CallTranscriptSpeaker,
};
use crate::transport::relay_crypto;

/// `CallSnapshot` as v0.1.2 (0f9dfeac0cdc) reads it; the types inside it are the same in both versions.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct OldCallSnapshot {
    call_id: String,
    direction: CallDirection,
    number: Option<String>,
    contact_name: Option<String>,
    state: CallState,
    handler: CallHandler,
    audio: CallAudioRoute,
    #[serde(default)]
    audio_owner: Option<CallAudioOwner>,
    started_at_ms: u64,
    answered_at_ms: Option<u64>,
    ended_at_ms: Option<u64>,
    audit: CallAudit,
    #[serde(default)]
    agent_unavailable: Option<String>,
    #[serde(default)]
    text_locked: Option<CallTextLock>,
}

/// The list and each call, with the statements of v0.1.2.
fn read_by_the_old_program(path: &Path) -> Result<Vec<String>, String> {
    let connection = Connection::open(path).unwrap();
    let rows = connection
        .prepare(
            "SELECT snapshot_json, sealed_json FROM durable_calls WHERE started_at_ms < ?1
             ORDER BY started_at_ms DESC, call_id DESC LIMIT ?2",
        )
        .unwrap()
        .query_map(params![i64::MAX, 50], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    let mut ids = Vec::new();
    for (json, sealed) in rows {
        let listed: OldCallSnapshot = serde_json::from_str(&json).map_err(|e| e.to_string())?;
        stored_words(sealed).unwrap();
        let (json, lines): (String, String) = connection
            .query_row(
                "SELECT snapshot_json, transcript_json, sealed_json FROM durable_calls
                 WHERE call_id = ?1",
                params![listed.call_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        let detail: OldCallSnapshot = serde_json::from_str(&json).map_err(|e| e.to_string())?;
        serde_json::from_str::<Vec<CallTranscriptLine>>(&lines).map_err(|e| e.to_string())?;
        ids.push(detail.call_id);
    }
    Ok(ids)
}

/// Writes a call as v0.1.2 does.
fn written_by_the_old_program(path: &Path, call: &CallSnapshot) {
    assert_eq!(call.end_cause, None, "v0.1.2 knows no cause");
    Connection::open(path)
        .unwrap()
        .execute(
            "INSERT INTO durable_calls (call_id, started_at_ms, snapshot_json, transcript_json, sealed_json)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(call_id) DO UPDATE SET snapshot_json = excluded.snapshot_json,
                 transcript_json = excluded.transcript_json, sealed_json = excluded.sealed_json
             WHERE json_extract(durable_calls.snapshot_json, '$.ended_at_ms') IS NULL
                OR json_extract(excluded.snapshot_json, '$.ended_at_ms') IS NOT NULL",
            params![
                call.call_id,
                i64::try_from(call.started_at_ms).unwrap(),
                serde_json::to_string(call).unwrap(),
                "[]",
                None::<String>
            ],
        )
        .unwrap();
}

/// Writes a call as the trials of v0.1.3 did: with its cause in the snapshot.
fn written_by_a_trial(path: &Path, call: &CallSnapshot) {
    let json = serde_json::to_string(call).unwrap();
    assert!(json.contains("\"end_cause\""));
    Connection::open(path)
        .unwrap()
        .execute(
            "INSERT INTO durable_calls (call_id, started_at_ms, snapshot_json) VALUES (?1, ?2, ?3)",
            params![
                call.call_id,
                i64::try_from(call.started_at_ms).unwrap(),
                json
            ],
        )
        .unwrap();
}

fn outgoing(call_id: &str, started_at_ms: u64, end_cause: Option<CallEndCause>) -> CallSnapshot {
    serde_json::from_value(serde_json::json!({
        "call_id": call_id,
        "direction": "outgoing",
        "number": "+12025550123",
        "contact_name": "Mia",
        "state": { "phase": "ended", "reason": "dropped" },
        "handler": { "kind": "none" },
        "audio": CallAudioRoute::default(),
        "started_at_ms": started_at_ms,
        "answered_at_ms": null,
        "ended_at_ms": started_at_ms + 5_000,
        "audit": {
            "voice_mode": "none",
            "voice_services": [],
            "disclosure_played": false,
            "tools_used": [],
            "audio_kept": false,
        },
        "end_cause": end_cause,
    }))
    .unwrap()
}

fn lines() -> Vec<CallTranscriptLine> {
    vec![CallTranscriptLine {
        seq: 1,
        at_ms: 1_500,
        speaker: CallTranscriptSpeaker::Note,
        text: "Calling".into(),
        is_final: true,
    }]
}

fn causes(store: &DurableKernelStateStore) -> Vec<(String, Option<CallEndCause>)> {
    store
        .call_history(None, 50)
        .unwrap()
        .into_iter()
        .map(|listed| {
            let (call, _) = store.call(&listed.call_id).unwrap().unwrap();
            assert_eq!(call.end_cause, listed.end_cause);
            (call.call_id, call.end_cause)
        })
        .collect()
}

#[test]
fn row2542_the_old_program_reads_calls_with_an_end_cause() {
    let dir = crate::test_support::TestWorktree::new("calls-cause-old-reads");
    let path = dir.path().join("state.sqlite3");
    let store = DurableKernelStateStore::open(path.clone()).unwrap();
    let mut ids = Vec::new();
    for (at, cause) in (1_000_u64..).step_by(1_000).zip(CallEndCause::ALL) {
        store
            .save_call(&outgoing(cause.code(), at, Some(cause)), &lines())
            .unwrap();
        ids.insert(0, cause.code().to_owned());
    }
    assert_eq!(read_by_the_old_program(&path), Ok(ids.clone()));

    // The texts of these calls are locked later, and a new call is written locked.
    let public_key = relay_crypto::public_key_from_private_key_base64(
        &relay_crypto::generate_private_key_base64(),
    )
    .unwrap();
    store.lock_texts_with(&public_key).unwrap();
    store
        .save_call(
            &outgoing("locked", 90_000, Some(CallEndCause::Busy)),
            &lines(),
        )
        .unwrap();
    ids.insert(0, "locked".into());
    assert_eq!(read_by_the_old_program(&path), Ok(ids));
    let mut expected = vec![("locked".to_owned(), Some(CallEndCause::Busy))];
    expected.extend(
        CallEndCause::ALL
            .into_iter()
            .rev()
            .map(|cause| (cause.code().to_owned(), Some(cause))),
    );
    assert_eq!(causes(&store), expected);
}

#[test]
fn row2542_the_end_cause_is_there_after_a_restart_and_a_later_save() {
    let dir = crate::test_support::TestWorktree::new("calls-cause-restart");
    let path = dir.path().join("state.sqlite3");
    let store = DurableKernelStateStore::open(path.clone()).unwrap();
    let refused = outgoing("call-1", 1_000, Some(CallEndCause::CreditOrBarred));
    store.save_call(&refused, &lines()).unwrap();
    store
        .save_call(&outgoing("call-2", 2_000, None), &[])
        .unwrap();
    drop(store);

    let store = DurableKernelStateStore::open(path).unwrap();
    assert_eq!(store.call("call-1").unwrap(), Some((refused, lines())));
    // An agent's summary comes after the end: read, changed, saved.
    let (mut call, transcript) = store.call("call-1").unwrap().unwrap();
    call.audit.summary = Some("No credit".into());
    store.save_call(&call, &transcript).unwrap();
    assert_eq!(store.call("call-1").unwrap(), Some((call, transcript)));
    assert_eq!(
        causes(&store),
        [
            ("call-2".to_owned(), None),
            ("call-1".to_owned(), Some(CallEndCause::CreditOrBarred)),
        ]
    );
}

#[test]
fn row2542_a_trial_row_is_read_and_becomes_readable_for_the_old_program() {
    let dir = crate::test_support::TestWorktree::new("calls-cause-trial");
    let path = dir.path().join("state.sqlite3");
    drop(DurableKernelStateStore::open(path.clone()).unwrap());
    // The table as a trial left it: without the column, if this version has one.
    let connection = Connection::open(&path).unwrap();
    let _ = connection.execute_batch("ALTER TABLE durable_calls DROP COLUMN end_cause;");
    connection
        .execute(
            "INSERT INTO durable_calls (call_id, started_at_ms, snapshot_json) VALUES ('damaged', 1, '{')",
            [],
        )
        .unwrap();
    drop(connection);
    written_by_a_trial(&path, &outgoing("trial", 1_000, Some(CallEndCause::Busy)));

    // A damaged row does not stop the start.
    let store = DurableKernelStateStore::open(path.clone()).unwrap();
    store.delete_call("damaged", Vec::new()).unwrap();
    // A trial that ran once more after this version.
    let again = outgoing("trial-again", 2_000, Some(CallEndCause::NoAnswer));
    written_by_a_trial(&path, &again);
    assert_eq!(
        causes(&store),
        [
            ("trial-again".to_owned(), Some(CallEndCause::NoAnswer)),
            ("trial".to_owned(), Some(CallEndCause::Busy)),
        ]
    );
    store.save_call(&again, &[]).unwrap();
    assert_eq!(
        read_by_the_old_program(&path),
        Ok(vec!["trial-again".to_owned(), "trial".to_owned()])
    );
}

#[test]
fn row2542_the_old_program_writes_into_the_new_table_and_the_cause_stays() {
    let dir = crate::test_support::TestWorktree::new("calls-cause-old-writes");
    let path = dir.path().join("state.sqlite3");
    let store = DurableKernelStateStore::open(path.clone()).unwrap();
    store
        .save_call(
            &outgoing("call-1", 1_000, Some(CallEndCause::Declined)),
            &[],
        )
        .unwrap();
    drop(store);

    written_by_the_old_program(&path, &outgoing("old-call", 2_000, None));
    let mut later = outgoing("call-1", 1_000, None);
    later.audit.summary = Some("A later summary".into());
    written_by_the_old_program(&path, &later);

    // This version again: nothing of either program is lost.
    let store = DurableKernelStateStore::open(path).unwrap();
    assert_eq!(
        causes(&store),
        [
            ("old-call".to_owned(), None),
            ("call-1".to_owned(), Some(CallEndCause::Declined)),
        ]
    );
    let (call, _) = store.call("call-1").unwrap().unwrap();
    assert_eq!(call.audit.summary.as_deref(), Some("A later summary"));
}

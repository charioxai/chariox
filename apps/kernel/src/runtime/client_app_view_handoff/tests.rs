use super::*;
use serde_json::json;

fn key(gen: u64, op_id: &str) -> OperationKey {
    OperationKey {
        owner_id: "alice".into(),
        scope_id: "room-1".into(),
        installation_id: "app-univer".into(),
        generation: gen,
        operation_id: op_id.into(),
    }
}

fn ordinary_req(
    gen: u64,
    view_id: &str,
    op_id: &str,
    method: &str,
    digest: &str,
) -> MutationAdmissionRequest {
    MutationAdmissionRequest {
        key: key(gen, op_id),
        view_id: view_id.into(),
        method: method.into(),
        input_digest: digest.into(),
        prepare_save: false,
        expected_state_revision: Some("rev-1".into()),
        draft_ref: None,
    }
}

fn upload_chunked_draft(
    store: &HandoffStore,
    handoff_id: &str,
    entity_id: &str,
    base_revision: &str,
    payload: &[u8],
    now_ms: u64,
) -> DraftRef {
    let sha = sha256_hex(payload);
    let upload_id = store
        .begin_draft_upload(
            "alice",
            "app-univer",
            handoff_id,
            entity_id,
            base_revision,
            payload.len(),
            &sha,
            now_ms,
        )
        .unwrap();
    for chunk in payload.chunks(MAX_DRAFT_CHUNK_BYTES) {
        store
            .append_draft_chunk(&upload_id, "alice", chunk)
            .unwrap();
    }
    store
        .finish_draft_upload(&upload_id, "alice", now_ms)
        .unwrap()
}

#[test]
fn dedupe_lookup_first_preserves_committed_receipt_and_persists_not_admitted_across_abort() {
    let store = HandoffStore::open_in_memory().unwrap();
    let coord = ClientAppViewHandoffCoordinator::new(store);
    coord
        .register_installation("alice", "app-univer", 1)
        .unwrap();
    coord
        .register_open_view("alice", "app-univer", "view-1")
        .unwrap();

    // 1. Pre-fence operation is admitted and committed before PreparingUpdate.
    let pre_fence = ordinary_req(1, "view-1", "op-pre-1", "update_cell", "digest-a");
    let AdmissionDecision::Admitted(_) = coord.admit_mutation(&pre_fence, 1_000).unwrap() else {
        panic!("expected pre-fence operation to be admitted");
    };
    coord
        .settle_mutation(
            &pre_fence.key,
            OperationState::Committed {
                result: json!({"rev": "2"}),
            },
            1_050,
        )
        .unwrap();

    // 2. Enter PreparingUpdate (closes ordinary admission and Open).
    let notice = coord
        .begin_prepare_update("alice", "app-univer", 2, 2_000, None)
        .unwrap();
    assert_eq!(notice.participants, vec!["view-1"]);

    // 3. Replaying the already-committed pre-fence op during PreparingUpdate MUST return
    //    the existing Committed receipt (dedupe-lookup-first), NEVER APP_UPDATE_PREPARING!
    let AdmissionDecision::Deduplicated(receipt) = coord.admit_mutation(&pre_fence, 2_010).unwrap()
    else {
        panic!("expected existing committed receipt");
    };
    assert_eq!(
        receipt.state,
        OperationState::Committed {
            result: json!({"rev": "2"}),
        }
    );

    // 4. Reusing the same op_id with a different digest fails with Conflict.
    let mut bad_digest = pre_fence.clone();
    bad_digest.input_digest = "digest-tampered".into();
    assert!(matches!(
        coord.admit_mutation(&bad_digest, 2_020),
        Err(HandoffError::Conflict(_))
    ));

    // 5. Unseen ordinary mutation during PreparingUpdate is refused with durable NotAdmitted.
    let unseen = ordinary_req(1, "view-1", "op-unseen-1", "update_cell", "digest-b");
    let AdmissionDecision::RefusedNotAdmitted { reason, receipt } =
        coord.admit_mutation(&unseen, 2_030).unwrap()
    else {
        panic!("expected RefusedNotAdmitted");
    };
    assert_eq!(reason, REASON_APP_UPDATE_PREPARING);
    assert_eq!(
        receipt.state,
        OperationState::NotAdmitted {
            reason: REASON_APP_UPDATE_PREPARING.into(),
        }
    );
    assert!(receipt.retain_until_ms >= 2_030 + RECEIPT_RETENTION_MS);

    // 6. Abort the update: admission reopens on gen 1, but GetAppViewOperation on the refused
    //    op_id STILL returns durable NotAdmitted (>= 24h retention across abort!).
    let abort = coord
        .abort_update(
            "alice",
            "app-univer",
            &notice.handoff_id,
            "migration_failed",
        )
        .unwrap();
    assert_eq!(abort.restored_generation, 1);

    let persisted = coord.get_operation(&unseen.key).unwrap().unwrap();
    assert_eq!(
        persisted.state,
        OperationState::NotAdmitted {
            reason: REASON_APP_UPDATE_PREPARING.into(),
        }
    );

    // 7. Retrying the old op_id on gen 1 deduplicates to NotAdmitted, while retrying with a
    //    fresh attempt-bumped deterministic handoff operation_id admits cleanly!
    let AdmissionDecision::Deduplicated(deduped_refusal) =
        coord.admit_mutation(&unseen, 3_000).unwrap()
    else {
        panic!("expected dedupe to NotAdmitted on original op_id");
    };
    assert!(matches!(
        deduped_refusal.state,
        OperationState::NotAdmitted { .. }
    ));

    let fresh_id = deterministic_handoff_operation_id(&notice.handoff_id, 0, 0, 1);
    let fresh_req = ordinary_req(1, "view-1", &fresh_id, "update_cell", "digest-b");
    assert!(matches!(
        coord.admit_mutation(&fresh_req, 3_010).unwrap(),
        AdmissionDecision::Admitted(_)
    ));
}

#[test]
fn prepare_save_validates_pinned_draft_ref_while_preserving_existing_dedupe() {
    let store = HandoffStore::open_in_memory().unwrap();
    let coord = ClientAppViewHandoffCoordinator::new(store.clone());
    coord
        .register_installation("alice", "app-univer", 1)
        .unwrap();
    coord
        .register_open_view("alice", "app-univer", "view-1")
        .unwrap();

    let notice = coord
        .begin_prepare_update("alice", "app-univer", 2, 1_000, None)
        .unwrap();

    // Missing / fabricated draft_ref MUST be refused before admitting a Pending receipt.
    let fake_ref = DraftRef {
        ref_id: "draft-ref-missing".into(),
        total_bytes: 12,
        sha256: "a".repeat(64),
        entity_id: "workbook-1".into(),
        base_revision: "rev-1".into(),
    };
    let bad_req = MutationAdmissionRequest {
        key: key(1, "prep-fake"),
        view_id: "view-1".into(),
        method: "save_draft".into(),
        input_digest: "d-fake".into(),
        prepare_save: true,
        expected_state_revision: None,
        draft_ref: Some(fake_ref),
    };
    assert!(matches!(
        coord.admit_mutation(&bad_req, 1_010),
        Err(HandoffError::NotFound(_))
    ));
    assert!(coord.get_operation(&bad_req.key).unwrap().is_none());

    // A draft uploaded for a DIFFERENT handoff_id MUST also be rejected.
    let wrong_handoff_ref = upload_chunked_draft(
        &store,
        "other-handoff",
        "workbook-1",
        "rev-1",
        b"hello",
        1_020,
    );
    let wrong_handoff_req = MutationAdmissionRequest {
        key: key(1, "prep-wrong-handoff"),
        view_id: "view-1".into(),
        method: "save_draft".into(),
        input_digest: "d-wrong".into(),
        prepare_save: true,
        expected_state_revision: None,
        draft_ref: Some(wrong_handoff_ref),
    };
    assert!(matches!(
        coord.admit_mutation(&wrong_handoff_req, 1_030),
        Err(HandoffError::IntegrityMismatch(_))
    ));

    // A valid pinned draft for THIS handoff admits cleanly, and once admitted, replaying
    // the same op_id deduplicates even if the draft is later unpinned.
    let valid_ref = upload_chunked_draft(
        &store,
        &notice.handoff_id,
        "workbook-1",
        "rev-1",
        b"real-draft",
        1_040,
    );
    let valid_req = MutationAdmissionRequest {
        key: key(1, "prep-valid"),
        view_id: "view-1".into(),
        method: "save_draft".into(),
        input_digest: "d-valid".into(),
        prepare_save: true,
        expected_state_revision: None,
        draft_ref: Some(valid_ref.clone()),
    };
    assert!(matches!(
        coord.admit_mutation(&valid_req, 1_050).unwrap(),
        AdmissionDecision::Admitted(_)
    ));
    store
        .unpin_draft("alice", "app-univer", &valid_ref.ref_id, 1_060)
        .unwrap();
    assert!(matches!(
        coord.admit_mutation(&valid_req, 1_070).unwrap(),
        AdmissionDecision::Deduplicated(_)
    ));
}

#[test]
fn chunked_400kib_draft_ref_and_durable_checkpoints_survive_crashes_and_schema_migrations() {
    let temp = tempfile::tempdir().unwrap();
    let handoff_db = temp.path().join("handoff-migration-exempt.db");
    let app_db = temp.path().join("app-managed-state.db");

    // Simulate a ~400 KiB Univer workbook payload transferred in <= 192 KiB chunks.
    let payload_v1: Vec<u8> = (0..(400 * 1024)).map(|i| (i % 251) as u8).collect();
    let payload_v2: Vec<u8> = (0..(410 * 1024)).map(|i| ((i * 3) % 251) as u8).collect();

    let store = HandoffStore::open(&handoff_db).unwrap();

    // Oversized chunk (> 192 KiB) must be refused.
    let sha1 = sha256_hex(&payload_v1);
    let upload_bad = store
        .begin_draft_upload(
            "alice",
            "app-univer",
            "h-1",
            "workbook-1",
            "rev-10",
            payload_v1.len(),
            &sha1,
            100,
        )
        .unwrap();
    assert!(matches!(
        store.append_draft_chunk(&upload_bad, "alice", &vec![0u8; MAX_DRAFT_CHUNK_BYTES + 1]),
        Err(HandoffError::LimitExceeded(_))
    ));

    // Bad SHA-256 must be refused at finish.
    let upload_tampered = store
        .begin_draft_upload(
            "alice",
            "app-univer",
            "h-1",
            "workbook-1",
            "rev-10",
            16,
            &"0".repeat(64),
            100,
        )
        .unwrap();
    store
        .append_draft_chunk(&upload_tampered, "alice", &[1u8; 16])
        .unwrap();
    assert!(matches!(
        store.finish_draft_upload(&upload_tampered, "alice", 100),
        Err(HandoffError::IntegrityMismatch(_))
    ));

    // Upload valid ~400 KiB draft via <= 192 KiB chunks.
    let ref_v1 = upload_chunked_draft(&store, "h-1", "workbook-1", "rev-10", &payload_v1, 100);
    assert_eq!(ref_v1.total_bytes, 400 * 1024);
    assert_eq!(ref_v1.sha256, sha1);

    // Boundary 1 crash test: persist write-ahead possibly_sent BEFORE transport handoff,
    // simulate process crash + destructive App schema migration, then reopen SQLite!
    let mut checkpoint = HandoffCheckpoint::new(
        "h-1",
        "alice",
        "room-1",
        "app-univer",
        CheckpointDraft::PinnedRef(ref_v1.clone()),
    );
    let op_id = checkpoint
        .record_possibly_sent_durable(&store, 2, 0, "update_cell", "dig-cell", 150)
        .unwrap();
    // Simulate committed receipt on gen 2 while client crashed before seeing reply.
    store
        .admit_or_dedupe_operation(&key(2, &op_id), "update_cell", "dig-cell", false, None, 155)
        .unwrap();
    store
        .settle_operation(
            &key(2, &op_id),
            OperationState::Committed {
                result: json!({"rev": "11"}),
            },
            160,
        )
        .unwrap();

    // Simulate a destructive schema-changing migration wiping/rebuilding the App's own DB.
    {
        let app_conn = rusqlite::Connection::open(&app_db).unwrap();
        app_conn
            .execute_batch("CREATE TABLE docs (id TEXT); DROP TABLE docs; CREATE TABLE docs_v2 (id TEXT, rev INT);")
            .unwrap();
    }
    drop(store);

    // Reopen migration-exempt handoff store after crash: BOTH pinned ~400 KiB draft AND
    // durable write-ahead possibly_sent checkpoint survive and classify the committed op!
    let reopened = HandoffStore::open(&handoff_db).unwrap();
    let stored = reopened
        .read_pinned_draft("alice", "app-univer", &ref_v1.ref_id)
        .unwrap();
    assert_eq!(stored.payload, payload_v1);
    let mut recovered_cp = reopened
        .load_checkpoint("alice", "app-univer", "h-1")
        .unwrap()
        .expect("durable checkpoint survives crash");
    assert_eq!(
        recovered_cp
            .possibly_sent
            .as_ref()
            .map(|p| p.operation_id.as_str()),
        Some(op_id.as_str())
    );
    assert_eq!(
        recovered_cp
            .classify_in_flight_head(&reopened, 0, true, true)
            .unwrap(),
        HeadClassification::RecordCommittedAndContinue {
            step: 0,
            result: json!({"rev": "11"}),
        }
    );

    // Boundary 2 crash test: advance_checkpoint durably persists replacement checkpoint with
    // ref_v2 FIRST, then unpins ref_v1; reopening SQLite observes ref_v2 persisted and readable!
    let ref_v2 = upload_chunked_draft(&reopened, "h-1", "workbook-1", "rev-11", &payload_v2, 200);
    recovered_cp
        .advance_checkpoint(
            &reopened,
            CheckpointDraft::PinnedRef(ref_v2.clone()),
            0,
            250,
        )
        .unwrap();
    drop(reopened);

    let reopened2 = HandoffStore::open(&handoff_db).unwrap();
    let reloaded_after_advance = reopened2
        .load_checkpoint("alice", "app-univer", "h-1")
        .unwrap()
        .unwrap();
    assert_eq!(reloaded_after_advance.checkpoint_seq, 0);
    assert_eq!(
        reloaded_after_advance.base_draft,
        CheckpointDraft::PinnedRef(ref_v2.clone())
    );
    assert!(matches!(
        reopened2.read_pinned_draft("alice", "app-univer", &ref_v1.ref_id),
        Err(HandoffError::Conflict(_))
    ));
    let stored_v2 = reopened2
        .read_pinned_draft("alice", "app-univer", &ref_v2.ref_id)
        .unwrap();
    assert_eq!(stored_v2.payload, payload_v2);
}

#[tokio::test]
async fn open_waiter_retains_completion_after_abort_and_late_prepare_ready_is_rejected() {
    let store = HandoffStore::open_in_memory().unwrap();
    let coord = ClientAppViewHandoffCoordinator::new(store.clone());
    coord
        .register_installation("alice", "app-univer", 1)
        .unwrap();
    coord
        .register_open_view("alice", "app-univer", "view-a")
        .unwrap();

    // Commit A (gen 1) -> B (gen 2) cleanly after prepareReady + drain.
    let notice_ab = coord
        .begin_prepare_update("alice", "app-univer", 2, 1_000, None)
        .unwrap();
    // Abandoned upload for notice_ab will be cleaned up automatically on commit.
    let _abandoned = store
        .begin_draft_upload(
            "alice",
            "app-univer",
            &notice_ab.handoff_id,
            "wb-1",
            "rev-1",
            32,
            &"b".repeat(64),
            1_005,
        )
        .unwrap();
    assert_eq!(store.active_upload_count().unwrap(), 1);

    let valid_save = MutationAdmissionRequest {
        key: key(1, "prep-1"),
        view_id: "view-a".into(),
        method: "save_draft".into(),
        input_digest: "d1".into(),
        prepare_save: true,
        expected_state_revision: Some("rev-5".into()),
        draft_ref: None,
    };
    assert!(matches!(
        coord.admit_mutation(&valid_save, 1_020).unwrap(),
        AdmissionDecision::Admitted(_)
    ));
    let ready = coord
        .mark_prepare_ready(
            "alice",
            "app-univer",
            &notice_ab.handoff_id,
            "view-a",
            None,
            1_030,
        )
        .unwrap();
    assert!(ready.prepare_saves_closed);
    // Quiescence is NOT ready until prep-1 settles!
    assert!(!coord
        .check_quiescence_ready("alice", "app-univer", &notice_ab.handoff_id)
        .unwrap());
    // Wrong handoff_id cannot commit.
    assert!(matches!(
        coord.commit_update("alice", "app-univer", "handoff-wrong"),
        Err(HandoffError::Conflict(_))
    ));
    coord
        .settle_mutation(
            &valid_save.key,
            OperationState::Committed {
                result: json!({"saved": true}),
            },
            1_050,
        )
        .unwrap();
    let committed = coord
        .commit_update("alice", "app-univer", &notice_ab.handoff_id)
        .unwrap();
    assert_eq!(committed.active_generation, 2);
    assert!(coord
        .is_generation_fenced("alice", "app-univer", 1)
        .unwrap());
    // Abandoned upload slot was reclaimed on commit!
    assert_eq!(store.active_upload_count().unwrap(), 0);

    // B (gen 2) -> C (gen 3): caller receives OpenWaiter, abort completes BEFORE caller
    // calls waiter.wait().await -> waiter MUST still return immediately (never strand!).
    let notice_bc = coord
        .begin_prepare_update("alice", "app-univer", 3, 2_000, None)
        .unwrap();
    let OpenGate::Held { waiter, .. } = coord.check_open_admission("alice", "app-univer").unwrap()
    else {
        panic!("expected OpenGate::Held during B -> C PreparingUpdate");
    };
    coord
        .abort_update("alice", "app-univer", &notice_bc.handoff_id, "c_aborted")
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_millis(200), waiter.wait())
        .await
        .expect("OpenWaiter must retain completion even if awaited after abort")
        .expect("abort wakes OpenWaiter cleanly");

    // Late prepareReady at or after deadline_ms MUST be rejected so an expired handoff
    // can never become committable before handle_prepare_timeout runs!
    coord
        .register_open_view("alice", "app-univer", "view-b")
        .unwrap();
    let notice_timeout = coord
        .begin_prepare_update("alice", "app-univer", 3, 10_000, Some(5_000))
        .unwrap();
    assert!(matches!(
        coord.mark_prepare_ready(
            "alice",
            "app-univer",
            &notice_timeout.handoff_id,
            "view-b",
            None,
            15_000,
        ),
        Err(HandoffError::Conflict(_))
    ));
    let timed_out = coord
        .handle_prepare_timeout("alice", "app-univer", 15_000)
        .unwrap()
        .expect("timeout should trigger at deadline");
    assert_eq!(timed_out.handoff_id, notice_timeout.handoff_id);
    assert_eq!(timed_out.restored_generation, 2);
    assert_eq!(timed_out.timed_out_views, vec!["view-b"]);

    // Abandoned uploads past UPLOAD_TTL_MS are automatically reclaimed when a later upload starts.
    for i in 0..128 {
        store
            .begin_draft_upload(
                "alice",
                "app-univer",
                &format!("stale-{i}"),
                "wb",
                "rev-1",
                8,
                &"c".repeat(64),
                20_000,
            )
            .unwrap();
    }
    assert_eq!(store.active_upload_count().unwrap(), 128);
    // Starting an upload after UPLOAD_TTL_MS reclaims all 128 stale slots cleanly!
    store
        .begin_draft_upload(
            "alice",
            "app-univer",
            "fresh",
            "wb",
            "rev-2",
            8,
            &"d".repeat(64),
            20_000 + UPLOAD_TTL_MS,
        )
        .unwrap();
    assert_eq!(store.active_upload_count().unwrap(), 1);
}

#[test]
fn superseding_a_to_b_to_c_covers_all_five_head_classification_branches() {
    let store = HandoffStore::open_in_memory().unwrap();
    let base = CheckpointDraft::Inline {
        entity_id: "doc-1".into(),
        base_revision: "rev-1".into(),
        payload: b"draft".to_vec(),
        sha256: sha256_hex(b"draft"),
    };

    // Branch 1: possibly_sent == None -> ResumeWithoutSending (never reached B).
    let cp_unsent = HandoffCheckpoint::new("h-abc", "alice", "room-1", "app-univer", base.clone());
    assert_eq!(
        cp_unsent
            .classify_in_flight_head(&store, 0, true, true)
            .unwrap(),
        HeadClassification::ResumeWithoutSending
    );

    // Branch 2: Pending on B -> WaitForDrain (never duplicate while B still drains).
    let mut cp_pending = cp_unsent.clone();
    let op_pending = cp_pending
        .record_possibly_sent_durable(&store, 2, 0, "insert_row", "dig-0", 90)
        .unwrap();
    store
        .admit_or_dedupe_operation(
            &key(2, &op_pending),
            "insert_row",
            "dig-0",
            false,
            None,
            100,
        )
        .unwrap();
    assert_eq!(
        cp_pending
            .classify_in_flight_head(&store, 0, false, true)
            .unwrap(),
        HeadClassification::WaitForDrain
    );

    // Branch 3: Committed on B -> RecordCommittedAndContinue (C skips step 0, runs step 1).
    store
        .settle_operation(
            &key(2, &op_pending),
            OperationState::Committed {
                result: json!({"row_id": "row-42"}),
            },
            150,
        )
        .unwrap();
    let committed_class = cp_pending
        .classify_in_flight_head(&store, 0, true, true)
        .unwrap();
    assert_eq!(
        committed_class,
        HeadClassification::RecordCommittedAndContinue {
            step: 0,
            result: json!({"row_id": "row-42"}),
        }
    );
    cp_pending
        .apply_classification_durable(
            &store,
            &committed_class,
            0,
            "insert_row",
            json!({"val": 1}),
            160,
        )
        .unwrap();
    assert_eq!(cp_pending.settled_steps.len(), 1);
    assert_eq!(
        cp_pending.settled_steps[0].result,
        json!({"row_id": "row-42"})
    );
    assert!(cp_pending.possibly_sent.is_none());

    // Branch 4: User-terminal cancellation/denial -> PersistTerminalOutcomeAndSkip (no re-prompt on C).
    let mut cp_cancel =
        HandoffCheckpoint::new("h-cancel", "alice", "room-1", "app-univer", base.clone());
    let op_cancel = cp_cancel
        .record_possibly_sent_durable(&store, 2, 0, "delete_sheet", "dig-del", 190)
        .unwrap();
    store
        .admit_or_dedupe_operation(
            &key(2, &op_cancel),
            "delete_sheet",
            "dig-del",
            false,
            None,
            200,
        )
        .unwrap();
    store
        .settle_operation(
            &key(2, &op_cancel),
            OperationState::TerminalOutcome {
                status: TerminalOutcomeStatus::ConfirmationDeclined,
                reason: "person declined confirmation".into(),
            },
            250,
        )
        .unwrap();
    let cancel_class = cp_cancel
        .classify_in_flight_head(&store, 0, true, true)
        .unwrap();
    assert_eq!(
        cancel_class,
        HeadClassification::PersistTerminalOutcomeAndSkip {
            outcome: TerminalOutcome {
                status: TerminalOutcomeStatus::ConfirmationDeclined,
                step: 0,
                reason: "person declined confirmation".into(),
            }
        }
    );
    cp_cancel
        .apply_classification_durable(&store, &cancel_class, 0, "delete_sheet", json!({}), 260)
        .unwrap();
    assert!(cp_cancel.terminal_outcome.is_some());

    // Branch 5: Authoritative NotAdmitted (APP_UPDATE_PREPARING) -> RetryWithNextAttempt (attempt += 1).
    let mut cp_retry =
        HandoffCheckpoint::new("h-retry", "alice", "room-1", "app-univer", base.clone());
    let op_retry_0 = cp_retry
        .record_possibly_sent_durable(&store, 2, 0, "update_cell", "dig-cell", 290)
        .unwrap();
    assert_eq!(op_retry_0, "handoff:h-retry:0:0:0");
    store
        .admit_or_dedupe_operation(
            &key(2, &op_retry_0),
            "update_cell",
            "dig-cell",
            false,
            Some(REASON_APP_UPDATE_PREPARING),
            300,
        )
        .unwrap();
    let retry_class = cp_retry
        .classify_in_flight_head(&store, 0, true, true)
        .unwrap();
    assert_eq!(
        retry_class,
        HeadClassification::RetryWithNextAttempt {
            next_attempt: 1,
            next_operation_id: "handoff:h-retry:0:0:1".into(),
        }
    );
    cp_retry
        .apply_classification_durable(&store, &retry_class, 0, "update_cell", json!({}), 310)
        .unwrap();
    assert_eq!(cp_retry.attempt, 1);

    // Branch 6: Expired past retention or unknown on non-fenced gen -> ManualRecovery (never duplicate!).
    let mut cp_expired = HandoffCheckpoint::new("h-exp", "alice", "room-1", "app-univer", base);
    cp_expired
        .record_possibly_sent_durable(&store, 2, 0, "update_cell", "dig-x", 320)
        .unwrap();
    assert!(matches!(
        cp_expired
            .classify_in_flight_head(&store, 0, true, false)
            .unwrap(),
        HeadClassification::ManualRecovery { .. }
    ));
    assert!(matches!(
        cp_expired
            .classify_in_flight_head(&store, 0, false, true)
            .unwrap(),
        HeadClassification::ManualRecovery { .. }
    ));
}

#[test]
fn reopening_durable_store_reclaims_orphaned_pending_receipts_and_unblocks_updates() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("handoff-recovery.db");
    let key = OperationKey {
        owner_id: "alice".into(),
        scope_id: "scope-crash".into(),
        installation_id: "app-todo".into(),
        generation: 1,
        operation_id: "op-interrupted".into(),
    };
    {
        let store = HandoffStore::open(&db_path).unwrap();
        let coord = ClientAppViewHandoffCoordinator::new(store.clone());
        coord.register_installation("alice", "app-todo", 1).unwrap();
        let decision = coord
            .admit_mutation(
                &MutationAdmissionRequest {
                    key: key.clone(),
                    view_id: "v1".into(),
                    method: "save".into(),
                    input_digest: sha256_hex(b"{}"),
                    prepare_save: false,
                    expected_state_revision: None,
                    draft_ref: None,
                },
                100,
            )
            .unwrap();
        assert!(matches!(decision, AdmissionDecision::Admitted(_)));
        assert_eq!(store.pending_count("alice", "app-todo", 1).unwrap(), 1);
    }

    // Simulated kernel restart reopens the durable handoff store: orphaned Pending
    // rows are reclaimed to UpdatePreempted { effect_none: false } and updates proceed.
    let reopened = HandoffStore::open(&db_path).unwrap();
    assert_eq!(reopened.pending_count("alice", "app-todo", 1).unwrap(), 0);
    let receipt = reopened.get_operation(&key).unwrap().unwrap();
    assert_eq!(
        receipt.state,
        OperationState::UpdatePreempted {
            reason: "KERNEL_RESTART_AMBIGUOUS".into(),
            effect_none: false,
        }
    );

    let coord = ClientAppViewHandoffCoordinator::new(reopened);
    coord.register_installation("alice", "app-todo", 1).unwrap();
    let notice = coord
        .begin_prepare_update("alice", "app-todo", 2, 200, None)
        .unwrap();
    assert!(coord
        .check_quiescence_ready("alice", "app-todo", &notice.handoff_id)
        .unwrap());
    let committed = coord
        .commit_update("alice", "app-todo", &notice.handoff_id)
        .unwrap();
    assert_eq!(committed.active_generation, 2);
}

#[test]
fn prepare_ready_requires_view_id_for_participating_views_and_unkeyed_calls_respect_fence() {
    let store = HandoffStore::open_in_memory().unwrap();
    let coord = ClientAppViewHandoffCoordinator::new(store);
    coord.register_installation("alice", "app-docs", 1).unwrap();
    coord.register_open_view("alice", "app-docs", "v1").unwrap();
    coord.register_open_view("alice", "app-docs", "v2").unwrap();

    // Unkeyed call admitted before PreparingUpdate holds quiescence until dropped.
    let in_flight = coord
        .admit_unkeyed_call("alice", "app-docs", 1)
        .unwrap()
        .expect("unkeyed call admitted before PreparingUpdate");

    let notice = coord
        .begin_prepare_update("alice", "app-docs", 2, 100, None)
        .unwrap();

    // New unkeyed call during PreparingUpdate is refused immediately.
    assert_eq!(
        coord
            .admit_unkeyed_call("alice", "app-docs", 1)
            .unwrap()
            .err(),
        Some(REASON_APP_UPDATE_PREPARING)
    );

    // Omitting view_id while views participate is rejected so one window cannot close another.
    assert!(matches!(
        coord.mark_prepare_ready_for_owner(
            "alice",
            "app-docs",
            &notice.handoff_id,
            None,
            None,
            110,
        ),
        Err(HandoffError::InvalidRequest(_))
    ));
    let r1 = coord
        .mark_prepare_ready_for_owner(
            "alice",
            "app-docs",
            &notice.handoff_id,
            Some("v1"),
            None,
            120,
        )
        .unwrap();
    assert_eq!(r1.remaining_views, 1);
    assert!(!r1.prepare_saves_closed);

    let r2 = coord
        .mark_prepare_ready_for_owner(
            "alice",
            "app-docs",
            &notice.handoff_id,
            Some("v2"),
            None,
            130,
        )
        .unwrap();
    assert_eq!(r2.remaining_views, 0);
    assert!(r2.prepare_saves_closed);

    // Still blocked while the pre-barrier unkeyed call is in flight.
    assert!(!coord
        .check_quiescence_ready("alice", "app-docs", &notice.handoff_id)
        .unwrap());
    drop(in_flight);
    assert!(coord
        .check_quiescence_ready("alice", "app-docs", &notice.handoff_id)
        .unwrap());
}

#[test]
fn prune_and_compact_deletes_expired_receipts_and_unpinned_drafts_preserving_pending_and_pinned() {
    let store = HandoffStore::open_in_memory().unwrap();
    let t0 = 1_000_000_000u64;

    // 1. Committed receipt that will expire at t0 + RECEIPT_RETENTION_MS.
    let expired_key = key(1, "op-expired");
    store
        .admit_or_dedupe_operation(&expired_key, "save", "dig-1", false, None, t0)
        .unwrap();
    store
        .settle_operation(
            &expired_key,
            OperationState::Committed {
                result: json!({"ok": true}),
            },
            t0 + 10,
        )
        .unwrap();

    // 2. Pending receipt must never be purged even past retain_until_ms.
    let pending_key = key(1, "op-pending");
    store
        .admit_or_dedupe_operation(&pending_key, "save", "dig-2", false, None, t0)
        .unwrap();
    assert_eq!(store.pending_count("alice", "app-univer", 1).unwrap(), 1);

    // 3. Fresh receipt created slightly later (still inside its 24h window when we prune at t_prune).
    let fresh_key = key(1, "op-fresh");
    let t_fresh = t0 + 30_000;
    store
        .admit_or_dedupe_operation(&fresh_key, "save", "dig-3", false, None, t_fresh)
        .unwrap();
    store
        .settle_operation(
            &fresh_key,
            OperationState::Committed {
                result: json!({"ok": true}),
            },
            t_fresh + 10,
        )
        .unwrap();

    // 4. Drafts: one pinned (must stay), one unpinned & expired (must delete).
    let pinned_draft = upload_chunked_draft(&store, "h-1", "e-1", "r-1", b"pinned-body", t0);
    let unpinned_draft = upload_chunked_draft(&store, "h-1", "e-2", "r-1", b"stale-body", t0);
    assert!(store
        .unpin_draft("alice", "app-univer", &unpinned_draft.ref_id, t0 + 100)
        .unwrap());

    // Prune after op-expired and unpinned_draft expire, while op-fresh is still within 24h.
    let t_prune = t0 + RECEIPT_RETENTION_MS + 1_000;
    let report = store.prune_and_compact(t_prune).unwrap();
    assert_eq!(report.expired_receipts_deleted, 1);
    assert_eq!(report.expired_drafts_deleted, 1);
    assert!(store.get_operation(&expired_key).unwrap().is_none());
    assert!(store.get_operation(&pending_key).unwrap().is_some());
    assert!(store.get_operation(&fresh_key).unwrap().is_some());
    assert_eq!(store.pending_count("alice", "app-univer", 1).unwrap(), 1);
    assert!(store
        .read_pinned_draft("alice", "app-univer", &pinned_draft.ref_id)
        .is_ok());
    assert!(matches!(
        store.read_pinned_draft("alice", "app-univer", &unpinned_draft.ref_id),
        Err(HandoffError::NotFound(_))
    ));

    // Settling a much later operation triggers periodic automatic maintenance and evicts op-fresh.
    let later_key = key(1, "op-later");
    let t_later = t_fresh + RECEIPT_RETENTION_MS + 100_000;
    store
        .admit_or_dedupe_operation(&later_key, "save", "dig-4", false, None, t_later)
        .unwrap();
    store
        .settle_operation(
            &later_key,
            OperationState::Committed {
                result: json!({"ok": true}),
            },
            t_later + 10,
        )
        .unwrap();
    assert!(store.get_operation(&fresh_key).unwrap().is_none());
    assert!(store.get_operation(&later_key).unwrap().is_some());
}

#[test]
fn disposable_read_overflow_never_evicts_unexpired_mutation_or_replay_receipts() {
    let store = HandoffStore::open_in_memory().unwrap();
    let t0 = 5_000_000_000u64;
    let blob = "x".repeat(4096);

    // 1. A normal committed mutation receipt (e.g. create_todo) whose reply was lost in transit
    //    and a client handoff replay receipt (`handoff:*`). Neither is disposable, so both MUST
    //    survive disposable-read overflow for the full 24h retention window (Stage 1 §4.3.2).
    let mutation_key = key(1, "op-mutation-lost-reply");
    assert!(matches!(
        store
            .admit_or_dedupe_operation(&mutation_key, "create_todo", "dig-mut", false, None, t0)
            .unwrap(),
        ReceiptAdmission::Admitted(_)
    ));
    let mutation_result = json!({"id": "todo-42", "title": "Ship fix"});
    store
        .settle_operation(
            &mutation_key,
            OperationState::Committed {
                result: mutation_result.clone(),
            },
            t0 + 1,
        )
        .unwrap();

    let handoff_key = key(1, "handoff:client-replay-1");
    assert!(matches!(
        store
            .admit_or_dedupe_operation(&handoff_key, "save", "dig-ho", false, None, t0 + 2)
            .unwrap(),
        ReceiptAdmission::Admitted(_)
    ));
    store
        .settle_operation(
            &handoff_key,
            OperationState::Committed {
                result: json!({"replayed": true}),
            },
            t0 + 3,
        )
        .unwrap();

    // Also keep prepare-save, refused, and pending mutation receipts.
    let prepare_key = key(1, "op-prepare-save");
    store
        .admit_or_dedupe_operation(&prepare_key, "save", "dig-p", true, None, t0 + 4)
        .unwrap();
    store
        .settle_operation(
            &prepare_key,
            OperationState::Committed {
                result: json!({"saved": true}),
            },
            t0 + 5,
        )
        .unwrap();
    let refused_key = key(1, "op-not-admitted");
    store
        .admit_or_dedupe_operation(
            &refused_key,
            "save",
            "dig-r",
            false,
            Some(REASON_APP_UPDATE_PREPARING),
            t0 + 6,
        )
        .unwrap();
    let pending_key = key(1, "op-still-pending");
    store
        .admit_or_dedupe_operation(&pending_key, "save", "dig-w", false, None, t0 + 7)
        .unwrap();

    // 2. Now flood disposable read receipts (~24 KiB, well past the 6 KiB test cap).
    for idx in 0..6u64 {
        let k = key(1, &format!("op-disposable-read-{idx}"));
        store
            .admit_or_dedupe_operation_with_class(
                &k,
                "camera_read_media",
                "dig-read",
                false,
                true,
                None,
                t0 + 100 + idx,
                |_| Ok(()),
            )
            .unwrap();
        store
            .settle_operation(
                &k,
                OperationState::Committed {
                    result: json!({"frame": blob}),
                },
                t0 + 100 + idx * 100,
            )
            .unwrap();
    }

    // 3. Enforce a tight disposable-read cap (max 2 rows, 6 KiB) and verify ONLY disposable
    //    reads are evicted while ALL unexpired mutation + handoff replay receipts survive.
    let report = store
        .prune_and_compact_with_limits(t0 + 2_000, 2, 6 * 1024)
        .unwrap();
    assert!(
        report.overflow_receipts_deleted >= 5,
        "expected oldest disposable read receipts to be evicted: {report:?}"
    );
    assert!(store.get_operation(&mutation_key).unwrap().is_some());
    assert!(store.get_operation(&handoff_key).unwrap().is_some());
    assert!(store.get_operation(&prepare_key).unwrap().is_some());
    assert!(store.get_operation(&refused_key).unwrap().is_some());
    assert!(store.get_operation(&pending_key).unwrap().is_some());
    assert!(store
        .get_operation(&key(1, "op-disposable-read-0"))
        .unwrap()
        .is_none());
    assert!(store
        .get_operation(&key(1, "op-disposable-read-5"))
        .unwrap()
        .is_some());

    // 4. Retrying the lost-reply mutation after crossing the disposable-read budget MUST still
    //    deduplicate and return the original committed result instead of re-executing.
    let retry = store
        .admit_or_dedupe_operation(
            &mutation_key,
            "create_todo",
            "dig-mut",
            false,
            None,
            t0 + 3_000,
        )
        .unwrap();
    match retry {
        ReceiptAdmission::Existing(receipt) => {
            assert_eq!(
                receipt.state,
                OperationState::Committed {
                    result: mutation_result
                }
            );
        }
        other => panic!("expected Existing recovering original mutation result, got {other:?}"),
    }
}

#[test]
fn reopening_bloated_legacy_db_switches_to_incremental_vacuum_and_shrinks_file_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy-bloated-handoff.db");
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;

    // Build a legacy auto_vacuum = 0 DB (without the `disposable_read` column) bloated with
    // ~12 MiB of expired committed preview receipts plus one unexpired mutation receipt.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "PRAGMA auto_vacuum = NONE;
             PRAGMA journal_mode = WAL;
             CREATE TABLE app_view_operation_receipts (
                 owner_id TEXT NOT NULL,
                 scope_id TEXT NOT NULL,
                 installation_id TEXT NOT NULL,
                 generation INTEGER NOT NULL,
                 operation_id TEXT NOT NULL,
                 method TEXT NOT NULL,
                 input_digest TEXT NOT NULL,
                 prepare_save INTEGER NOT NULL CHECK(prepare_save IN (0, 1)),
                 state_json TEXT NOT NULL,
                 created_ms INTEGER NOT NULL,
                 updated_ms INTEGER NOT NULL,
                 retain_until_ms INTEGER NOT NULL,
                 PRIMARY KEY (owner_id, scope_id, installation_id, generation, operation_id)
             );",
        )
        .unwrap();
        let big_state = serde_json::to_string(&OperationState::Committed {
            result: json!({"data_base64": "A".repeat(200_000)}),
        })
        .unwrap();
        let expired_retain_until = now_ms.saturating_sub(1_000);
        let fresh_retain_until = now_ms + RECEIPT_RETENTION_MS;
        let tx = conn.unchecked_transaction().unwrap();
        for idx in 0..64u64 {
            tx.execute(
                "INSERT INTO app_view_operation_receipts (
                     owner_id, scope_id, installation_id, generation, operation_id,
                     method, input_digest, prepare_save, state_json,
                     created_ms, updated_ms, retain_until_ms
                 ) VALUES ('alice', 's1', 'app-cam', 1, ?1, 'camera_preview_frame', 'dig', 0, ?2, ?3, ?3, ?4)",
                rusqlite::params![
                    format!("op:user-app-legacy:{idx}"),
                    big_state,
                    (now_ms - RECEIPT_RETENTION_MS - 10_000 + idx) as i64,
                    expired_retain_until as i64,
                ],
            )
            .unwrap();
        }
        // One unexpired legacy mutation receipt must survive migration + compaction intact.
        let fresh_mutation_state = serde_json::to_string(&OperationState::Committed {
            result: json!({"id": "todo-survives"}),
        })
        .unwrap();
        tx.execute(
            "INSERT INTO app_view_operation_receipts (
                 owner_id, scope_id, installation_id, generation, operation_id,
                 method, input_digest, prepare_save, state_json,
                 created_ms, updated_ms, retain_until_ms
             ) VALUES ('alice', 's1', 'app-todo', 1, 'op:legacy-unexpired-mut', 'create_todo', 'dig-m', 0, ?1, ?2, ?2, ?3)",
            rusqlite::params![fresh_mutation_state, now_ms as i64, fresh_retain_until as i64],
        )
        .unwrap();
        tx.commit().unwrap();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
    }

    let size_before = std::fs::metadata(&db_path).unwrap().len();
    assert!(
        size_before > 12 * 1024 * 1024,
        "expected legacy DB > 12 MiB before compaction, got {size_before}"
    );

    // Reopening via HandoffStore must add `disposable_read`, prune expired receipts, switch to
    // auto_vacuum = INCREMENTAL, VACUUM + checkpoint, shrink the file on disk, and preserve the
    // unexpired mutation receipt.
    let store = HandoffStore::open(&db_path).unwrap();
    let survived = store
        .get_operation(&OperationKey {
            owner_id: "alice".to_string(),
            scope_id: "s1".to_string(),
            installation_id: "app-todo".to_string(),
            generation: 1,
            operation_id: "op:legacy-unexpired-mut".to_string(),
        })
        .unwrap();
    assert!(
        survived.is_some(),
        "unexpired legacy mutation receipt must survive reopen compaction"
    );
    drop(store);

    let size_after = std::fs::metadata(&db_path).unwrap().len();
    assert!(
        size_after <= 1024 * 1024 && size_after < size_before,
        "expected compacted DB <= 1 MiB and smaller than {size_before}, got {size_after}"
    );
    let check_conn = rusqlite::Connection::open(&db_path).unwrap();
    let auto_vacuum: i64 = check_conn
        .query_row("PRAGMA auto_vacuum", [], |row| row.get(0))
        .unwrap();
    assert_eq!(auto_vacuum, 2, "DB must migrate to INCREMENTAL auto_vacuum");
}

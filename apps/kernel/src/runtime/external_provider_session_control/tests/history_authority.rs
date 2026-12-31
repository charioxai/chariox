use super::*;

#[test]
fn observed_claude_compaction_records_one_boundary_without_a_history_turn() {
    let worktree = crate::test_support::TestWorktree::new("observed-claude-compaction");
    let transcript_dir = worktree.path().join("projects").join("-repo");
    std::fs::create_dir_all(&transcript_dir).unwrap();
    std::fs::write(
        transcript_dir.join("native-compaction.jsonl"),
        concat!(
            "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"content\":\"Read the specification\"},\"sessionId\":\"native-compaction\",\"timestamp\":\"2026-10-23T00:00:01Z\"}\n",
            "{\"type\":\"assistant\",\"uuid\":\"a1\",\"message\":{\"content\":\"The specification was read\"},\"sessionId\":\"native-compaction\",\"timestamp\":\"2026-10-23T00:00:02Z\"}\n",
            "{\"type\":\"system\",\"subtype\":\"compact_boundary\",\"uuid\":\"compact-1\",\"sessionId\":\"native-compaction\",\"timestamp\":\"2026-10-23T00:00:03Z\"}\n"
        ),
    )
    .unwrap();
    let turns = crate::app::read_external_provider_observed_turns_for_profile(
        "claude",
        "native-compaction",
        &[worktree.path().to_path_buf()],
    );
    assert_eq!(
        turns.len(),
        3,
        "native compaction must reach its context owner"
    );
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let import = ExternalProviderImportMetadata::observed_history(
        "claude:native-compaction".to_string(),
        "claude".to_string(),
        "native-compaction".to_string(),
    );
    let account = import.account_profile.clone();
    persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone()).unwrap();
    for expected_changes in [2, 0] {
        let outcome = append_observed_external_turns_for_attached_target(
            &mut app,
            AttachedExternalObserverRead {
                target: attached_external_observer_target_from_import(
                    session.id().to_string(),
                    agent.id().to_string(),
                    None,
                    import.clone(),
                ),
                turns: turns.clone(),
            },
        )
        .unwrap();
        assert_eq!(outcome.changed_count, expected_changes);
        let boundary = app
            .operational_history_store()
            .load_agent_compaction_boundary(
                session.id(),
                agent.id(),
                "claude",
                &account,
                Some("native-compaction"),
            )
            .unwrap();
        assert_eq!(boundary.map(|b| b.revision), Some(1));
    }
    let mut later_turns = turns.clone();
    let mut second = turns.last().unwrap().clone();
    second.provider_turn_id = Some("compact_boundary-compact-2".into());
    later_turns.push(second);
    for replay in [later_turns.clone(), later_turns[2..].to_vec()] {
        let outcome = append_observed_external_turns_for_attached_target(
            &mut app,
            AttachedExternalObserverRead {
                target: attached_external_observer_target_from_import(
                    session.id().to_string(),
                    agent.id().to_string(),
                    None,
                    import.clone(),
                ),
                turns: replay,
            },
        )
        .unwrap();
        assert_eq!(outcome.changed_count, 0);
        let boundary = app
            .operational_history_store()
            .load_agent_compaction_boundary(
                session.id(),
                agent.id(),
                "claude",
                &account,
                Some("native-compaction"),
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            boundary.revision, 2,
            "compaction uses its own ID even when the user anchor changes"
        );
    }
}

#[test]
fn private_meta_continuation_observation_matches_its_owned_marker() {
    let mut counts = BTreeMap::from([("<metaagent-event/>".to_string(), 1)]);

    assert!(consume_chariox_owned_prompt_text_match(
        &mut counts,
        "The task context rendered by the provider.<metaagent-event/>"
    ));
    assert!(counts.is_empty());
}

#[test]
fn retained_external_history_appends_without_projecting_live_work() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    let import = ExternalProviderImportMetadata::observed_history(
        "codex:thread-observed".to_string(),
        "codex".to_string(),
        "thread-observed".to_string(),
    );
    let agent =
        persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone())
            .expect("metadata should persist");
    let target = attached_external_observer_target_from_import(
        session.id().to_string(),
        agent.id().to_string(),
        None,
        import,
    );
    let idle_activity_revision = app.session_state_projection_store().change_sequence();

    let outcome = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target,
            turns: vec![
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("user-1".to_string()),
                    role: ObservedExternalProviderTurnRole::User,
                    text: "external prompt".to_string(),
                    observed_at_ms: Some(42),
                    user_origin: Default::default(),
                },
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("assistant-1".to_string()),
                    role: ObservedExternalProviderTurnRole::Assistant,
                    text: "external response".to_string(),
                    observed_at_ms: Some(84),
                    user_origin: Default::default(),
                },
            ],
        },
    )
    .expect("observed history should append");
    let history_activity_revision = app.session_state_projection_store().change_sequence();

    assert_eq!(outcome.changed_count, 2);
    assert!(
        history_activity_revision >= idle_activity_revision,
        "history import may refresh the session projection without claiming live work"
    );
    assert!(app
        .prompt_owner_active_prompt_for_agent_snapshot(session.id(), agent.id())
        .expect("active prompt should load")
        .is_none());
    assert_eq!(
        app.prompt_owner_queued_prompt_count_for_agent(session.id(), agent.id())
            .expect("queued count should load"),
        0
    );
    let entries = app
        .load_session_history_entries(&session, Some(agent.id()))
        .expect("history should load");
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().all(|entry| {
        entry.external_provider.as_deref() == Some("codex")
            && entry.external_provider_session_id.as_deref() == Some("thread-observed")
    }));

    let projection = crate::runtime::projection::SessionSnapshotProjection::from_daemon_app(
        &mut app,
        session.id(),
        0,
    )
    .expect("session projection should load");
    let activity = projection
        .agent_activity
        .get(agent.id())
        .expect("imported agent activity should project");
    assert_eq!(
        activity.status,
        crate::runtime::projection::AgentRuntimeStatus::Idle,
        "retained transcript history is not provider liveness authority"
    );
    assert_eq!(
        activity.prompt_status,
        crate::runtime::projection::AgentPromptRuntimeStatus::None
    );
    assert!(activity.active_turn.is_none());

    let import = app
        .agents()
        .get_agent(agent.id())
        .expect("imported agent should load")
        .external_provider_import()
        .cloned()
        .expect("import metadata should persist");
    let target = attached_external_observer_target_from_import(
        session.id().to_string(),
        agent.id().to_string(),
        None,
        import,
    );
    append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target,
            turns: vec![
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("user-1".to_string()),
                    role: ObservedExternalProviderTurnRole::User,
                    text: "external prompt".to_string(),
                    observed_at_ms: Some(42),
                    user_origin: Default::default(),
                },
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("assistant-1".to_string()),
                    role: ObservedExternalProviderTurnRole::Assistant,
                    text: "external response".to_string(),
                    observed_at_ms: Some(84),
                    user_origin: Default::default(),
                },
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("task-complete-1".to_string()),
                    role: ObservedExternalProviderTurnRole::Status,
                    text: "codex task_complete\n{\"turn_id\":\"turn-1\"}".to_string(),
                    observed_at_ms: Some(100),
                    user_origin: Default::default(),
                },
            ],
        },
    )
    .expect("observed completion should append");
    assert!(
        app.session_state_projection_store().change_sequence() >= history_activity_revision,
        "settled retained history must remain non-live"
    );

    assert!(app
        .prompt_owner_active_prompt_for_agent_snapshot(session.id(), agent.id())
        .expect("active prompt should load")
        .is_none());
    let projection = crate::runtime::projection::SessionSnapshotProjection::from_daemon_app(
        &mut app,
        session.id(),
        0,
    )
    .expect("settled session projection should load");
    let activity = projection
        .agent_activity
        .get(agent.id())
        .expect("settled imported agent activity should project");
    assert_eq!(
        activity.status,
        crate::runtime::projection::AgentRuntimeStatus::Idle
    );
    assert_eq!(
        activity.prompt_status,
        crate::runtime::projection::AgentPromptRuntimeStatus::None
    );
    assert!(activity.active_turn.is_none());
}

#[test]
fn empty_external_observation_clears_projected_activity() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    let import = ExternalProviderImportMetadata::observed_history(
        "codex:thread-observed".to_string(),
        "codex".to_string(),
        "thread-observed".to_string(),
    )
    .with_cursor(ExternalProviderObservedCursor::new(
        Some("assistant-1".to_string()),
        Some(40),
        Some(crate::history::external_provider_observed_merge_key(
            "codex",
            "thread-observed",
            "assistant-1",
        )),
    ));
    persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone())
        .expect("metadata should persist");

    append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: attached_external_observer_target_from_import(
                session.id().to_string(),
                agent.id().to_string(),
                None,
                import.clone(),
            ),
            turns: vec![
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("assistant-1".to_string()),
                    role: ObservedExternalProviderTurnRole::Assistant,
                    text: "retained response".to_string(),
                    observed_at_ms: Some(40),
                    user_origin: Default::default(),
                },
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("user-2".to_string()),
                    role: ObservedExternalProviderTurnRole::User,
                    text: "external prompt".to_string(),
                    observed_at_ms: Some(42),
                    user_origin: Default::default(),
                },
            ],
        },
    )
    .expect("live observation should project");
    let active_revision = app.session_state_projection_store().change_sequence();

    append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: attached_external_observer_target_from_import(
                session.id().to_string(),
                agent.id().to_string(),
                None,
                import,
            ),
            turns: Vec::new(),
        },
    )
    .expect("empty observation should clear projected activity");

    assert!(
        app.session_state_projection_store().change_sequence() > active_revision,
        "clearing unreadable external activity should wake projection subscribers"
    );
    let projection = crate::runtime::projection::SessionSnapshotProjection::from_daemon_app(
        &mut app,
        session.id(),
        0,
    )
    .expect("session projection should load");
    let activity = projection
        .agent_activity
        .get(agent.id())
        .expect("imported agent activity should project");
    assert_eq!(
        activity.status,
        crate::runtime::projection::AgentRuntimeStatus::Idle
    );
    assert!(activity.active_turn.is_none());
}

#[test]
fn older_delayed_external_observation_cannot_restore_settled_activity() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    let import = ExternalProviderImportMetadata::observed_history(
        "codex:thread-delayed".to_string(),
        "codex".to_string(),
        "thread-delayed".to_string(),
    )
    .with_cursor(ExternalProviderObservedCursor::new(
        Some("assistant-1".to_string()),
        Some(84),
        Some(crate::history::external_provider_observed_merge_key(
            "codex",
            "thread-delayed",
            "assistant-1",
        )),
    ));
    persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone())
        .expect("metadata should persist");
    let mut older = attached_external_observer_target_from_import(
        session.id().to_string(),
        agent.id().to_string(),
        None,
        import.clone(),
    );
    reserve_external_observation_generations(&app, std::slice::from_mut(&mut older));
    let mut settled = attached_external_observer_target_from_import(
        session.id().to_string(),
        agent.id().to_string(),
        None,
        import,
    );
    reserve_external_observation_generations(&app, std::slice::from_mut(&mut settled));

    append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: settled,
            turns: vec![ObservedExternalProviderTurn {
                provider_turn_id: Some("task-complete-2".to_string()),
                role: ObservedExternalProviderTurnRole::Status,
                text: "codex task_complete\n{\"turn_id\":\"turn-2\"}".to_string(),
                observed_at_ms: Some(120),
                user_origin: Default::default(),
            }],
        },
    )
    .expect("newer settlement should apply");
    append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: older,
            turns: vec![ObservedExternalProviderTurn {
                provider_turn_id: Some("user-2".to_string()),
                role: ObservedExternalProviderTurnRole::User,
                text: "delayed external prompt".to_string(),
                observed_at_ms: Some(100),
                user_origin: Default::default(),
            }],
        },
    )
    .expect("older delayed history may reconcile without restoring activity");

    let projection = crate::runtime::projection::SessionSnapshotProjection::from_daemon_app(
        &mut app,
        session.id(),
        0,
    )
    .expect("session projection should load");
    let activity = projection
        .agent_activity
        .get(agent.id())
        .expect("agent activity should project");
    assert_eq!(
        activity.status,
        crate::runtime::projection::AgentRuntimeStatus::Idle
    );
    assert!(activity.active_turn.is_none());
}

#[test]
fn chariox_owned_turn_with_generated_runtime_context_is_not_imported_again() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-1",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    app.append_user_prompt_history(
        session.id(),
        attachment.id(),
        agent.id(),
        "run the check",
        &[],
    );
    let import = ExternalProviderImportMetadata::observed_history(
        "codex:thread-owned".to_string(),
        "codex".to_string(),
        "thread-owned".to_string(),
    );
    let agent =
        persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone())
            .expect("metadata should persist");
    let target = attached_external_observer_target_from_import(
        session.id().to_string(),
        agent.id().to_string(),
        None,
        import,
    );

    let outcome = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target,
            turns: vec![
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("user-owned".to_string()),
                    role: ObservedExternalProviderTurnRole::User,
                    text: "run the check <runtime-instructions>generated</runtime-instructions> \
                        <native-permission-instructions>generated</native-permission-instructions>"
                        .to_string(),
                    observed_at_ms: Some(42),
                    user_origin: Default::default(),
                },
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("assistant-owned".to_string()),
                    role: ObservedExternalProviderTurnRole::Assistant,
                    text: "done".to_string(),
                    observed_at_ms: Some(84),
                    user_origin: Default::default(),
                },
            ],
        },
    )
    .expect("observed history should reconcile");

    assert_eq!(outcome.changed_count, 0);
    let entries = app
        .load_session_history_entries(&session, Some(agent.id()))
        .expect("history should load");
    assert_eq!(entries.len(), 1);
    assert!(!entries[0].is_external_provider_observed());
}

#[test]
fn chariox_owned_agent_message_with_provider_attachment_suffix_is_not_imported_again() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-1",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let prompt = "agent agent-2 message:\n\nReview the attached evidence.";
    app.append_user_prompt_history(session.id(), attachment.id(), agent.id(), prompt, &[]);
    let import = ExternalProviderImportMetadata::observed_history(
        "codex:thread-owned".to_string(),
        "codex".to_string(),
        "thread-owned".to_string(),
    );
    let agent =
        persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone())
            .expect("metadata should persist");
    let target = attached_external_observer_target_from_import(
        session.id().to_string(),
        agent.id().to_string(),
        None,
        import,
    );

    let outcome = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target,
            turns: vec![
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("user-owned".to_string()),
                    role: ObservedExternalProviderTurnRole::User,
                    text: format!(
                        "{prompt}Attachment: note.txt (text/plain) at data:text/plain;base64,SGVsbG8="
                    ),
                    observed_at_ms: Some(42), user_origin: Default::default() },
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("assistant-owned".to_string()),
                    role: ObservedExternalProviderTurnRole::Assistant,
                    text: "done".to_string(),
                    observed_at_ms: Some(84), user_origin: Default::default() },
            ],
        },
    )
    .expect("observed history should reconcile");

    assert_eq!(outcome.changed_count, 0);
    let entries = app
        .load_session_history_entries(&session, Some(agent.id()))
        .expect("history should load");
    assert_eq!(entries.len(), 1);
    assert!(!entries[0].is_external_provider_observed());
}

#[test]
fn claude_internal_task_notification_stays_with_active_chariox_prompt() {
    assert_claude_internal_continuation_stays_with_active_chariox_prompt(
        "<task-notification><task-id>sleep-1</task-id><status>completed</status></task-notification>",
    );
}

#[test]
fn claude_auto_compaction_stays_with_active_chariox_prompt() {
    assert_claude_internal_continuation_stays_with_active_chariox_prompt(
        "This session is being continued from a previous conversation that ran out of context. The summary below covers the earlier portion of the conversation. Summary: Preserve the audit and answer the current memory probe.",
    );
}

fn assert_claude_internal_continuation_stays_with_active_chariox_prompt(prompt: &str) {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-1",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let active_prompt = PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "run the background check",
        PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { .. } = app
        .prompt_owner_submit_prepared_prompt(session.id(), active_prompt, false)
        .expect("prompt should start")
    else {
        panic!("prompt should start");
    };
    let import = ExternalProviderImportMetadata::observed_history(
        "claude:thread-owned".to_string(),
        "claude".to_string(),
        "thread-owned".to_string(),
    );
    persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone())
        .expect("metadata should persist");

    let outcome = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: attached_external_observer_target_from_import(
                session.id().to_string(),
                agent.id().to_string(),
                None,
                import,
            ),
            turns: vec![
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("task-notification-1".to_string()),
                    role: ObservedExternalProviderTurnRole::User,
                    text: prompt.to_string(),
                    observed_at_ms: Some(100),
                    user_origin: Default::default(),
                },
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("assistant-1".to_string()),
                    role: ObservedExternalProviderTurnRole::Assistant,
                    text: "BACKGROUND_CHECK_OK".to_string(),
                    observed_at_ms: Some(110),
                    user_origin: Default::default(),
                },
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("assistant-1:completed".to_string()),
                    role: ObservedExternalProviderTurnRole::Status,
                    text: "claude message completed\n{\"stop_reason\":\"end_turn\"}".to_string(),
                    observed_at_ms: Some(120),
                    user_origin: Default::default(),
                },
            ],
        },
    )
    .expect("internal continuation should reconcile");

    assert_eq!(outcome.changed_count, 0);
    let entries = app
        .load_session_history_entries(&session, Some(agent.id()))
        .expect("history should load");
    assert!(
        entries.is_empty(),
        "provider-internal continuation must not duplicate managed output"
    );
}

#[test]
fn claude_task_notification_without_active_chariox_prompt_remains_external() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    let import = ExternalProviderImportMetadata::observed_history(
        "claude:thread-external".to_string(),
        "claude".to_string(),
        "thread-external".to_string(),
    );
    persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone())
        .expect("metadata should persist");

    let outcome = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: attached_external_observer_target_from_import(
                session.id().to_string(),
                agent.id().to_string(),
                None,
                import,
            ),
            turns: vec![
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("task-notification-1".to_string()),
                    role: ObservedExternalProviderTurnRole::User,
                    text: "<task-notification><task-id>sleep-1</task-id><status>completed</status></task-notification>".to_string(),
                    observed_at_ms: Some(100), user_origin: Default::default() },
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("assistant-1".to_string()),
                    role: ObservedExternalProviderTurnRole::Assistant,
                    text: "BACKGROUND_CHECK_OK".to_string(),
                    observed_at_ms: Some(110), user_origin: Default::default() },
            ],
        },
    )
    .expect("external native continuation should import");

    assert_eq!(outcome.changed_count, 2);
    let entries = app
        .load_session_history_entries(&session, Some(agent.id()))
        .expect("history should load");
    assert_eq!(entries.len(), 2);
    assert!(entries
        .iter()
        .all(SessionHistoryEntry::is_external_provider_observed));
}

#[test]
fn claude_compaction_imports_as_one_compaction_row_between_the_turns() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    let import = ExternalProviderImportMetadata::observed_history(
        "claude:thread-compacted".to_string(),
        "claude".to_string(),
        "thread-compacted".to_string(),
    );
    persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone())
        .expect("metadata should persist");
    let compacted = crate::provider::ContextCompaction::Done {
        summary: "Earlier work, condensed.".into(),
    }
    .to_text();
    let turn = |id: &str, role, text: &str, at| ObservedExternalProviderTurn {
        provider_turn_id: Some(id.to_string()),
        role,
        text: text.to_string(),
        observed_at_ms: Some(at),
        user_origin: Default::default(),
    };

    append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: attached_external_observer_target_from_import(
                session.id().to_string(),
                agent.id().to_string(),
                None,
                import,
            ),
            turns: vec![
                turn(
                    "u1",
                    ObservedExternalProviderTurnRole::User,
                    "Plan the migration.",
                    100,
                ),
                turn(
                    "summary-1",
                    ObservedExternalProviderTurnRole::ContextCompacted,
                    &compacted,
                    110,
                ),
                turn(
                    "a1",
                    ObservedExternalProviderTurnRole::Assistant,
                    "Continuing.",
                    120,
                ),
            ],
        },
    )
    .expect("compaction should import");

    let entries = app
        .load_session_history_entries(&session, Some(agent.id()))
        .expect("history should load");
    let kinds = entries.iter().map(|entry| entry.kind).collect::<Vec<_>>();
    assert_eq!(
        kinds,
        [
            SessionHistoryEntryKind::UserPrompt,
            SessionHistoryEntryKind::ContextCompacted,
            SessionHistoryEntryKind::ProviderOutput,
        ]
    );
    assert_eq!(entries[1].text, compacted);
    assert_eq!(
        entries
            .iter()
            .filter(|entry| entry.kind == SessionHistoryEntryKind::UserPrompt)
            .count(),
        1,
        "the summary is not a person's prompt"
    );
}

#[test]
fn observed_external_history_batch_emits_one_refresh_after_all_entries_persist() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-1",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let import = ExternalProviderImportMetadata::observed_history(
        "opencode:thread-observed".to_string(),
        "opencode".to_string(),
        "thread-observed".to_string(),
    );
    let agent =
        persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone())
            .expect("metadata should persist");
    let target = attached_external_observer_target_from_import(
        session.id().to_string(),
        agent.id().to_string(),
        None,
        import,
    );

    let outcome = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target,
            turns: vec![
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("opencode-user-2".to_string()),
                    role: ObservedExternalProviderTurnRole::User,
                    text: "external prompt".to_string(),
                    observed_at_ms: Some(100),
                    user_origin: Default::default(),
                },
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("opencode-reasoning-2".to_string()),
                    role: ObservedExternalProviderTurnRole::Reasoning,
                    text: "external reasoning after prompt".to_string(),
                    observed_at_ms: Some(101),
                    user_origin: Default::default(),
                },
            ],
        },
    )
    .expect("observed history should append");

    assert_eq!(outcome.changed_count, 2);
    let entries = app
        .load_session_history_entries(&session, Some(agent.id()))
        .expect("history should load");
    assert!(entries
        .iter()
        .any(|entry| entry.text == "external reasoning after prompt"));

    let records = app
        .terminal_stream_store()
        .drain_output_records(session.id(), attachment.id());
    assert_eq!(
        records.len(),
        1,
        "multi-entry external imports should trigger one history recovery after the batch"
    );
    assert_eq!(
        records[0].kind,
        crate::terminal::TerminalOutputKind::ProviderStatus
    );
    assert_eq!(
        String::from_utf8_lossy(&records[0].bytes),
        EXTERNAL_PROVIDER_HISTORY_UPDATED_STATUS
    );
    assert_eq!(
        records[0]
            .external_observation_metadata
            .as_ref()
            .and_then(|metadata| metadata.external_provider_turn_id.as_deref()),
        Some("opencode-user-2")
    );
}

#[test]
fn timestamp_less_external_turn_is_stable_across_repeated_polls() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-1",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let import = ExternalProviderImportMetadata::observed_history(
        "claude:thread-observed".to_string(),
        "claude".to_string(),
        "thread-observed".to_string(),
    );
    let agent =
        persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone())
            .expect("metadata should persist");
    let target = attached_external_observer_target_from_import(
        session.id().to_string(),
        agent.id().to_string(),
        None,
        import,
    );
    let turn = ObservedExternalProviderTurn {
        provider_turn_id: Some("permission-mode-session-thread-observed".to_string()),
        role: ObservedExternalProviderTurnRole::Status,
        text: "claude permission-mode".to_string(),
        observed_at_ms: None,
        user_origin: Default::default(),
    };

    let first = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: target.clone(),
            turns: vec![turn.clone()],
        },
    )
    .expect("first poll should append");
    assert_eq!(first.changed_count, 1);
    assert_eq!(
        app.terminal_stream_store()
            .drain_output_records(session.id(), attachment.id())
            .len(),
        1,
    );
    let first_observed_at_ms = app
        .load_session_history_entries(&session, Some(agent.id()))
        .expect("history should load")[0]
        .observed_at_ms;

    let second = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target,
            turns: vec![turn],
        },
    )
    .expect("second poll should be a no-op");
    assert_eq!(second.changed_count, 0);
    assert!(app
        .terminal_stream_store()
        .drain_output_records(session.id(), attachment.id())
        .is_empty());
    let entries = app
        .load_session_history_entries(&session, Some(agent.id()))
        .expect("history should load");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].observed_at_ms, first_observed_at_ms);
}

#[test]
fn observed_live_external_user_turn_is_history_only() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    let import = ExternalProviderImportMetadata::observed_history(
        "opencode:thread-live".to_string(),
        "opencode".to_string(),
        "thread-live".to_string(),
    )
    .with_cursor(ExternalProviderObservedCursor::new(
        Some("assistant-1".to_string()),
        Some(84),
        Some(crate::history::external_provider_observed_merge_key(
            "opencode",
            "thread-live",
            "assistant-1",
        )),
    ));
    let agent =
        persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone())
            .expect("metadata should persist");
    let target = attached_external_observer_target_from_import(
        session.id().to_string(),
        agent.id().to_string(),
        None,
        import,
    );

    append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target,
            turns: vec![ObservedExternalProviderTurn {
                provider_turn_id: Some("opencode-user-2".to_string()),
                role: ObservedExternalProviderTurnRole::User,
                text: "external live prompt".to_string(),
                observed_at_ms: Some(100),
                user_origin: Default::default(),
            }],
        },
    )
    .expect("observed history should append");

    assert!(app
        .prompt_owner_active_prompt_for_agent_snapshot(session.id(), agent.id())
        .expect("active prompt should load")
        .is_none());
}

#[test]
fn observed_live_external_completion_does_not_clear_active_prompt() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    let import = ExternalProviderImportMetadata::observed_history(
        "opencode:thread-live".to_string(),
        "opencode".to_string(),
        "thread-live".to_string(),
    )
    .with_cursor(ExternalProviderObservedCursor::new(
        Some("opencode-user-2".to_string()),
        Some(100),
        Some(crate::history::external_provider_observed_merge_key(
            "opencode",
            "thread-live",
            "opencode-user-2",
        )),
    ));
    let agent =
        persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone())
            .expect("metadata should persist");
    let active_prompt = PromptQueueItem::external_observed_running(
        "opencode",
        "thread-live",
        "opencode-user-2",
        agent.id(),
        "external live prompt",
    );
    app.prompt_owner_sync_external_active_prompt(session.id(), agent.id(), Some(active_prompt))
        .expect("external active prompt should sync");
    let target = attached_external_observer_target_from_import(
        session.id().to_string(),
        agent.id().to_string(),
        None,
        import,
    );

    append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target,
            turns: vec![ObservedExternalProviderTurn {
                provider_turn_id: Some("message-status-opencode-completion".to_string()),
                role: ObservedExternalProviderTurnRole::Status,
                text: "opencode message completed\n{\"finish\":\"stop\"}".to_string(),
                observed_at_ms: Some(120),
                user_origin: Default::default(),
            }],
        },
    )
    .expect("observed completion should append");

    let active = app
        .prompt_owner_active_prompt_for_agent_snapshot(session.id(), agent.id())
        .expect("active prompt should load")
        .expect("observed completion must not settle kernel prompt state");
    assert_eq!(active.prompt(), "external live prompt");
}

#[test]
fn observed_live_external_completion_does_not_advance_queued_chariox_prompt() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-1",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let import = ExternalProviderImportMetadata::observed_history(
        "codex:thread-live".to_string(),
        "codex".to_string(),
        "thread-live".to_string(),
    )
    .with_cursor(ExternalProviderObservedCursor::new(
        Some("codex-user-2".to_string()),
        Some(100),
        Some(crate::history::external_provider_observed_merge_key(
            "codex",
            "thread-live",
            "codex-user-2",
        )),
    ));
    let agent =
        persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone())
            .expect("metadata should persist");
    let run = test_codex_run(session.id(), agent.id(), "run-live", "thread-live");
    app.providers_mut().insert_run_for_test(run.clone());
    let active_prompt = PromptQueueItem::external_observed_running(
        "codex",
        "thread-live",
        "codex-user-2",
        agent.id(),
        "external live prompt",
    );
    app.prompt_owner_sync_external_active_prompt(session.id(), agent.id(), Some(active_prompt))
        .expect("external active prompt should sync");
    let queued_prompt = PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "queued kernel prompt after external turn",
        PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Queued { .. } = app
        .prompt_owner_submit_prepared_prompt(session.id(), queued_prompt, false)
        .expect("second prompt should queue behind external prompt")
    else {
        panic!("second prompt should queue");
    };
    let target = attached_external_observer_target_from_import(
        session.id().to_string(),
        agent.id().to_string(),
        Some(run.id().to_string()),
        import,
    );

    append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target,
            turns: vec![ObservedExternalProviderTurn {
                provider_turn_id: Some("task-complete-1".to_string()),
                role: ObservedExternalProviderTurnRole::Status,
                text: "codex task_complete\n{\"turn_id\":\"turn-1\"}".to_string(),
                observed_at_ms: Some(120),
                user_origin: Default::default(),
            }],
        },
    )
    .expect("observed completion should append");

    let active = app
        .prompt_owner_active_prompt_for_agent_snapshot(session.id(), agent.id())
        .expect("active prompt should load")
        .expect("observed completion must not settle kernel prompt state");
    assert_eq!(active.prompt(), "external live prompt");
    assert_eq!(
        active.prompt_origin(),
        crate::session::PromptOrigin::External
    );
    assert_eq!(
        app.prompt_owner_queued_prompt_count_for_agent(session.id(), agent.id())
            .expect("queued count should load"),
        1
    );
}

#[test]
fn observed_external_completion_does_not_dispatch_queued_chariox_prompt() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-1",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let active_prompt = PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "kernel owned prompt",
        PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { .. } = app
        .prompt_owner_submit_prepared_prompt(session.id(), active_prompt, false)
        .expect("prompt should start")
    else {
        panic!("first prompt should start");
    };
    let queued_prompt = PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "queued kernel prompt",
        PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Queued { .. } = app
        .prompt_owner_submit_prepared_prompt(session.id(), queued_prompt, false)
        .expect("second prompt should queue")
    else {
        panic!("second prompt should queue");
    };
    let import = ExternalProviderImportMetadata::observed_history(
        "codex:thread-observed".to_string(),
        "codex".to_string(),
        "thread-observed".to_string(),
    );
    persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone())
        .expect("metadata should persist");
    let target = attached_external_observer_target_from_import(
        session.id().to_string(),
        agent.id().to_string(),
        None,
        import,
    );

    append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target,
            turns: vec![ObservedExternalProviderTurn {
                provider_turn_id: Some("task-complete-1".to_string()),
                role: ObservedExternalProviderTurnRole::Status,
                text: "codex task_complete\n{\"turn_id\":\"turn-1\"}".to_string(),
                observed_at_ms: Some(84),
                user_origin: Default::default(),
            }],
        },
    )
    .expect("observed completion should append");

    let active = app
        .prompt_owner_active_prompt_for_agent_snapshot(session.id(), agent.id())
        .expect("active prompt should load")
        .expect("kernel-owned active prompt must remain active");
    assert_eq!(active.prompt(), "kernel owned prompt");
    assert_eq!(
        app.prompt_owner_queued_prompt_count_for_agent(session.id(), agent.id())
            .expect("queued count should load"),
        1
    );
}

#[test]
fn observed_native_paste_consumes_only_one_owned_prompt() {
    let prompt = "Audit the native prompt path.";
    let mut counts = BTreeMap::from([(prompt.to_string(), 1)]);
    let wrapped = format!("<pasted_content id=\"71b3\"> {prompt} </pasted_content id=\"71b3\">");
    assert!(consume_chariox_owned_prompt_text_match(
        &mut counts,
        &wrapped
    ));
    assert!(counts.is_empty());
    assert!(!consume_chariox_owned_prompt_text_match(
        &mut counts,
        &wrapped
    ));
    assert!(!consume_chariox_owned_prompt_text_match(
        &mut counts,
        prompt
    ));
}

#[test]
fn chariox_owned_antigravity_turn_with_system_context_is_not_duplicated() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should create");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-1",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let prompt_1 = "Read notes.txt and end with SUMMARY_END_1021.";
    let prompt_2 = "Follow up with one short sentence.";
    app.append_user_prompt_history(session.id(), attachment.id(), agent.id(), prompt_1, &[]);
    app.append_user_prompt_history(session.id(), attachment.id(), agent.id(), prompt_2, &[]);
    let import = ExternalProviderImportMetadata::observed_history(
        "antigravity:conv-1021".to_string(),
        "antigravity".to_string(),
        "conv-1021".to_string(),
    );
    let agent =
        persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone())
            .expect("metadata should persist");
    let target = attached_external_observer_target_from_import(
        session.id().to_string(),
        agent.id().to_string(),
        None,
        import,
    );

    // R1021-C1 + R1021-C2: single-turn and multi-turn FTS concatenated user_body wrapped in <system_context>
    let concatenated_fts_user = format!(
        "<system_context>\n<chariox-work-context>work_id `p1`</chariox-work-context>\n</system_context>\n\n{prompt_1}\n<system_context>\n<chariox-work-context>work_id `p2`</chariox-work-context>\n</system_context>\n\n{prompt_2}"
    );
    let outcome = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: target.clone(),
            turns: vec![
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("antigravity:conv-1021:u:0".to_string()),
                    role: ObservedExternalProviderTurnRole::User,
                    text: concatenated_fts_user,
                    observed_at_ms: Some(100),
                    user_origin: Default::default(),
                },
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("antigravity:conv-1021:a:0".to_string()),
                    role: ObservedExternalProviderTurnRole::Assistant,
                    text: "Closing summary SUMMARY_END_1021.".to_string(),
                    observed_at_ms: Some(100),
                    user_origin: Default::default(),
                },
            ],
        },
    )
    .expect("observed history should reconcile");

    assert_eq!(
        outcome.changed_count, 0,
        "Chariox-owned Antigravity FTS chunk must not append a duplicate external turn"
    );
    let entries = app
        .load_session_history_entries(&session, Some(agent.id()))
        .expect("history should load");
    assert_eq!(entries.len(), 2);
    assert!(entries
        .iter()
        .all(|entry| !entry.is_external_provider_observed()));

    // R1021-C3 (growing chunk 0 with persisted cursor): an external IDE prompt appended to the
    // SAME chunk 0 (u:0/a:0) must revalidate ownership instead of trusting cached u:0 ownership.
    let persisted_import = app
        .agents()
        .get_agent(agent.id())
        .expect("agent should reload")
        .external_provider_import()
        .cloned()
        .expect("updated cursor metadata should persist");
    assert!(
        persisted_import
            .observed_cursor
            .chariox_owned_observed_prompt_turn_ids
            .contains("antigravity:conv-1021:u:0"),
        "observation 1 must persist u:0 ownership in cursor"
    );
    let persisted_target = attached_external_observer_target_from_import(
        session.id().to_string(),
        agent.id().to_string(),
        None,
        persisted_import,
    );
    let grown_mixed_fts_user = format!(
        "<system_context>\n<chariox-work-context>work_id `p1`</chariox-work-context>\n</system_context>\n\n{prompt_1}\n<system_context>\n<chariox-work-context>work_id `p2`</chariox-work-context>\n</system_context>\n\n{prompt_2}\nExternal IDE prompt appended to chunk 0"
    );
    let grown_outcome = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: persisted_target,
            turns: vec![
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("antigravity:conv-1021:u:0".to_string()),
                    role: ObservedExternalProviderTurnRole::User,
                    text: grown_mixed_fts_user,
                    observed_at_ms: Some(150),
                    user_origin: Default::default(),
                },
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("antigravity:conv-1021:a:0".to_string()),
                    role: ObservedExternalProviderTurnRole::Assistant,
                    text: "External IDE reply in chunk 0".to_string(),
                    observed_at_ms: Some(150),
                    user_origin: Default::default(),
                },
            ],
        },
    )
    .expect("grown mixed chunk 0 should append");
    assert_eq!(
        grown_outcome.changed_count, 2,
        "external prompt and reply appended to cached chunk 0 must not be suppressed"
    );
    let updated_import = app
        .agents()
        .get_agent(agent.id())
        .expect("agent should reload after grown chunk")
        .external_provider_import()
        .cloned()
        .expect("cursor metadata should persist");
    assert!(
        !updated_import
            .observed_cursor
            .chariox_owned_observed_prompt_turn_ids
            .contains("antigravity:conv-1021:u:0"),
        "revalidated mixed chunk 0 must be removed from cached Chariox ownership"
    );

    // R1021-C3: genuinely external Antigravity turn on a new chunk is still observed
    let external_outcome = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target,
            turns: vec![
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("antigravity:conv-1021:u:1".to_string()),
                    role: ObservedExternalProviderTurnRole::User,
                    text: "External IDE prompt not sent by Chariox".to_string(),
                    observed_at_ms: Some(200),
                    user_origin: Default::default(),
                },
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("antigravity:conv-1021:a:1".to_string()),
                    role: ObservedExternalProviderTurnRole::Assistant,
                    text: "External IDE reply".to_string(),
                    observed_at_ms: Some(200),
                    user_origin: Default::default(),
                },
            ],
        },
    )
    .expect("external turn should append");
    assert_eq!(external_outcome.changed_count, 2);
}

#[test]
fn single_turn_antigravity_system_context_matches_and_mixed_external_concat_is_not_suppressed() {
    let prompt_1 = "Read notes.txt and end with SUMMARY_END_1021.";
    let mut counts = BTreeMap::from([(normalized_observed_prompt_text(prompt_1).unwrap(), 1)]);
    let single = format!(
        "<system_context>\n<chariox-work-context>work_id `p1`</chariox-work-context>\n</system_context>\n\n{prompt_1}"
    );
    assert!(consume_chariox_owned_prompt_text_match(
        &mut counts,
        &single
    ));
    assert!(counts.is_empty());

    // Mixed chunk (one Chariox prompt + one external prompt) must not consume counts or suppress.
    let mut mixed_counts =
        BTreeMap::from([(normalized_observed_prompt_text(prompt_1).unwrap(), 1)]);
    let mixed = format!(
        "<system_context>\n<chariox-work-context>work_id `p1`</chariox-work-context>\n</system_context>\n\n{prompt_1}\n<system_context>\n<chariox-work-context>extra</chariox-work-context>\n</system_context>\n\nExternal IDE prompt"
    );
    assert!(!consume_chariox_owned_prompt_text_match(
        &mut mixed_counts,
        &mixed
    ));
    assert_eq!(mixed_counts.len(), 1);
}

#[tokio::test]
async fn imported_antigravity_transcript_projects_completed_outline_without_fts_and_deduplicates_owned_turns(
) {
    let dir = crate::test_temp_dir::TestTempDir::new("chariox-r1096-antigravity-outline");
    let gemini_root = dir.path().join("gemini");
    let conv_id = "r1096-outside-conv";
    let logs_dir = gemini_root
        .join("antigravity-acp")
        .join("brain")
        .join(conv_id)
        .join(".system_generated")
        .join("logs");
    std::fs::create_dir_all(&logs_dir).unwrap();
    let transcript_path = logs_dir.join("transcript_full.jsonl");
    std::fs::write(
        &transcript_path,
        format!(
            "{}\n{}\n",
            serde_json::json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-12-13T19:12:24Z",
                "content": "<USER_REQUEST>\nReply only with R1096_OUTSIDE_ONE.\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nnow\n</ADDITIONAL_METADATA>"
            }),
            serde_json::json!({
                "step_index": 1,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-13T19:12:26Z",
                "content": "R1096_OUTSIDE_ONE"
            }),
        ),
    )
    .unwrap();

    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-r1096",
            "worktree-r1096",
        ))
        .expect("session should create");
    let import = ExternalProviderImportMetadata::observed_history_for_profile(
        "antigravity",
        "linked-agy",
        conv_id,
    );
    let agent =
        persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone())
            .expect("import metadata should persist");

    let turns = crate::app::read_external_provider_observed_turns_for_profile(
        "antigravity",
        conv_id,
        std::slice::from_ref(&gemini_root),
    );
    assert_eq!(turns.len(), 3);

    let target = attached_external_observer_target_from_import(
        session.id().to_string(),
        agent.id().to_string(),
        None,
        import.clone(),
    );
    let outcome = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: target.clone(),
            turns,
        },
    )
    .expect("observed outside turn should append");
    assert_eq!(outcome.changed_count, 3);

    let outline = crate::runtime::history_requests::execute_scoped_session_history_outline_request(
        app.operational_history_store(),
        crate::local::GetSessionHistoryOutlineRequest {
            session_id: session.id().to_string(),
            agent_ids: Some(vec![agent.id().to_string()]),
            latest_prompt_count: Some(10),
            cursor: None,
            after_sequence: None,
            include_prefetched_content: false,
        },
        BTreeMap::from([(agent.id().to_string(), import.clone())]),
    )
    .await
    .expect("outline should load");
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = outline else {
        panic!("expected SessionHistoryOutline");
    };
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].turns.len(), 1);
    assert_eq!(
        agents[0].turns[0].prompt_origin,
        crate::session::PromptOrigin::External
    );
    assert_eq!(
        agents[0].turns[0].lifecycle,
        crate::local::SessionHistoryOutlineTurnLifecycle::Completed
    );
    assert_eq!(
        agents[0].turns[0].user_prompt.entry.text,
        "Reply only with R1096_OUTSIDE_ONE."
    );
    assert_eq!(
        agents[0].turns[0]
            .summary
            .as_ref()
            .map(|summary| summary.entry.text.as_str()),
        Some("R1096_OUTSIDE_ONE")
    );

    // Append a second outside turn and verify outline grows to 2 completed turns with no duplicates.
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&transcript_path)
        .unwrap();
    std::io::Write::write_all(
        &mut file,
        format!(
            "{}\n{}\n",
            serde_json::json!({
                "step_index": 2,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-12-13T19:13:00Z",
                "content": "<USER_REQUEST>\nReply only with R1096_OUTSIDE_TWO.\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nnow\n</ADDITIONAL_METADATA>"
            }),
            serde_json::json!({
                "step_index": 3,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-13T19:13:02Z",
                "content": "R1096_OUTSIDE_TWO"
            }),
        )
        .as_bytes(),
    )
    .unwrap();
    drop(file);

    let updated_turns = crate::app::read_external_provider_observed_turns_for_profile(
        "antigravity",
        conv_id,
        std::slice::from_ref(&gemini_root),
    );
    let updated_import = app
        .agents()
        .get_agent(agent.id())
        .unwrap()
        .external_provider_import()
        .cloned()
        .unwrap();
    let updated_target = attached_external_observer_target_from_import(
        session.id().to_string(),
        agent.id().to_string(),
        None,
        updated_import.clone(),
    );
    let second_outcome = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: updated_target,
            turns: updated_turns,
        },
    )
    .expect("follow-up outside turn should append");
    assert_eq!(second_outcome.changed_count, 3);

    let outline2 =
        crate::runtime::history_requests::execute_scoped_session_history_outline_request(
            app.operational_history_store(),
            crate::local::GetSessionHistoryOutlineRequest {
                session_id: session.id().to_string(),
                agent_ids: Some(vec![agent.id().to_string()]),
                latest_prompt_count: Some(10),
                cursor: None,
                after_sequence: None,
                include_prefetched_content: false,
            },
            BTreeMap::from([(agent.id().to_string(), updated_import)]),
        )
        .await
        .expect("updated outline should load");
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = outline2 else {
        panic!("expected SessionHistoryOutline");
    };
    assert_eq!(agents[0].turns.len(), 2);
    assert_eq!(
        agents[0].turns[1]
            .summary
            .as_ref()
            .map(|summary| summary.entry.text.as_str()),
        Some("R1096_OUTSIDE_TWO")
    );

    // Chariox-owned Antigravity conversation read from transcript_full.jsonl must not duplicate.
    let owned_conv_id = "r1096-owned-conv";
    let owned_logs = gemini_root
        .join("antigravity-acp")
        .join("brain")
        .join(owned_conv_id)
        .join(".system_generated")
        .join("logs");
    std::fs::create_dir_all(&owned_logs).unwrap();
    std::fs::write(
        owned_logs.join("transcript_full.jsonl"),
        format!(
            "{}\n{}\n",
            serde_json::json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-12-13T19:14:00Z",
                "content": "<USER_REQUEST>\n<system_context>\n<chariox-work-context>work_id `p1`</chariox-work-context>\n</system_context>\n\nReply only with R1096_OWNED.\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nnow\n</ADDITIONAL_METADATA>"
            }),
            serde_json::json!({
                "step_index": 1,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-13T19:14:02Z",
                "content": "R1096_OWNED"
            }),
        ),
    )
    .unwrap();

    let (owned_session, owned_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-r1096-owned",
            "worktree-r1096-owned",
        ))
        .expect("owned session should create");
    let owned_attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            owned_session.id(),
            "client-r1096",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("owned attachment should attach");
    app.append_user_prompt_history(
        owned_session.id(),
        owned_attachment.id(),
        owned_agent.id(),
        "Reply only with R1096_OWNED.",
        &[],
    );
    let owned_import = ExternalProviderImportMetadata::observed_history_for_profile(
        "antigravity",
        "linked-agy",
        owned_conv_id,
    );
    let owned_agent = persist_external_import_metadata(
        &mut app,
        owned_session.id(),
        owned_agent.id(),
        owned_import.clone(),
    )
    .unwrap();
    let owned_turns = crate::app::read_external_provider_observed_turns_for_profile(
        "antigravity",
        owned_conv_id,
        &[gemini_root],
    );
    let owned_target = attached_external_observer_target_from_import(
        owned_session.id().to_string(),
        owned_agent.id().to_string(),
        None,
        owned_import,
    );
    let owned_outcome = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: owned_target,
            turns: owned_turns,
        },
    )
    .expect("owned observation should succeed");
    assert_eq!(
        owned_outcome.changed_count, 0,
        "Chariox-owned Antigravity turn read from transcript_full.jsonl must be deduplicated"
    );
}

#[test]
fn chariox_owned_antigravity_account_handoff_does_not_reimport_pruned_turns_or_duplicate_active_answer(
) {
    let temp = crate::test_temp_dir::TestTempDir::new("chariox-row2832-antigravity-handoff");
    let gemini_root = temp.path().join(".gemini");
    let conv_id = "4d157427-57d4-4ef7-9e1c-6b0a9403fe1b";
    let logs = gemini_root
        .join("antigravity-acp")
        .join("brain")
        .join(conv_id)
        .join(".system_generated")
        .join("logs");
    std::fs::create_dir_all(&logs).unwrap();

    let active_request = "Continue Row 2832 check.";
    let handoff_frame = crate::provider::encode_account_handoff(
        "<chariox_context_handoff>\nPrior context summary.\n</chariox_context_handoff>",
        active_request,
    );
    let active_user_content = format!(
        "<USER_REQUEST>\n<system_context>\n<chariox-work-context>work_id `p-821430`</chariox-work-context>\n</system_context>\n\n{handoff_frame}\n</USER_REQUEST>"
    );
    std::fs::write(
        logs.join("transcript_full.jsonl"),
        format!(
            "{}\n{}\n{}\n{}\n",
            serde_json::json!({
                "step_index": 1551,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-12-27T18:20:55Z",
                "content": "<USER_REQUEST>\nOld pruned prompt from 27 Dec.\n</USER_REQUEST>"
            }),
            serde_json::json!({
                "step_index": 1567,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-27T18:22:24Z",
                "content": "Old answer from 27 Dec."
            }),
            serde_json::json!({
                "step_index": 2040,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-12-28T02:35:10Z",
                "content": active_user_content
            }),
            serde_json::json!({
                "step_index": 2079,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-28T02:39:03Z",
                "content": "Fresh answer once."
            }),
        ),
    )
    .unwrap();

    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace-2832", "worktree-2832"))
        .expect("session should create");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-2832",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    // Only the current turn's prompt is still retained in operational history (27 Dec was pruned).
    app.append_user_prompt_history(
        session.id(),
        attachment.id(),
        agent.id(),
        active_request,
        &[],
    );

    let cursor_store = app.attached_provider_transcript_cursor_store();
    let target = attached_external_observer_target_from_provider_session(
        &cursor_store,
        session.id(),
        agent.id(),
        None,
        "antigravity",
        "antigravity-1-ynt4wuz5",
        conv_id,
        true,
    )
    .expect("Chariox-owned observer target should build");
    let turns = crate::app::read_external_provider_observed_turns_for_profile(
        "antigravity",
        conv_id,
        std::slice::from_ref(&gemini_root),
    );
    let outcome = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target,
            turns: turns.clone(),
        },
    )
    .expect("observation should succeed");
    assert_eq!(
        outcome.changed_count, 0,
        "Chariox-owned run after account handoff must neither re-import pruned 27 Dec turns nor duplicate the active turn answer"
    );

    // Even after operational history drops all older prompts, a subsequent poll past the observed
    // cursor must not re-append turns older than the cursor, while a genuinely new external turn
    // after the cursor is still observed.
    let mut second_turns = turns;
    second_turns.push(ObservedExternalProviderTurn {
        provider_turn_id: Some(format!("antigravity:{conv_id}:step:2100")),
        role: ObservedExternalProviderTurnRole::User,
        text: "Genuine new external turn.".to_string(),
        observed_at_ms: Some(1_798_426_000_000),
        user_origin: Default::default(),
    });
    second_turns.push(ObservedExternalProviderTurn {
        provider_turn_id: Some(format!("antigravity:{conv_id}:step:2101")),
        role: ObservedExternalProviderTurnRole::Assistant,
        text: "Genuine new external answer.".to_string(),
        observed_at_ms: Some(1_798_426_005_000),
        user_origin: Default::default(),
    });
    let next_target = attached_external_observer_target_from_provider_session(
        &cursor_store,
        session.id(),
        agent.id(),
        None,
        "antigravity",
        "antigravity-1-ynt4wuz5",
        conv_id,
        true,
    )
    .expect("next Chariox-owned observer target should build");
    let second_outcome = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: next_target,
            turns: second_turns,
        },
    )
    .expect("second observation should succeed");
    assert_eq!(
        second_outcome.changed_count, 2,
        "only the new external prompt and answer after the cursor should be appended"
    );
    let entries = app
        .load_session_history_entries(&session, Some(agent.id()))
        .expect("history should load");
    assert!(
        entries
            .iter()
            .all(|entry| !entry.text.contains("Old answer from 27 Dec.")
                && !entry.text.contains("Fresh answer once.")),
        "stale 27 Dec answers and active Chariox answers must stay out of external history"
    );
    assert!(
        entries
            .iter()
            .any(|entry| entry.text == "Genuine new external answer."),
        "genuinely new external turns after the cursor must still be recorded"
    );
}

#[test]
fn outside_chariox_turns_arrive_once_in_imported_and_attached_conversations_across_handoff_and_restart(
) {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, imported_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-2832-outside",
            "worktree-2832-outside",
        ))
        .expect("session should create");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-2832-outside",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");

    // 1. Imported conversation: pre-import outside turn, Chariox handoff turn, outside turn after
    // handoff, and a second outside turn after a simulated restart must each arrive once.
    let imported_conv = "conv-2832-imported";
    let import = ExternalProviderImportMetadata::observed_history(
        format!("antigravity:{imported_conv}"),
        "antigravity".to_string(),
        imported_conv.to_string(),
    );
    persist_external_import_metadata(&mut app, session.id(), imported_agent.id(), import.clone())
        .expect("import metadata should persist");
    let imported_handoff_request = "Chariox handoff turn in imported session.";
    app.append_user_prompt_history(
        session.id(),
        attachment.id(),
        imported_agent.id(),
        imported_handoff_request,
        &[],
    );
    let imported_handoff_prompt = format!(
        "<system_context>\n<chariox-work-context>work_id `p-imp`</chariox-work-context>\n</system_context>\n\n{}",
        crate::provider::encode_account_handoff(
            "<chariox_context_handoff>\nPrior summary.\n</chariox_context_handoff>",
            imported_handoff_request,
        )
    );
    let imported_handoff_clean =
        crate::provider::clean_provider_prompt(imported_handoff_prompt).expect("prompt cleans");

    let mut imported_turns = vec![
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{imported_conv}:step:1")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Outside turn before import.".to_string(),
            observed_at_ms: Some(1_798_300_000_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{imported_conv}:step:2")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Outside answer before import.".to_string(),
            observed_at_ms: Some(1_798_300_005_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{imported_conv}:step:3")),
            role: ObservedExternalProviderTurnRole::User,
            text: imported_handoff_clean,
            observed_at_ms: Some(1_798_425_310_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{imported_conv}:step:4")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Chariox answer in imported session.".to_string(),
            observed_at_ms: Some(1_798_425_320_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{imported_conv}:step:5")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Outside turn after account move.".to_string(),
            observed_at_ms: Some(1_798_425_400_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{imported_conv}:step:6")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Outside answer after account move.".to_string(),
            observed_at_ms: Some(1_798_425_405_000),
            user_origin: Default::default(),
        },
    ];
    let target_1 = attached_external_observer_target_from_import(
        session.id().to_string(),
        imported_agent.id().to_string(),
        None,
        import,
    );
    let first = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: target_1,
            turns: imported_turns.clone(),
        },
    )
    .expect("first imported poll should succeed");
    assert_eq!(
        first.changed_count, 4,
        "pre-import and post-handoff outside turns must arrive once; Chariox handoff turn must not duplicate"
    );

    // Simulated restart: rebuild target from persisted import metadata and poll again, then add a
    // new outside turn after restart.
    let reloaded_import = app
        .agents()
        .get_agent(imported_agent.id())
        .expect("agent reloads")
        .external_provider_import()
        .cloned()
        .expect("persisted import metadata");
    let target_after_restart = attached_external_observer_target_from_import(
        session.id().to_string(),
        imported_agent.id().to_string(),
        None,
        reloaded_import.clone(),
    );
    let replay = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: target_after_restart,
            turns: imported_turns.clone(),
        },
    )
    .expect("replay after restart should succeed");
    assert_eq!(
        replay.changed_count, 0,
        "repolling after restart must not duplicate existing outside turns"
    );

    imported_turns.push(ObservedExternalProviderTurn {
        provider_turn_id: Some(format!("antigravity:{imported_conv}:step:7")),
        role: ObservedExternalProviderTurnRole::User,
        text: "Outside turn after restart.".to_string(),
        observed_at_ms: Some(1_798_425_500_000),
        user_origin: Default::default(),
    });
    imported_turns.push(ObservedExternalProviderTurn {
        provider_turn_id: Some(format!("antigravity:{imported_conv}:step:8")),
        role: ObservedExternalProviderTurnRole::Assistant,
        text: "Outside answer after restart.".to_string(),
        observed_at_ms: Some(1_798_425_505_000),
        user_origin: Default::default(),
    });
    let target_new_outside = attached_external_observer_target_from_import(
        session.id().to_string(),
        imported_agent.id().to_string(),
        None,
        reloaded_import,
    );
    let after_restart = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: target_new_outside,
            turns: imported_turns,
        },
    )
    .expect("outside turn after restart should append");
    assert_eq!(after_restart.changed_count, 2);

    // 2. Attached Chariox-owned conversation: outside turns after an account move and after a
    // restart still arrive once each without duplicating earlier turns.
    let attached_conv = "conv-2832-attached";
    let (attached_session, attached_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-2832-attached",
            "worktree-2832-attached",
        ))
        .expect("attached session should create");
    let attached_attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            attached_session.id(),
            "client-2832-attached",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let owned_request = "Chariox prompt on attached run.";
    app.append_user_prompt_history(
        attached_session.id(),
        attached_attachment.id(),
        attached_agent.id(),
        owned_request,
        &[],
    );
    let cursor_store = app.attached_provider_transcript_cursor_store();
    let mut attached_turns = vec![
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{attached_conv}:step:10")),
            role: ObservedExternalProviderTurnRole::User,
            text: owned_request.to_string(),
            observed_at_ms: Some(1_798_425_600_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{attached_conv}:step:11")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Chariox owned live answer.".to_string(),
            observed_at_ms: Some(1_798_425_605_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{attached_conv}:step:12")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Outside turn on attached session.".to_string(),
            observed_at_ms: Some(1_798_425_700_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{attached_conv}:step:13")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Outside answer on attached session.".to_string(),
            observed_at_ms: Some(1_798_425_705_000),
            user_origin: Default::default(),
        },
    ];
    let attached_target_1 = attached_external_observer_target_from_provider_session(
        &cursor_store,
        attached_session.id(),
        attached_agent.id(),
        None,
        "antigravity",
        "antigravity-1-ynt4wuz5",
        attached_conv,
        true,
    )
    .expect("attached target builds");
    let attached_first = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: attached_target_1,
            turns: attached_turns.clone(),
        },
    )
    .expect("attached poll should succeed");
    assert_eq!(attached_first.changed_count, 2);

    // Rebuild target from persisted cursor store (restart) -> replay appends 0; new outside turn
    // appends once.
    let attached_target_replay = attached_external_observer_target_from_provider_session(
        &cursor_store,
        attached_session.id(),
        attached_agent.id(),
        None,
        "antigravity",
        "antigravity-1-ynt4wuz5",
        attached_conv,
        true,
    )
    .expect("rebuilt attached target builds");
    let attached_replay = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: attached_target_replay,
            turns: attached_turns.clone(),
        },
    )
    .expect("attached replay should succeed");
    assert_eq!(attached_replay.changed_count, 0);

    attached_turns.push(ObservedExternalProviderTurn {
        provider_turn_id: Some(format!("antigravity:{attached_conv}:step:14")),
        role: ObservedExternalProviderTurnRole::User,
        text: "Outside turn after attached restart.".to_string(),
        observed_at_ms: Some(1_798_425_800_000),
        user_origin: Default::default(),
    });
    attached_turns.push(ObservedExternalProviderTurn {
        provider_turn_id: Some(format!("antigravity:{attached_conv}:step:15")),
        role: ObservedExternalProviderTurnRole::Assistant,
        text: "Outside answer after attached restart.".to_string(),
        observed_at_ms: Some(1_798_425_805_000),
        user_origin: Default::default(),
    });
    let attached_target_2 = attached_external_observer_target_from_provider_session(
        &cursor_store,
        attached_session.id(),
        attached_agent.id(),
        None,
        "antigravity",
        "antigravity-1-ynt4wuz5",
        attached_conv,
        true,
    )
    .expect("second rebuilt attached target builds");
    let attached_second = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: attached_target_2,
            turns: attached_turns,
        },
    )
    .expect("attached second outside turn should append");
    assert_eq!(attached_second.changed_count, 2);
}

#[test]
fn post_cursor_outside_turns_survive_sleep_chariox_turn_clock_skew_and_identical_text() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-2832-post-cursor",
            "worktree-2832-post-cursor",
        ))
        .expect("session should create");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-2832-post-cursor",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let conv = "conv-2832-post-cursor";
    let cursor_store = app.attached_provider_transcript_cursor_store();

    // Poll 1: establish persisted cursor at step:10 (ts=1_798_400_010_000).
    app.append_user_prompt_history(
        session.id(),
        attachment.id(),
        agent.id(),
        "Initial owned turn.",
        &[],
    );
    let initial_turns = vec![
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv}:step:9")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Initial owned turn.".to_string(),
            observed_at_ms: Some(1_798_400_009_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv}:step:10")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Initial owned answer.".to_string(),
            observed_at_ms: Some(1_798_400_010_000),
            user_origin: Default::default(),
        },
    ];
    let target_1 = attached_external_observer_target_from_provider_session(
        &cursor_store,
        session.id(),
        agent.id(),
        None,
        "antigravity",
        "acct-1",
        conv,
        true,
    )
    .expect("target builds");
    assert_eq!(
        append_observed_external_turns_for_attached_target(
            &mut app,
            AttachedExternalObserverRead {
                target: target_1,
                turns: initial_turns.clone(),
            },
        )
        .expect("poll 1 succeeds")
        .changed_count,
        0
    );

    // Prune initial operational history, then while sleeping/restarting a real outside turn
    // (step:11..12) AND a later Chariox turn (step:13..14) both land before the next poll.
    app.operational_history_store()
        .prune_events_before(u64::MAX / 2, true)
        .expect("prune succeeds");
    app.append_user_prompt_history(
        session.id(),
        attachment.id(),
        agent.id(),
        "Chariox turn after sleep.",
        &[],
    );
    let mut after_sleep_turns = initial_turns;
    after_sleep_turns.extend([
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv}:step:11")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Outside turn during sleep.".to_string(),
            observed_at_ms: Some(1_798_400_020_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv}:step:12")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Outside answer during sleep.".to_string(),
            observed_at_ms: Some(1_798_400_021_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv}:step:13")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Chariox turn after sleep.".to_string(),
            observed_at_ms: Some(1_798_400_030_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv}:step:14")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Chariox answer after sleep.".to_string(),
            observed_at_ms: Some(1_798_400_031_000),
            user_origin: Default::default(),
        },
    ]);
    let target_2 = attached_external_observer_target_from_provider_session(
        &cursor_store,
        session.id(),
        agent.id(),
        None,
        "antigravity",
        "acct-1",
        conv,
        true,
    )
    .expect("target 2 builds");
    let sleep_outcome = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: target_2,
            turns: after_sleep_turns.clone(),
        },
    )
    .expect("sleep poll succeeds");
    assert_eq!(
        sleep_outcome.changed_count, 2,
        "post-cursor outside turn before a later Chariox turn must import without duplicating the Chariox turn"
    );

    // Backwards clock skew: a new distinct-ID turn after last_observed_index with ts < floor must
    // still import, and two consecutive identical-text outside turns with distinct IDs must both
    // survive while re-polling appends 0.
    let mut skewed_and_identical = after_sleep_turns;
    skewed_and_identical.extend([
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv}:step:15")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Clock-skewed outside turn.".to_string(),
            observed_at_ms: Some(1_798_400_005_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv}:step:16")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Clock-skewed outside answer.".to_string(),
            observed_at_ms: Some(1_798_400_006_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv}:step:17")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Continue".to_string(),
            observed_at_ms: Some(1_798_400_040_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv}:step:18")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "OK".to_string(),
            observed_at_ms: Some(1_798_400_041_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv}:step:19")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Continue".to_string(),
            observed_at_ms: Some(1_798_400_042_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv}:step:20")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "OK".to_string(),
            observed_at_ms: Some(1_798_400_043_000),
            user_origin: Default::default(),
        },
    ]);
    let target_3 = attached_external_observer_target_from_provider_session(
        &cursor_store,
        session.id(),
        agent.id(),
        None,
        "antigravity",
        "acct-1",
        conv,
        true,
    )
    .expect("target 3 builds");
    let skew_outcome = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: target_3,
            turns: skewed_and_identical.clone(),
        },
    )
    .expect("skewed + identical poll succeeds");
    assert_eq!(
        skew_outcome.changed_count, 6,
        "clock-skewed turn and both distinct-ID identical outside turns must import"
    );
    let target_4 = attached_external_observer_target_from_provider_session(
        &cursor_store,
        session.id(),
        agent.id(),
        None,
        "antigravity",
        "acct-1",
        conv,
        true,
    )
    .expect("target 4 builds");
    assert_eq!(
        append_observed_external_turns_for_attached_target(
            &mut app,
            AttachedExternalObserverRead {
                target: target_4,
                turns: skewed_and_identical,
            },
        )
        .expect("replay poll succeeds")
        .changed_count,
        0
    );

    // Earlier pruned "Continue" must NOT steal the single retained Chariox "Continue" credit from
    // the later active Chariox turn.
    let (session_b, agent_b) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-2832-continue",
            "worktree-2832-continue",
        ))
        .expect("session b creates");
    let attachment_b = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session_b.id(),
            "client-2832-continue",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment b attaches");
    app.append_user_prompt_history(
        session_b.id(),
        attachment_b.id(),
        agent_b.id(),
        "Continue",
        &[],
    );
    let target_b = attached_external_observer_target_from_provider_session(
        &cursor_store,
        session_b.id(),
        agent_b.id(),
        None,
        "antigravity",
        "acct-1",
        "conv-2832-continue",
        true,
    )
    .expect("target b builds");
    let continue_outcome = append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: target_b,
            turns: vec![
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("antigravity:conv-2832-continue:step:100".into()),
                    role: ObservedExternalProviderTurnRole::User,
                    text: "Continue".to_string(),
                    observed_at_ms: Some(1_798_390_000_000),
                    user_origin: Default::default(),
                },
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("antigravity:conv-2832-continue:step:101".into()),
                    role: ObservedExternalProviderTurnRole::Assistant,
                    text: "Old pruned continue answer.".to_string(),
                    observed_at_ms: Some(1_798_390_001_000),
                    user_origin: Default::default(),
                },
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("antigravity:conv-2832-continue:step:200".into()),
                    role: ObservedExternalProviderTurnRole::User,
                    text: "Continue".to_string(),
                    observed_at_ms: Some(1_798_425_000_000),
                    user_origin: Default::default(),
                },
                ObservedExternalProviderTurn {
                    provider_turn_id: Some("antigravity:conv-2832-continue:step:201".into()),
                    role: ObservedExternalProviderTurnRole::Assistant,
                    text: "Active continue answer.".to_string(),
                    observed_at_ms: Some(1_798_425_001_000),
                    user_origin: Default::default(),
                },
            ],
        },
    )
    .expect("continue poll succeeds");
    assert_eq!(
        continue_outcome.changed_count, 0,
        "earlier pruned Continue must not steal Chariox credit from the active Continue turn"
    );
}

#[test]
fn imported_pruned_turns_do_not_replay_and_reopen_account_move_preserves_outside_turns() {
    let config = DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config.clone()).expect("app boots");

    // 1. Imported conversation: prune operational history, perform a real DaemonApp reopen from
    // disk, reload persisted import metadata, and verify pruned turns do NOT replay while a new
    // outside turn arrives once.
    let (imp_session, imp_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-2832-reopen-imp",
            "worktree-2832-reopen-imp",
        ))
        .expect("imported session creates");
    let imp_conv = "conv-2832-reopen-imp";
    let import = ExternalProviderImportMetadata::observed_history(
        format!("antigravity:{imp_conv}"),
        "antigravity".to_string(),
        imp_conv.to_string(),
    );
    persist_external_import_metadata(&mut app, imp_session.id(), imp_agent.id(), import.clone())
        .expect("import persists");
    let mut imp_turns = vec![
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{imp_conv}:step:1")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Pruned imported prompt.".to_string(),
            observed_at_ms: Some(1_798_300_000_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{imp_conv}:step:2")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Pruned imported answer.".to_string(),
            observed_at_ms: Some(1_798_300_005_000),
            user_origin: Default::default(),
        },
    ];
    let imp_target = attached_external_observer_target_from_import(
        imp_session.id().to_string(),
        imp_agent.id().to_string(),
        None,
        import,
    );
    assert_eq!(
        append_observed_external_turns_for_attached_target(
            &mut app,
            AttachedExternalObserverRead {
                target: imp_target,
                turns: imp_turns.clone(),
            },
        )
        .expect("initial import succeeds")
        .changed_count,
        2
    );
    app.operational_history_store()
        .prune_events_before(u64::MAX / 2, true)
        .expect("imported history prunes");

    // 2. Attached Chariox-owned conversation: real account move (account 1 -> account 2, new
    // provider session id, <system_context> + encode_account_handoff) + real DaemonApp reopen,
    // verifying stored entries remain undeleted with exact count == 1 per outside turn.
    let (att_session, att_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-2832-reopen-att",
            "worktree-2832-reopen-att",
        ))
        .expect("attached session creates");
    let att_attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            att_session.id(),
            "client-2832-reopen-att",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attached attachment creates");
    app.append_user_prompt_history(
        att_session.id(),
        att_attachment.id(),
        att_agent.id(),
        "Account 1 owned turn.",
        &[],
    );
    let cursor_store_1 = app.attached_provider_transcript_cursor_store();
    let target_acct1 = attached_external_observer_target_from_provider_session(
        &cursor_store_1,
        att_session.id(),
        att_agent.id(),
        None,
        "antigravity",
        "acct-1",
        "conv-acct-1",
        true,
    )
    .expect("acct1 target builds");
    assert_eq!(
        append_observed_external_turns_for_attached_target(
            &mut app,
            AttachedExternalObserverRead {
                target: target_acct1,
                turns: vec![
                    ObservedExternalProviderTurn {
                        provider_turn_id: Some("antigravity:conv-acct-1:step:1".into()),
                        role: ObservedExternalProviderTurnRole::User,
                        text: "Account 1 owned turn.".to_string(),
                        observed_at_ms: Some(1_798_420_000_000),
                        user_origin: Default::default()
                    },
                    ObservedExternalProviderTurn {
                        provider_turn_id: Some("antigravity:conv-acct-1:step:2".into()),
                        role: ObservedExternalProviderTurnRole::Assistant,
                        text: "Account 1 owned answer.".to_string(),
                        observed_at_ms: Some(1_798_420_005_000),
                        user_origin: Default::default()
                    },
                    ObservedExternalProviderTurn {
                        provider_turn_id: Some("antigravity:conv-acct-1:step:3".into()),
                        role: ObservedExternalProviderTurnRole::User,
                        text: "Outside turn on account 1.".to_string(),
                        observed_at_ms: Some(1_798_420_010_000),
                        user_origin: Default::default()
                    },
                    ObservedExternalProviderTurn {
                        provider_turn_id: Some("antigravity:conv-acct-1:step:4".into()),
                        role: ObservedExternalProviderTurnRole::Assistant,
                        text: "Outside answer on account 1.".to_string(),
                        observed_at_ms: Some(1_798_420_015_000),
                        user_origin: Default::default()
                    },
                ],
            },
        )
        .expect("acct1 poll succeeds")
        .changed_count,
        2
    );

    // Move to account 2 (new provider_session_id, framed account handoff after <system_context>).
    let acct2_request = "Account 2 handoff request.";
    app.append_user_prompt_history(
        att_session.id(),
        att_attachment.id(),
        att_agent.id(),
        acct2_request,
        &[],
    );
    let acct2_handoff_clean = crate::provider::clean_provider_prompt(format!(
        "<system_context>\n<chariox-work-context>work_id `p-move`</chariox-work-context>\n</system_context>\n\n{}",
        crate::provider::encode_account_handoff(
            "<chariox_context_handoff>\nPrior summary.\n</chariox_context_handoff>",
            acct2_request,
        )
    ))
    .expect("handoff cleans");
    let mut acct2_turns = vec![
        ObservedExternalProviderTurn {
            provider_turn_id: Some("antigravity:conv-acct-2:step:1".into()),
            role: ObservedExternalProviderTurnRole::User,
            text: acct2_handoff_clean,
            observed_at_ms: Some(1_798_425_000_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some("antigravity:conv-acct-2:step:2".into()),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Account 2 handoff answer.".to_string(),
            observed_at_ms: Some(1_798_425_005_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some("antigravity:conv-acct-2:step:3".into()),
            role: ObservedExternalProviderTurnRole::User,
            text: "Outside turn on account 2.".to_string(),
            observed_at_ms: Some(1_798_425_010_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some("antigravity:conv-acct-2:step:4".into()),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Outside answer on account 2.".to_string(),
            observed_at_ms: Some(1_798_425_015_000),
            user_origin: Default::default(),
        },
    ];
    let target_acct2 = attached_external_observer_target_from_provider_session(
        &cursor_store_1,
        att_session.id(),
        att_agent.id(),
        None,
        "antigravity",
        "acct-2",
        "conv-acct-2",
        true,
    )
    .expect("acct2 target builds");
    assert_eq!(
        append_observed_external_turns_for_attached_target(
            &mut app,
            AttachedExternalObserverRead {
                target: target_acct2,
                turns: acct2_turns.clone(),
            },
        )
        .expect("acct2 poll succeeds")
        .changed_count,
        2
    );

    // Real DaemonApp restart/reopen from disk (fresh in-memory stores).
    let imp_session_id = imp_session.id().to_string();
    let imp_agent_id = imp_agent.id().to_string();
    let att_session_id = att_session.id().to_string();
    let att_agent_id = att_agent.id().to_string();
    drop(app);
    let mut reopened = DaemonApp::bootstrap(config).expect("reopened app boots from disk");

    // Check imported session after prune + reopen: pruned turns must NOT replay; new outside turn
    // arrives once.
    let reloaded_import = reopened
        .agents()
        .get_agent(&imp_agent_id)
        .expect("reopened imported agent loads")
        .external_provider_import()
        .cloned()
        .expect("persisted import cursor survives reopen");
    let imp_target_reopened = attached_external_observer_target_from_import(
        imp_session_id.clone(),
        imp_agent_id.clone(),
        None,
        reloaded_import.clone(),
    );
    assert_eq!(
        append_observed_external_turns_for_attached_target(
            &mut reopened,
            AttachedExternalObserverRead {
                target: imp_target_reopened,
                turns: imp_turns.clone(),
            },
        )
        .expect("reopened imported replay succeeds")
        .changed_count,
        0,
        "pruned imported turns must not replay after reopen"
    );
    imp_turns.extend([
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{imp_conv}:step:3")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Outside turn after reopen.".to_string(),
            observed_at_ms: Some(1_798_426_000_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{imp_conv}:step:4")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Outside answer after reopen.".to_string(),
            observed_at_ms: Some(1_798_426_005_000),
            user_origin: Default::default(),
        },
    ]);
    let imp_target_next = attached_external_observer_target_from_import(
        imp_session_id.clone(),
        imp_agent_id.clone(),
        None,
        reloaded_import,
    );
    assert_eq!(
        append_observed_external_turns_for_attached_target(
            &mut reopened,
            AttachedExternalObserverRead {
                target: imp_target_next,
                turns: imp_turns,
            },
        )
        .expect("new outside turn after reopen succeeds")
        .changed_count,
        2
    );

    // Check attached session after account move + real reopen: repolling acct-2 appends 0, a new
    // outside turn on acct-2 arrives once, and all stored outside entries stay undeleted with
    // exact count == 1.
    let cursor_store_2 = reopened.attached_provider_transcript_cursor_store();
    let target_acct2_reopened = attached_external_observer_target_from_provider_session(
        &cursor_store_2,
        &att_session_id,
        &att_agent_id,
        None,
        "antigravity",
        "acct-2",
        "conv-acct-2",
        true,
    )
    .expect("reopened acct2 target builds");
    assert_eq!(
        append_observed_external_turns_for_attached_target(
            &mut reopened,
            AttachedExternalObserverRead {
                target: target_acct2_reopened,
                turns: acct2_turns.clone(),
            },
        )
        .expect("reopened acct2 replay succeeds")
        .changed_count,
        0
    );
    acct2_turns.extend([
        ObservedExternalProviderTurn {
            provider_turn_id: Some("antigravity:conv-acct-2:step:5".into()),
            role: ObservedExternalProviderTurnRole::User,
            text: "Outside turn on account 2 after reopen.".to_string(),
            observed_at_ms: Some(1_798_426_100_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some("antigravity:conv-acct-2:step:6".into()),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Outside answer on account 2 after reopen.".to_string(),
            observed_at_ms: Some(1_798_426_105_000),
            user_origin: Default::default(),
        },
    ]);
    let target_acct2_next = attached_external_observer_target_from_provider_session(
        &cursor_store_2,
        &att_session_id,
        &att_agent_id,
        None,
        "antigravity",
        "acct-2",
        "conv-acct-2",
        true,
    )
    .expect("next acct2 target builds");
    assert_eq!(
        append_observed_external_turns_for_attached_target(
            &mut reopened,
            AttachedExternalObserverRead {
                target: target_acct2_next,
                turns: acct2_turns,
            },
        )
        .expect("post-reopen acct2 outside turn succeeds")
        .changed_count,
        2
    );

    let att_session_reloaded = reopened
        .session_state_store()
        .get_session(&att_session_id)
        .expect("reopened attached session loads");
    let att_entries = reopened
        .load_session_history_entries(&att_session_reloaded, Some(&att_agent_id))
        .expect("reopened attached history loads");
    for expected in [
        "Outside turn on account 1.",
        "Outside answer on account 1.",
        "Outside turn on account 2.",
        "Outside answer on account 2.",
        "Outside turn on account 2 after reopen.",
        "Outside answer on account 2 after reopen.",
    ] {
        assert_eq!(
            att_entries
                .iter()
                .filter(|entry| entry.text == expected)
                .count(),
            1,
            "stored outside entry `{expected}` must remain undeleted with exact count 1"
        );
    }
    assert!(
        att_entries
            .iter()
            .all(|entry| entry.text != "Account 1 owned answer."
                && entry.text != "Account 2 handoff answer."),
        "Chariox-owned answers must not be duplicated into external history"
    );
}

#[test]
fn pruned_cached_continue_does_not_starve_new_chariox_continue_while_unpruned_preserves_outside_continue(
) {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("app boots");
    let cursor_store = app.attached_provider_transcript_cursor_store();

    // 1. Pruned cached step:100 ("Continue") must NOT starve a new post-watermark Chariox
    // "Continue" (step:200) of its ownership credit.
    let (session_pruned, agent_pruned) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-2832-pruned-cached-continue",
            "worktree-2832-pruned-cached-continue",
        ))
        .expect("pruned session creates");
    let attachment_pruned = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session_pruned.id(),
            "client-2832-pruned-cached-continue",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment creates");
    app.append_user_prompt_history(
        session_pruned.id(),
        attachment_pruned.id(),
        agent_pruned.id(),
        "Continue",
        &[],
    );
    let conv_pruned = "conv-2832-pruned-cached-continue";
    let poll1_turns = vec![
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv_pruned}:step:100")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Continue".to_string(),
            observed_at_ms: Some(1_798_400_100_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv_pruned}:step:101")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "First Continue answer.".to_string(),
            observed_at_ms: Some(1_798_400_101_000),
            user_origin: Default::default(),
        },
    ];
    let target_p1 = attached_external_observer_target_from_provider_session(
        &cursor_store,
        session_pruned.id(),
        agent_pruned.id(),
        None,
        "antigravity",
        "acct-1",
        conv_pruned,
        true,
    )
    .expect("target p1 builds");
    assert_eq!(
        append_observed_external_turns_for_attached_target(
            &mut app,
            AttachedExternalObserverRead {
                target: target_p1,
                turns: poll1_turns.clone(),
            },
        )
        .expect("poll 1 succeeds")
        .changed_count,
        0
    );

    // Prune operational history so step:100's prompt is gone, then run a second Chariox "Continue".
    app.operational_history_store()
        .prune_events_before(u64::MAX / 2, true)
        .expect("prune succeeds");
    app.append_user_prompt_history(
        session_pruned.id(),
        attachment_pruned.id(),
        agent_pruned.id(),
        "Continue",
        &[],
    );
    let mut poll2_turns = poll1_turns;
    poll2_turns.extend([
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv_pruned}:step:200")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Continue".to_string(),
            observed_at_ms: Some(1_798_400_200_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv_pruned}:step:201")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Second Chariox Continue answer.".to_string(),
            observed_at_ms: Some(1_798_400_201_000),
            user_origin: Default::default(),
        },
    ]);
    let target_p2 = attached_external_observer_target_from_provider_session(
        &cursor_store,
        session_pruned.id(),
        agent_pruned.id(),
        None,
        "antigravity",
        "acct-1",
        conv_pruned,
        true,
    )
    .expect("target p2 builds");
    assert_eq!(
        append_observed_external_turns_for_attached_target(
            &mut app,
            AttachedExternalObserverRead {
                target: target_p2,
                turns: poll2_turns,
            },
        )
        .expect("poll 2 succeeds")
        .changed_count,
        0,
        "pruned cached pre-watermark step:100 must not starve new Chariox step:200 of credit"
    );

    // 2. Control: when step:100 was NOT pruned and no new Chariox prompt was sent, a genuine
    // post-watermark outside "Continue" (step:200) must still import.
    let (session_live, agent_live) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-2832-unpruned-outside-continue",
            "worktree-2832-unpruned-outside-continue",
        ))
        .expect("live session creates");
    let attachment_live = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session_live.id(),
            "client-2832-unpruned-outside-continue",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("live attachment creates");
    app.append_user_prompt_history(
        session_live.id(),
        attachment_live.id(),
        agent_live.id(),
        "Continue",
        &[],
    );
    let conv_live = "conv-2832-unpruned-outside-continue";
    let live_poll1 = vec![
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv_live}:step:100")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Continue".to_string(),
            observed_at_ms: Some(1_798_400_100_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv_live}:step:101")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Owned Continue answer.".to_string(),
            observed_at_ms: Some(1_798_400_101_000),
            user_origin: Default::default(),
        },
    ];
    let target_l1 = attached_external_observer_target_from_provider_session(
        &cursor_store,
        session_live.id(),
        agent_live.id(),
        None,
        "antigravity",
        "acct-1",
        conv_live,
        true,
    )
    .expect("target l1 builds");
    assert_eq!(
        append_observed_external_turns_for_attached_target(
            &mut app,
            AttachedExternalObserverRead {
                target: target_l1,
                turns: live_poll1.clone(),
            },
        )
        .expect("live poll 1 succeeds")
        .changed_count,
        0
    );
    // Insert 1 outside-Chariox turn ("Hi") in between so `user_prompt` history has a newer
    // external row above the unpruned Chariox "Continue".
    let mut live_poll_mid = live_poll1;
    live_poll_mid.extend([
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv_live}:step:150")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Hi".to_string(),
            observed_at_ms: Some(1_798_400_150_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv_live}:step:151")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Hello.".to_string(),
            observed_at_ms: Some(1_798_400_151_000),
            user_origin: Default::default(),
        },
    ]);
    let target_l_mid = attached_external_observer_target_from_provider_session(
        &cursor_store,
        session_live.id(),
        agent_live.id(),
        None,
        "antigravity",
        "acct-1",
        conv_live,
        true,
    )
    .expect("target l_mid builds");
    assert_eq!(
        append_observed_external_turns_for_attached_target(
            &mut app,
            AttachedExternalObserverRead {
                target: target_l_mid,
                turns: live_poll_mid.clone(),
            },
        )
        .expect("live mid poll succeeds")
        .changed_count,
        2
    );
    let mut live_poll2 = live_poll_mid;
    live_poll2.extend([
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv_live}:step:200")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Continue".to_string(),
            observed_at_ms: Some(1_798_400_200_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv_live}:step:201")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Outside Continue answer.".to_string(),
            observed_at_ms: Some(1_798_400_201_000),
            user_origin: Default::default(),
        },
    ]);
    let target_l2 = attached_external_observer_target_from_provider_session(
        &cursor_store,
        session_live.id(),
        agent_live.id(),
        None,
        "antigravity",
        "acct-1",
        conv_live,
        true,
    )
    .expect("target l2 builds");
    assert_eq!(
        append_observed_external_turns_for_attached_target(
            &mut app,
            AttachedExternalObserverRead {
                target: target_l2,
                turns: live_poll2,
            },
        )
        .expect("live poll 2 succeeds")
        .changed_count,
        2,
        "even with an outside prompt in between, unpruned step:100 must keep its pre-cursor credit so genuine outside Continue imports"
    );

    // 3. Scale control: 500 outside-Chariox prompts newer than the kept Chariox "Continue" must
    // not push the kept Chariox prompt out of the bounded SQL query.
    let (session_many, agent_many) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-2832-many-outside-prompts",
            "worktree-2832-many-outside-prompts",
        ))
        .expect("many-outside session creates");
    let attachment_many = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session_many.id(),
            "client-2832-many-outside-prompts",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("many-outside attachment creates");
    app.append_user_prompt_history(
        session_many.id(),
        attachment_many.id(),
        agent_many.id(),
        "Continue",
        &[],
    );
    let conv_many = "conv-2832-many-outside";
    let mut many_turns = vec![
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv_many}:step:100")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Continue".to_string(),
            observed_at_ms: Some(1_798_400_100_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv_many}:step:101")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Kept owned Continue answer.".to_string(),
            observed_at_ms: Some(1_798_400_101_000),
            user_origin: Default::default(),
        },
    ];
    let target_m1 = attached_external_observer_target_from_provider_session(
        &cursor_store,
        session_many.id(),
        agent_many.id(),
        None,
        "antigravity",
        "acct-1",
        conv_many,
        true,
    )
    .expect("target m1 builds");
    assert_eq!(
        append_observed_external_turns_for_attached_target(
            &mut app,
            AttachedExternalObserverRead {
                target: target_m1,
                turns: many_turns.clone(),
            },
        )
        .expect("many poll 1 succeeds")
        .changed_count,
        0
    );
    for idx in 0..500u64 {
        many_turns.push(ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv_many}:step:{}", 1000 + idx)),
            role: ObservedExternalProviderTurnRole::User,
            text: format!("Outside prompt #{idx}"),
            observed_at_ms: Some(1_798_400_200_000 + idx),
            user_origin: Default::default(),
        });
    }
    let target_m2 = attached_external_observer_target_from_provider_session(
        &cursor_store,
        session_many.id(),
        agent_many.id(),
        None,
        "antigravity",
        "acct-1",
        conv_many,
        true,
    )
    .expect("target m2 builds");
    assert_eq!(
        append_observed_external_turns_for_attached_target(
            &mut app,
            AttachedExternalObserverRead {
                target: target_m2,
                turns: many_turns.clone(),
            },
        )
        .expect("500 outside prompts poll succeeds")
        .changed_count,
        500
    );
    many_turns.extend([
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv_many}:step:2000")),
            role: ObservedExternalProviderTurnRole::User,
            text: "Continue".to_string(),
            observed_at_ms: Some(1_798_401_000_000),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            provider_turn_id: Some(format!("antigravity:{conv_many}:step:2001")),
            role: ObservedExternalProviderTurnRole::Assistant,
            text: "Outside Continue after 500 prompts.".to_string(),
            observed_at_ms: Some(1_798_401_001_000),
            user_origin: Default::default(),
        },
    ]);
    let target_m3 = attached_external_observer_target_from_provider_session(
        &cursor_store,
        session_many.id(),
        agent_many.id(),
        None,
        "antigravity",
        "acct-1",
        conv_many,
        true,
    )
    .expect("target m3 builds");
    assert_eq!(
        append_observed_external_turns_for_attached_target(
            &mut app,
            AttachedExternalObserverRead {
                target: target_m3,
                turns: many_turns,
            },
        )
        .expect("outside Continue after 500 outside prompts succeeds")
        .changed_count,
        2,
        "500 newer outside prompts must not evict the kept Chariox prompt from the bounded query"
    );
}

#[test]
fn row2971_stop_with_two_background_tasks_then_next_prompt_keeps_task_notifications_out_of_live_reloaded_and_searchable_history(
) {
    use crate::app::read_external_provider_observed_turns_for_profile;
    use crate::history::public_history::PublicHistoryDocument;
    use crate::history::{HistoryEventKind, SessionHistoryEntryKind};

    let claude_root = crate::test_temp_dir::TestTempDir::new("claude-row2971-transcript");
    let transcript_dir = claude_root.path().join("projects").join("-worktree-2971");
    std::fs::create_dir_all(&transcript_dir).expect("transcript dir creates");
    let transcript_path = transcript_dir.join("thread-2971.jsonl");
    let config = DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config.clone()).expect("app should boot");
    // Index appended turns into the searchable public_history FTS store as they arrive.
    app.operational_history_store()
        .set_public_history_projector(Arc::new(|event| {
            if !matches!(
                event.kind,
                HistoryEventKind::UserPrompt | HistoryEventKind::ProviderOutput
            ) {
                return None;
            }
            Some(PublicHistoryDocument {
                event_ref: event.event_id.clone(),
                sequence: event.sequence,
                timestamp_ms: event.timestamp_ms,
                owner_user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                session_id: event.session_id.clone()?,
                agent_id: event.agent_id.clone()?,
                kind: event.kind,
                turn_id: event.turn_id.clone(),
                text: event.content.clone()?,
                truncated: false,
            })
        }));
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace-2971", "worktree-2971"))
        .expect("session should create");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-2971",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let import = ExternalProviderImportMetadata::observed_history(
        "claude:thread-2971".to_string(),
        "claude".to_string(),
        "thread-2971".to_string(),
    );
    persist_external_import_metadata(&mut app, session.id(), agent.id(), import.clone())
        .expect("metadata should persist");

    // 1. Turn 1 starts two background agents, then the person hits Stop (active prompt ends).
    let first_prompt_text = "Start two background agents and check both.";
    let first_prompt = PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        first_prompt_text,
        PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(session.id(), first_prompt.clone(), false)
        .expect("first prompt starts");
    app.append_user_prompt_history(
        session.id(),
        attachment.id(),
        agent.id(),
        first_prompt_text,
        &[],
    );
    // Stop cancels the active prompt while Claude's two background tasks report in the JSONL.
    let _ = app
        .prompt_owner_cancel_active_prompt_only(session.id(), agent.id())
        .expect("stop clears active prompt");

    let bg1_text = "<task-notification>\n<task-id>bg-stop-1</task-id>\n<tool-use-id>toolu_bg1</tool-use-id>\n<status>killed</status>\n<summary>Background agent 1 stopped</summary>\n</task-notification>";
    let bg2_text = "[SYSTEM NOTIFICATION - NOT USER INPUT]\n<task-notification>\n<task-id>bg-stop-2</task-id>\n<tool-use-id>toolu_bg2</tool-use-id>\n<status>completed</status>\n<summary>Background agent 2 finished</summary>\n</task-notification>";
    let mut jsonl_records = vec![
        serde_json::json!({
            "type": "user",
            "uuid": "u-turn-1",
            "sessionId": "thread-2971",
            "timestamp": "2026-11-15T03:14:26.791Z",
            "message": {"role": "user", "content": first_prompt_text},
            "promptSource": "sdk",
            "turnOrigin": "sdk",
        }),
        serde_json::json!({
            "type": "assistant",
            "uuid": "a-turn-1",
            "sessionId": "thread-2971",
            "timestamp": "2026-11-15T03:14:29.955Z",
            "message": {"id": "msg_1", "role": "assistant", "stop_reason": "end_turn", "content": [{"type": "text", "text": "LAUNCHED"}]},
        }),
        serde_json::json!({
            "type": "user",
            "uuid": "u-bg-notif-1",
            "sessionId": "thread-2971",
            "timestamp": "2026-11-15T03:14:35.068Z",
            "message": {"role": "user", "content": bg1_text},
            "origin": {"kind": "task-notification", "producer": "session-task", "runId": "r1"},
            "promptSource": "system",
            "turnOrigin": "task_notification",
            "queueSkipAttachments": true,
        }),
        serde_json::json!({
            "type": "user",
            "uuid": "u-bg-notif-2",
            "sessionId": "thread-2971",
            "timestamp": "2026-11-15T03:14:36.068Z",
            "message": {"role": "user", "content": bg2_text},
            "origin": {"kind": "task-notification", "producer": "session-task", "runId": "r2"},
            "promptSource": "system",
            "turnOrigin": "task_notification",
            "queueSkipAttachments": true,
        }),
    ];

    let parse_all = |records: &[serde_json::Value]| {
        let body = records
            .iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(&transcript_path, body).expect("transcript writes");
        read_external_provider_observed_turns_for_profile(
            "claude",
            "thread-2971",
            &[claude_root.path().to_path_buf()],
        )
    };

    // Observe while stopped (active_prompt is None): neither task-notification may become a UserPrompt.
    append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: attached_external_observer_target_from_import(
                session.id().to_string(),
                agent.id().to_string(),
                None,
                import.clone(),
            ),
            turns: parse_all(&jsonl_records),
        },
    )
    .expect("post-stop observation succeeds");

    // 2. Person sends the next prompt; inside this running turn, another task-notification
    //    (including an unmarked `[SYSTEM NOTIFICATION - NOT USER INPUT]` one) also lands.
    let next_prompt_text = "Now summarize what is left.";
    let next_prompt = PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        next_prompt_text,
        PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(session.id(), next_prompt, false)
        .expect("next prompt starts");
    app.append_user_prompt_history(
        session.id(),
        attachment.id(),
        agent.id(),
        next_prompt_text,
        &[],
    );
    jsonl_records.push(serde_json::json!({
        "type": "user",
        "uuid": "u-turn-2",
        "sessionId": "thread-2971",
        "timestamp": "2026-11-15T03:14:40.000Z",
        "message": {"role": "user", "content": next_prompt_text},
        "promptSource": "sdk",
        "turnOrigin": "sdk",
    }));
    jsonl_records.push(serde_json::json!({
        "type": "user",
        "uuid": "u-bg-in-turn-prefixed",
        "sessionId": "thread-2971",
        "timestamp": "2026-11-15T03:14:41.000Z",
        "message": {"role": "user", "content": "[SYSTEM NOTIFICATION - NOT USER INPUT]\n<task-notification><task-id>bg-inturn-3</task-id><status>completed</status></task-notification>"},
    }));
    jsonl_records.push(serde_json::json!({
        "type": "assistant",
        "uuid": "a-turn-2",
        "sessionId": "thread-2971",
        "timestamp": "2026-11-15T03:14:42.000Z",
        "message": {"id": "msg_2", "role": "assistant", "stop_reason": "end_turn", "content": [{"type": "text", "text": "Only step 3 remains."}]},
    }));

    // 3. A person who literally types `<task-notification>` themselves (explicit human origin)
    //    keeps their own bubble even while a Chariox prompt is active.
    let human_typed_markup = "<task-notification><task-id>person-literal-42</task-id><status>completed</status></task-notification>";
    jsonl_records.push(serde_json::json!({
        "type": "user",
        "uuid": "u-human-literal",
        "sessionId": "thread-2971",
        "timestamp": "2026-11-15T03:14:45.000Z",
        "message": {"role": "user", "content": human_typed_markup},
        "origin": {"kind": "human"},
        "promptSource": "typed",
        "turnOrigin": "human",
    }));

    let current_import = app
        .agents
        .get_agent(agent.id())
        .unwrap()
        .external_provider_import()
        .cloned()
        .unwrap();
    append_observed_external_turns_for_attached_target(
        &mut app,
        AttachedExternalObserverRead {
            target: attached_external_observer_target_from_import(
                session.id().to_string(),
                agent.id().to_string(),
                None,
                current_import,
            ),
            turns: parse_all(&jsonl_records),
        },
    )
    .expect("running-turn observation succeeds");

    let assert_user_bubbles = |entries: &[SessionHistoryEntry], phase: &str| {
        let user_texts: Vec<&str> = entries
            .iter()
            .filter(|entry| entry.kind == SessionHistoryEntryKind::UserPrompt)
            .map(|entry| entry.text.trim())
            .collect();
        assert_eq!(
            user_texts,
            vec![first_prompt_text, next_prompt_text, human_typed_markup],
            "{phase}: only the person's own prompts (including literally typed markup) may appear as UserPrompt bubbles"
        );
        for forbidden in ["bg-stop-1", "bg-stop-2", "bg-inturn-3"] {
            assert!(
                user_texts.iter().all(|text| !text.contains(forbidden)),
                "{phase}: provider notification {forbidden} leaked into UserPrompt bubbles: {user_texts:?}"
            );
        }
    };

    // Live view check.
    let live_entries = app
        .load_session_history_entries(&session, Some(agent.id()))
        .expect("live history loads");
    assert_user_bubbles(&live_entries, "live");

    // Agent-searchable history check (public_history FTS index over operational_history_store).
    let store = app.operational_history_store().clone();
    {
        let _guard = store.lock_public_history().expect("public history lock");
        for forbidden in ["bg-stop-1", "bg-stop-2", "bg-inturn-3"] {
            let hits = store
                .search_public_history_locked(
                    crate::session::DEFAULT_LOCAL_USER_ID,
                    session.id(),
                    Some(agent.id()),
                    forbidden,
                    20,
                    None,
                )
                .expect("searchable history query succeeds");
            assert!(
                hits.hits.is_empty(),
                "provider notification {forbidden} must not appear in agent-searchable history"
            );
        }
        let person_hits = store
            .search_public_history_locked(
                crate::session::DEFAULT_LOCAL_USER_ID,
                session.id(),
                Some(agent.id()),
                "person-literal-42",
                20,
                None,
            )
            .expect("searchable history query for person prompt succeeds");
        assert_eq!(
            person_hits.hits.len(),
            1,
            "person-typed <task-notification> must stay searchable in agent history"
        );
    }

    // After reload check: reopen DaemonApp on the same persisted state and re-observe transcript.
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    drop(store);
    drop(app);
    let mut reloaded = DaemonApp::bootstrap(config).expect("reloaded app boots");
    let reloaded_session = reloaded
        .session_state_store()
        .get_session(&session_id)
        .expect("session survives reload");
    let reloaded_import = reloaded
        .agents
        .get_agent(&agent_id)
        .unwrap()
        .external_provider_import()
        .cloned()
        .unwrap();
    append_observed_external_turns_for_attached_target(
        &mut reloaded,
        AttachedExternalObserverRead {
            target: attached_external_observer_target_from_import(
                session_id.clone(),
                agent_id.clone(),
                None,
                reloaded_import,
            ),
            turns: parse_all(&jsonl_records),
        },
    )
    .expect("post-reload observation succeeds");
    let reloaded_entries = reloaded
        .load_session_history_entries(&reloaded_session, Some(&agent_id))
        .expect("reloaded history loads");
    assert_user_bubbles(&reloaded_entries, "after reload");
}

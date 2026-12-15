use crate::error::DaemonError;
use crate::history::{HistoryEventQuery, OperationalHistoryStore, SessionHistoryStore};
use crate::local::{
    AgentUtilityInput, AgentUtilityKind, AgentUtilityOutput, LocalDaemonRequest,
    LocalDaemonResponse, RunAgentUtilityRequest, SemanticRecallMatch, SemanticSearchRecallMode,
    SemanticSearchRecallRequest,
};
use crate::runtime::agent_utility_executor::run_agent_utility;
use crate::runtime::history_requests::{
    execute_agent_transcript_entry_read, execute_agent_transcript_peek,
    execute_prompt_input_history_request as execute_prompt_input_history,
    execute_query_recall_request as execute_query_recall,
    execute_record_prompt_input_history_request as execute_record_prompt_input_history,
    execute_scoped_session_history_blob_content_request,
    execute_scoped_session_history_blob_contents_request,
    execute_scoped_session_history_outline_request, knn_semantic_recall_search,
    prompt_input_recorded_by, recall_query_from_request, recall_query_from_search_request,
    semantic_recall_utility_input_from_search_request,
};
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::runtime::state::KernelRuntimeState;
use std::time::Instant;

/// A recall that names no room searches every room's history. So does an agent-mode semantic
/// recall: its room only picks the focused agent that runs the search, whose candidates come
/// from every room. The semantic recall utility is the same search run directly: its room
/// picks the agent, and its input scopes the candidates, which stay in that room only when
/// the input names it.
pub(crate) fn recall_across_rooms(request: &LocalDaemonRequest) -> bool {
    match request {
        LocalDaemonRequest::QueryRecall(recall) => recall.session_id.is_none(),
        LocalDaemonRequest::SearchRecall(recall) => recall.session_id.is_none(),
        LocalDaemonRequest::SemanticSearchRecall(recall) => {
            recall.session_id.is_none()
                || recall.mode.unwrap_or_default() == SemanticSearchRecallMode::Agent
        }
        LocalDaemonRequest::RunAgentUtility(RunAgentUtilityRequest {
            session_id,
            input: AgentUtilityInput::SemanticRecallSearch(search),
            ..
        }) => search.session_id.as_ref() != Some(session_id),
        _ => false,
    }
}

/// MP-08 / MP-11: an agent's history is its trace, so a room member reads only the agents the
/// room shows them the trace of (`can_view_agent_trace_owned_by`). An outline keeps the visible
/// agents (a view lists every agent of the room); blob content of a hidden agent is refused.
/// Recall across rooms searches every room's history, so only the kernel's owner may.
pub(crate) async fn authorize_history_request(
    runtime_state: &KernelRuntimeState,
    caller_user_id: &str,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonRequest, DaemonError> {
    if recall_across_rooms(&request) && !runtime_state.acts_for_kernel_owner(caller_user_id) {
        return Err(DaemonError::OwnershipAccessDenied {
            user_id: caller_user_id.to_string(),
            owner_user_id: crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
            resource: "every room's history".into(),
            operation: "recall across rooms",
        });
    }
    let session_id = match &request {
        LocalDaemonRequest::GetSessionHistoryOutline(outline) => &outline.session_id,
        LocalDaemonRequest::GetSessionHistoryBlobContent(blob) => &blob.session_id,
        LocalDaemonRequest::GetSessionHistoryBlobContents(blobs) => &blobs.session_id,
        LocalDaemonRequest::PeekAgentTranscript(peek) => &peek.session_id,
        LocalDaemonRequest::ReadAgentTranscriptEntry(read) => &read.session_id,
        _ => return Ok(request),
    };
    let session = runtime_state.session_with_agents(session_id)?;
    let visible = |agent_id: &str| {
        session.agents().iter().any(|agent| {
            agent.id() == agent_id
                && runtime_state.can_view_agent_trace_owned_by(
                    &session,
                    caller_user_id,
                    agent.owner_user_id(),
                )
        })
    };
    let hidden_blob_agent = match &request {
        LocalDaemonRequest::GetSessionHistoryBlobContent(blob) => Some(&blob.agent_id),
        LocalDaemonRequest::GetSessionHistoryBlobContents(blobs) => Some(&blobs.agent_id),
        LocalDaemonRequest::PeekAgentTranscript(peek) => Some(&peek.agent_id),
        LocalDaemonRequest::ReadAgentTranscriptEntry(read) => Some(&read.agent_id),
        _ => None,
    }
    .filter(|agent_id| !visible(agent_id));
    if let Some(agent_id) = hidden_blob_agent {
        return Err(DaemonError::OwnershipAccessDenied {
            user_id: caller_user_id.to_string(),
            owner_user_id: session.owner_user_id().to_string(),
            resource: agent_id.clone(),
            operation: "read agent history",
        });
    }
    let LocalDaemonRequest::GetSessionHistoryOutline(mut outline) = request else {
        return Ok(request);
    };
    let visible_agent_ids = |agent_ids: Vec<String>| {
        agent_ids
            .into_iter()
            .filter(|agent_id| visible(agent_id.trim()))
            .collect::<Vec<_>>()
    };
    outline.agent_ids = match outline.agent_ids.take() {
        Some(agent_ids) => Some(visible_agent_ids(agent_ids)),
        None if session.agents().iter().all(|agent| visible(agent.id())) => None,
        None => Some(visible_agent_ids(
            session
                .agents()
                .iter()
                .map(|agent| agent.id().to_string())
                .collect(),
        )),
    };
    Ok(LocalDaemonRequest::GetSessionHistoryOutline(outline))
}

pub(crate) async fn execute_history_request(
    history_store: SessionHistoryStore,
    operational_history_store: OperationalHistoryStore,
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    crate::runtime::cpu_attribution::instrument_future(
        crate::runtime::cpu_attribution::CpuSubsystem::History,
        execute_history_request_inner(
            history_store,
            operational_history_store,
            runtime_state,
            config_projection,
            request,
        ),
    )
    .await
}

async fn execute_history_request_inner(
    history_store: SessionHistoryStore,
    operational_history_store: OperationalHistoryStore,
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    match request {
        LocalDaemonRequest::GetSessionUsage(request) => {
            runtime_state.session_with_agents(&request.session_id)?;
            Ok(LocalDaemonResponse::SessionUsage {
                report: crate::usage_accounting::report::load(
                    &operational_history_store,
                    &request.session_id,
                )?,
            })
        }
        LocalDaemonRequest::GetSessionHistoryOutline(request) => {
            // MP-08 / MP-10: new attachments are registered before this read.
            // Fence earlier asynchronous publication; subsequent live rows are
            // already buffered for that attachment with their reserved sequence.
            runtime_state
                .flush_session_provider_history(&request.session_id)
                .await?;
            // The request is authorized for its caller already, so what it names and
            // the history committed so far (appended, rewritten in place or deleted)
            // are all its response depends on: a read in flight under the same key
            // answers it.
            let key = format!(
                "history outline {} {request:?}",
                operational_history_store.committed_revision()
            );
            runtime_state
                .read_once(key, || async move {
                    let started = Instant::now();
                    let session_id = request.session_id.clone();
                    let requested_agent_count = request.agent_ids.as_ref().map_or(0, Vec::len);
                    let snapshot_started = Instant::now();
                    let snapshot = runtime_state.session_with_agents(&request.session_id)?;
                    let snapshot_ms = snapshot_started.elapsed().as_millis();
                    let legacy_import_started = Instant::now();
                    ensure_operational_history_for_outline(
                        &history_store,
                        &operational_history_store,
                        &snapshot,
                    )?;
                    let legacy_import_ms = legacy_import_started.elapsed().as_millis();
                    let agent_imports = snapshot
                        .agents()
                        .iter()
                        .filter_map(|agent| {
                            agent
                                .external_provider_import()
                                .cloned()
                                .map(|import| (agent.id().to_string(), import))
                        })
                        .collect();
                    let projection_started = Instant::now();
                    let response = execute_scoped_session_history_outline_request(
                        operational_history_store,
                        request,
                        agent_imports,
                    )
                    .await;
                    let projection_ms = projection_started.elapsed().as_millis();
                    let total_ms = started.elapsed().as_millis();
                    if total_ms >= 500 {
                        crate::logging::info_with_fields(
                            "history.outline",
                            "session history outline request completed slowly",
                            serde_json::json!({
                                "session_id": session_id,
                                "requested_agent_count": requested_agent_count,
                                "snapshot_ms": snapshot_ms,
                                "legacy_import_ms": legacy_import_ms,
                                "projection_ms": projection_ms,
                                "total_ms": total_ms,
                                "succeeded": response.is_ok(),
                            }),
                        );
                    }
                    response
                })
                .await
        }
        LocalDaemonRequest::GetSessionHistoryBlobContent(request) => {
            runtime_state
                .flush_session_provider_history(&request.session_id)
                .await?;
            let agent_import =
                agent_external_import(runtime_state, &request.session_id, &request.agent_id)
                    .await?;
            execute_scoped_session_history_blob_content_request(
                operational_history_store,
                request,
                agent_import,
            )
            .await
        }
        LocalDaemonRequest::GetSessionHistoryBlobContents(request) => {
            runtime_state
                .flush_session_provider_history(&request.session_id)
                .await?;
            let agent_import =
                agent_external_import(runtime_state, &request.session_id, &request.agent_id)
                    .await?;
            execute_scoped_session_history_blob_contents_request(
                operational_history_store,
                request,
                agent_import,
            )
            .await
        }
        LocalDaemonRequest::PeekAgentTranscript(request) => {
            runtime_state
                .flush_session_provider_history(&request.session_id)
                .await?;
            let agent_import =
                agent_external_import(runtime_state, &request.session_id, &request.agent_id)
                    .await?;
            let room = request.session_id.clone();
            let peek = execute_agent_transcript_peek(
                operational_history_store,
                request,
                agent_import,
                crate::session::unix_epoch_ms(),
                runtime_state.agent_peek_text_protector(&room),
            )
            .await?;

            Ok(LocalDaemonResponse::AgentTranscriptPeek { peek })
        }
        LocalDaemonRequest::ReadAgentTranscriptEntry(request) => {
            runtime_state
                .flush_session_provider_history(&request.session_id)
                .await?;
            let agent_import =
                agent_external_import(runtime_state, &request.session_id, &request.agent_id)
                    .await?;
            let room = request.session_id.clone();
            let page = execute_agent_transcript_entry_read(
                operational_history_store,
                request,
                agent_import,
                runtime_state.agent_peek_text_protector(&room),
            )
            .await?;

            Ok(LocalDaemonResponse::AgentTranscriptEntryPage { page })
        }
        LocalDaemonRequest::QueryRecall(request) => {
            execute_query_recall_request(
                operational_history_store,
                config_projection,
                recall_query_from_request(request),
            )
            .await
        }
        LocalDaemonRequest::SearchRecall(request) => {
            execute_query_recall_request(
                operational_history_store,
                config_projection,
                recall_query_from_search_request(request),
            )
            .await
        }
        LocalDaemonRequest::SemanticSearchRecall(request) => {
            execute_semantic_search_recall_request(runtime_state, config_projection, request).await
        }
        _ => Err(DaemonError::LocalTransport {
            operation: "recall request",
            message: "unsupported recall request".to_string(),
        }),
    }
}

fn ensure_operational_history_for_outline(
    history_store: &SessionHistoryStore,
    operational_history_store: &OperationalHistoryStore,
    session: &crate::session::RuntimeSession,
) -> Result<(), DaemonError> {
    let _import_guard = operational_history_store.lock_legacy_import()?;
    if operational_history_store.legacy_fallback_disabled(session.id())? {
        return Ok(());
    }
    let entries = match history_store.load(session) {
        Ok(entries) => entries,
        Err(error) if operational_history_store.has_session_events(session.id())? => {
            crate::logging::warn_with_fields(
                "history.outline",
                "legacy transcript migration deferred; using operational history",
                serde_json::json!({
                    "session_id": session.id(),
                    "error": error.to_string(),
                }),
            );
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    if entries.is_empty() {
        operational_history_store.mark_legacy_fallback_disabled(session.id())?;
        return Ok(());
    }
    let imported = operational_history_store.append_missing_legacy_transcripts(&entries)?;
    operational_history_store.mark_legacy_fallback_disabled(session.id())?;
    if !imported.is_empty() {
        crate::logging::info_with_fields(
            "history.outline",
            "backfilled legacy session history for outline request",
            serde_json::json!({
                "session_id": session.id(),
                "imported_event_count": imported.len(),
            }),
        );
    }
    Ok(())
}

async fn agent_external_import(
    runtime_state: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
) -> Result<Option<crate::provider::ExternalProviderImportMetadata>, DaemonError> {
    let snapshot = runtime_state.session_with_agents(session_id)?;
    Ok(snapshot
        .agents()
        .iter()
        .find(|agent| agent.id() == agent_id)
        .and_then(|agent| agent.external_provider_import().cloned()))
}

/// MP-08 / MP-11: a member's prompt input history holds what they recorded and the prompts of
/// the agents whose trace the room shows them (`can_view_agent_trace_owned_by`).
pub(crate) async fn execute_prompt_input_request(
    operational_history_store: OperationalHistoryStore,
    runtime_state: &KernelRuntimeState,
    caller_user_id: &str,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    match request {
        LocalDaemonRequest::GetPromptInputHistory(request) => {
            let session = runtime_state.session_with_agents(&request.session_id)?;
            let author =
                runtime_state.room_member_user_id_in(session.owner_user_id(), caller_user_id);
            let traced_agents = session
                .agents()
                .iter()
                .filter(|agent| {
                    runtime_state.can_view_agent_trace_owned_by(
                        &session,
                        caller_user_id,
                        agent.owner_user_id(),
                    )
                })
                .map(|agent| agent.id().to_string())
                .collect::<std::collections::HashSet<_>>();
            execute_prompt_input_history(operational_history_store, request, move |event| {
                match event.kind {
                    crate::history::HistoryEventKind::PromptInput => {
                        prompt_input_recorded_by(event, &author)
                    }
                    _ => event
                        .agent_id
                        .as_deref()
                        .is_some_and(|agent_id| traced_agents.contains(agent_id)),
                }
            })
            .await
        }
        LocalDaemonRequest::RecordPromptInputHistory(request) => {
            let author = runtime_state.room_member_user_id(&request.session_id, caller_user_id);
            execute_record_prompt_input_history(operational_history_store, request, author).await
        }
        _ => Err(DaemonError::LocalTransport {
            operation: "prompt input history request",
            message: "unsupported prompt input history request".to_string(),
        }),
    }
}

pub(crate) async fn execute_query_recall_request(
    operational_history_store: OperationalHistoryStore,
    config_projection: &DaemonConfigProjectionStore,
    query: HistoryEventQuery,
) -> Result<LocalDaemonResponse, DaemonError> {
    let archive_config = config_projection.snapshot().user_config.history.archive;
    execute_query_recall(operational_history_store, archive_config, query).await
}

pub(crate) async fn execute_semantic_search_recall_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    request: SemanticSearchRecallRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    match request.mode.unwrap_or_default() {
        SemanticSearchRecallMode::Knn => {
            execute_knn_semantic_search_recall_request(config_projection, request).await
        }
        SemanticSearchRecallMode::Agent => {
            execute_agent_semantic_search_recall_request(runtime_state, config_projection, request)
                .await
        }
    }
}

async fn execute_knn_semantic_search_recall_request(
    config_projection: &DaemonConfigProjectionStore,
    request: SemanticSearchRecallRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let requested_limit = request.limit.unwrap_or(20).clamp(1, 100);
    let (results, next_cursor, unavailable_reason) =
        execute_knn_semantic_recall_search(config_projection, request, requested_limit).await?;
    Ok(LocalDaemonResponse::SemanticRecallEvents {
        results,
        next_cursor,
        unavailable_reason,
        answer: None,
    })
}

async fn execute_agent_semantic_search_recall_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    request: SemanticSearchRecallRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let Some(session_id) = request.session_id.clone() else {
        return Ok(LocalDaemonResponse::SemanticRecallEvents {
            results: Vec::new(),
            next_cursor: None,
            unavailable_reason: Some(
                "focused-agent semantic recall search requires a session".to_string(),
            ),
            answer: None,
        });
    };
    let Some(agent_id) = runtime_state.focused_agent_id(&session_id).await? else {
        return Ok(LocalDaemonResponse::SemanticRecallEvents {
            results: Vec::new(),
            next_cursor: None,
            unavailable_reason: Some(
                "focused-agent semantic recall search requires a focused agent".to_string(),
            ),
            answer: None,
        });
    };
    let result = run_agent_utility(
        runtime_state,
        config_projection.snapshot().user_config.history.archive,
        RunAgentUtilityRequest {
            session_id,
            agent_id,
            kind: AgentUtilityKind::SemanticRecallSearch,
            input: AgentUtilityInput::SemanticRecallSearch(
                semantic_recall_utility_input_from_search_request(request),
            ),
        },
    )
    .await?;
    let AgentUtilityOutput::SemanticRecallSearch { answer, matches } = result.output else {
        return Err(DaemonError::LocalTransport {
            operation: "semantic recall agent search",
            message: "semantic recall utility returned unexpected output".to_string(),
        });
    };
    Ok(LocalDaemonResponse::SemanticRecallEvents {
        results: matches,
        next_cursor: None,
        unavailable_reason: None,
        answer: Some(answer),
    })
}

async fn execute_knn_semantic_recall_search(
    config_projection: &DaemonConfigProjectionStore,
    request: SemanticSearchRecallRequest,
    requested_limit: usize,
) -> Result<(Vec<SemanticRecallMatch>, Option<String>, Option<String>), DaemonError> {
    let archive_config = config_projection.snapshot().user_config.history.archive;
    knn_semantic_recall_search(archive_config, request, requested_limit).await
}

#[cfg(test)]
mod tests {
    use crate::config::DaemonConfig;
    use crate::history::{
        HistoryEventTurnContext, OperationalHistoryStore, SessionHistoryEntry,
        SessionHistoryEntryKind, SessionHistoryStore,
    };
    use crate::session::{CreateSessionRequest, SessionService};
    use crate::terminal::TerminalOutputKind;

    use super::ensure_operational_history_for_outline;

    #[test]
    fn outline_history_imports_legacy_jsonl_when_operational_history_is_empty() {
        let config = DaemonConfig::for_tests();
        let mut sessions = SessionService::new(&config);
        let session = sessions
            .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
            .expect("session should create");
        let history_store = SessionHistoryStore::new(config.session_history_root())
            .expect("legacy history should initialize");
        let operational_history_store =
            OperationalHistoryStore::open(config.operational_history_path())
                .expect("operational history should open");
        let legacy_prompt =
            SessionHistoryEntry::user_prompt(session.id(), "attachment-1", "agent-1", "legacy");
        history_store
            .append(&session, &legacy_prompt)
            .expect("legacy history should append");

        ensure_operational_history_for_outline(
            &history_store,
            &operational_history_store,
            &session,
        )
        .expect("legacy history should import");
        assert!(
            operational_history_store
                .legacy_fallback_disabled(session.id())
                .expect("legacy import marker should load"),
            "completed legacy imports should not rescan the JSONL transcript"
        );

        let entries = operational_history_store
            .load_session_history_entries(session.id(), Some("agent-1"))
            .expect("operational history should load");
        assert_eq!(entries, vec![legacy_prompt]);
    }

    #[test]
    fn outline_history_imports_missing_legacy_jsonl_after_operational_history_exists() {
        let config = DaemonConfig::for_tests();
        let mut sessions = SessionService::new(&config);
        let session = sessions
            .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
            .expect("session should create");
        let history_store = SessionHistoryStore::new(config.session_history_root())
            .expect("legacy history should initialize");
        let operational_history_store =
            OperationalHistoryStore::open(config.operational_history_path())
                .expect("operational history should open");
        let external_prompt = SessionHistoryEntry::external_provider_observed(
            session.id(),
            None,
            "agent-1",
            SessionHistoryEntryKind::UserPrompt,
            "external",
            "codex",
            "thread-1",
            Some("turn-1".to_string()),
            Some(1),
        );
        operational_history_store
            .append_transcript(&external_prompt, HistoryEventTurnContext::default())
            .expect("operational history should append");
        let legacy_output = SessionHistoryEntry::provider_output(
            session.id(),
            "provider-run-1",
            Some("agent-1"),
            TerminalOutputKind::ProviderOutput,
            Some("legacy-output".to_string()),
            "legacy output",
        );
        history_store
            .append(&session, &legacy_output)
            .expect("legacy history should append");

        ensure_operational_history_for_outline(
            &history_store,
            &operational_history_store,
            &session,
        )
        .expect("legacy history should import missing entries");

        let entries = operational_history_store
            .load_session_history_entries(session.id(), Some("agent-1"))
            .expect("operational history should load");
        assert_eq!(entries, vec![external_prompt, legacy_output]);
    }

    #[test]
    fn outline_history_does_not_rescan_legacy_jsonl_after_migration_marker() {
        let config = DaemonConfig::for_tests();
        let mut sessions = SessionService::new(&config);
        let session = sessions
            .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
            .expect("session should create");
        let history_store = SessionHistoryStore::new(config.session_history_root())
            .expect("legacy history should initialize");
        let operational_history_store =
            OperationalHistoryStore::open(config.operational_history_path())
                .expect("operational history should open");

        ensure_operational_history_for_outline(
            &history_store,
            &operational_history_store,
            &session,
        )
        .expect("empty legacy attempt should complete");
        assert!(operational_history_store
            .legacy_fallback_disabled(session.id())
            .expect("legacy import marker should load"));

        let late_legacy_prompt =
            SessionHistoryEntry::user_prompt(session.id(), "attachment-1", "agent-1", "late");
        history_store
            .append(&session, &late_legacy_prompt)
            .expect("late legacy record should append");

        ensure_operational_history_for_outline(
            &history_store,
            &operational_history_store,
            &session,
        )
        .expect("marked legacy import should remain complete");

        assert!(
            operational_history_store
                .load_session_history_entries(session.id(), Some("agent-1"))
                .expect("operational history should load")
                .is_empty(),
            "legacy JSONL must be migration-only once its marker is present"
        );
    }
}

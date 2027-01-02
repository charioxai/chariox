// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! After going back to v0.1.2 a person's Rooms must still open: every line this kernel writes to
//! a Room's history file is read here by a copy of the v0.1.2 structs.
use super::super::{
    RuntimeNoticeKind, SessionHistoryExternalObservation, SessionHistoryNoticeReason,
};
use super::*;
use crate::session::{PromptOrigin, RuntimeSession};

/// Copied from `0f9dfeac0cdc` (v0.1.2); do not extend with later values.
mod v012 {
    use serde::Deserialize;

    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum SessionHistoryEntryKind {
        UserPrompt,
        ProviderOutput,
        ProviderReasoning,
        ProviderTool,
        ProviderError,
        ProviderStatus,
        ContextCompacted,
        Notice,
    }

    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum SessionHistoryNoticeReason {
        AgentDeadlineReached,
    }

    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum SessionHistoryEntrySource {
        ExternalProviderObserved,
    }

    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum PromptOrigin {
        Chariox,
        CompletionCheck,
        External,
        Schedule,
        Http,
        Notification,
    }

    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    pub struct SessionHistoryExternalObservation {
        pub settles_active_prompt: bool,
        pub passive_telemetry: bool,
    }

    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    pub struct SessionHistoryPromptAttachment {
        pub url: String,
        pub mime: String,
        #[serde(default)]
        pub filename: Option<String>,
        #[serde(default)]
        pub preview_url: Option<String>,
        #[serde(default)]
        pub size_bytes: Option<u64>,
        #[serde(default)]
        pub contents_base64: Option<String>,
    }

    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    pub struct SessionHistoryEntry {
        pub session_id: String,
        pub provider_run_id: Option<String>,
        #[serde(default)]
        pub agent_id: Option<String>,
        pub source_attachment_id: Option<String>,
        #[serde(default)]
        pub prompt_origin: Option<PromptOrigin>,
        #[serde(default)]
        pub prompt_author: Option<String>,
        pub kind: SessionHistoryEntryKind,
        #[serde(default)]
        pub notice_reason: Option<SessionHistoryNoticeReason>,
        #[serde(default)]
        pub merge_key: Option<String>,
        #[serde(default)]
        pub source: Option<SessionHistoryEntrySource>,
        #[serde(default)]
        pub external_provider: Option<String>,
        #[serde(default)]
        pub external_provider_session_id: Option<String>,
        #[serde(default)]
        pub external_provider_turn_id: Option<String>,
        #[serde(default)]
        pub observed_at_ms: Option<u64>,
        #[serde(default)]
        pub external_observation: Option<SessionHistoryExternalObservation>,
        #[serde(default)]
        pub attachments: Vec<SessionHistoryPromptAttachment>,
        pub text: String,
        pub timestamp_ms: u64,
    }
}

const REASONS: [SessionHistoryNoticeReason; 5] = [
    SessionHistoryNoticeReason::AgentDeadlineReached,
    SessionHistoryNoticeReason::SteerUnconfirmed,
    SessionHistoryNoticeReason::PromptUnconfirmed,
    SessionHistoryNoticeReason::InboxDeferred,
    SessionHistoryNoticeReason::SudoInboxDeferred,
];

fn room() -> (DaemonConfig, RuntimeSession, SessionHistoryStore) {
    let config = DaemonConfig::for_tests();
    let session = SessionService::new(&config)
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let store = SessionHistoryStore::new(config.session_history_root())
        .expect("history store should initialize");
    (config, session, store)
}

fn notice(session: &RuntimeSession, text: &str) -> SessionHistoryEntry {
    SessionHistoryEntry::notice(session.id(), Some("run-1"), Some("agent-1"), text)
}

/// Every value an entry can carry. A new variant fails to compile in the matches below: add it to
/// the lists here and decide how v0.1.2 reads it.
fn every_value(session: &RuntimeSession) -> Vec<SessionHistoryEntry> {
    let mut entries = Vec::new();
    for kind in [
        SessionHistoryEntryKind::UserPrompt,
        SessionHistoryEntryKind::ProviderOutput,
        SessionHistoryEntryKind::ProviderReasoning,
        SessionHistoryEntryKind::ProviderTool,
        SessionHistoryEntryKind::ProviderError,
        SessionHistoryEntryKind::ProviderStatus,
        SessionHistoryEntryKind::ContextCompacted,
        SessionHistoryEntryKind::Notice,
    ] {
        match kind {
            SessionHistoryEntryKind::UserPrompt
            | SessionHistoryEntryKind::ProviderOutput
            | SessionHistoryEntryKind::ProviderReasoning
            | SessionHistoryEntryKind::ProviderTool
            | SessionHistoryEntryKind::ProviderError
            | SessionHistoryEntryKind::ProviderStatus
            | SessionHistoryEntryKind::ContextCompacted
            | SessionHistoryEntryKind::Notice => {}
        }
        let mut entry = notice(session, "every kind");
        entry.kind = kind;
        entry.source_attachment_id = Some("attachment-1".into());
        entries.push(entry);
    }
    for origin in [
        PromptOrigin::Chariox,
        PromptOrigin::CompletionCheck,
        PromptOrigin::External,
        PromptOrigin::Schedule,
        PromptOrigin::Http,
        PromptOrigin::Notification,
    ] {
        match origin {
            PromptOrigin::Chariox
            | PromptOrigin::CompletionCheck
            | PromptOrigin::External
            | PromptOrigin::Schedule
            | PromptOrigin::Http
            | PromptOrigin::Notification => {}
        }
        let mut entry = notice(session, "every prompt origin");
        entry.source_attachment_id = Some("attachment-1".into());
        entry.prompt_origin = Some(origin);
        entry.prompt_author = Some("user-1".into());
        entry.attachments = vec![SessionHistoryPromptAttachment {
            url: "file:///notes.txt".into(),
            mime: "text/plain".into(),
            filename: Some("notes.txt".into()),
            preview_url: None,
            size_bytes: Some(3),
            contents_base64: Some("YWJj".into()),
        }];
        entries.push(entry);
    }
    for kind in [
        RuntimeNoticeKind::Status,
        RuntimeNoticeKind::Error,
        RuntimeNoticeKind::Internal,
    ] {
        match kind {
            RuntimeNoticeKind::Status | RuntimeNoticeKind::Error | RuntimeNoticeKind::Internal => {}
        }
        entries.push(notice(session, "every notice kind").with_notice_kind(kind));
    }
    for reason in REASONS {
        match reason {
            SessionHistoryNoticeReason::AgentDeadlineReached
            | SessionHistoryNoticeReason::SteerUnconfirmed
            | SessionHistoryNoticeReason::PromptUnconfirmed
            | SessionHistoryNoticeReason::InboxDeferred
            | SessionHistoryNoticeReason::SudoInboxDeferred => {}
        }
        entries.push(notice(session, "every notice reason").with_notice_reason(reason));
    }
    let mut observed = external_observed_entry(session.id());
    observed.external_observation =
        Some(SessionHistoryExternalObservation::active_prompt_settled());
    entries.push(observed);
    entries
}

fn read_by_v012(
    store: &SessionHistoryStore,
    session: &RuntimeSession,
) -> Vec<v012::SessionHistoryEntry> {
    std::fs::read_to_string(store.path_for_session(session))
        .expect("history file")
        .lines()
        .map(|line| {
            serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("v0.1.2 refuses the Room at {line}: {error}"))
        })
        .collect()
}

#[test]
fn v012_reads_every_value_this_kernel_writes_and_a_restart_gives_it_back() {
    let (config, session, store) = room();
    let entries = every_value(&session);
    store
        .append_many(&session, &entries)
        .expect("history should append");

    let old = read_by_v012(&store, &session);
    assert_eq!(old.len(), entries.len());
    for (old, new) in old.iter().zip(&entries) {
        assert_eq!(
            (&old.text, old.timestamp_ms, &old.merge_key),
            (&new.text, new.timestamp_ms, &new.merge_key)
        );
        assert_eq!(
            old.notice_reason,
            (new.notice_reason == Some(SessionHistoryNoticeReason::AgentDeadlineReached))
                .then_some(v012::SessionHistoryNoticeReason::AgentDeadlineReached)
        );
    }

    let restarted = SessionHistoryStore::new(config.session_history_root())
        .expect("history store should initialize");
    assert_eq!(
        restarted.load(&session).expect("history should load"),
        entries
    );
}

#[test]
fn lines_an_earlier_trial_wrote_keep_their_reason() {
    let (_config, session, store) = room();
    let entries: Vec<_> = REASONS
        .into_iter()
        .map(|reason| notice(&session, "from a trial").with_notice_reason(reason))
        .collect();
    // The trial stored the entry as it is, with the reason in `notice_reason`.
    let lines: String = entries
        .iter()
        .map(|entry| serde_json::to_string(entry).expect("entry") + "\n")
        .collect();
    assert!(lines.contains(r#""notice_reason":"steer_unconfirmed""#));
    std::fs::write(store.path_for_session(&session), lines).expect("trial history");

    assert_eq!(store.load(&session).expect("history should load"), entries);
}

#[test]
fn a_reason_from_a_later_kernel_does_not_hide_the_room() {
    let (_config, session, store) = room();
    let entry = notice(&session, "from a later kernel");
    let mut line = serde_json::to_value(&entry).expect("entry");
    line["later_notice_reason"] = "not_known_yet".into();
    std::fs::write(store.path_for_session(&session), format!("{line}\n")).expect("history");

    assert_eq!(
        store.load(&session).expect("history should load"),
        vec![entry]
    );
}

#[test]
fn a_merge_key_still_replaces_the_line_with_a_new_reason() {
    let (config, session, store) = room();
    let mut first = notice(&session, "not confirmed yet")
        .with_notice_reason(SessionHistoryNoticeReason::SteerUnconfirmed);
    first.merge_key = Some("notice:1".into());
    let other = notice(&session, "another notice");
    store
        .append_many(&session, &[first.clone(), other.clone()])
        .expect("history should append");

    // A restarted store finds the key in the file, not in memory.
    let restarted = SessionHistoryStore::new(config.session_history_root())
        .expect("history store should initialize");
    let mut second = first.with_notice_reason(SessionHistoryNoticeReason::PromptUnconfirmed);
    second.text = "still not confirmed".into();
    assert!(restarted
        .replace_by_merge_key(&session, "notice:1", &second)
        .expect("history replacement should append"));

    assert_eq!(
        restarted.load(&session).expect("history should load"),
        vec![second.clone(), other]
    );
    let old = read_by_v012(&restarted, &session);
    assert_eq!(old.len(), 3);
    assert_eq!(old[2].merge_key.as_deref(), Some("notice:1"));
    assert_eq!(old[2].text, second.text);
}

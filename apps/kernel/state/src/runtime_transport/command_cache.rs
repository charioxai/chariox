// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{self, BufRead, BufWriter, Write};
use std::path::PathBuf;
#[cfg(any(test, feature = "test-support"))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{value::RawValue, Value};
use tokio::sync::{oneshot, Mutex};

use crate::local::LocalDaemonRequest;
use crate::runtime::command::KernelCommand;
use crate::transport::kernel_protocol::{KernelOutgoingFrame, KernelTransportError};

pub mod at_most_once;
pub use at_most_once::ReceiptStatus;
pub mod receipt_retention;
pub use at_most_once::{
    at_most_once_corruption_error, is_receipt_capacity_error, is_receipt_expired_error,
    AtMostOnceCorruptionError,
};
use receipt_retention::ReceiptRetention;

pub const COMMAND_RESULT_CACHE_LIMIT: usize = 512;
const RETRY_ANSWER_INTERVAL_MS: u64 = 10_000;
const COMMAND_RESULT_CACHE_MAX_MEMORY_BYTES: u64 = 128 * 1024 * 1024;
const COMMAND_RESULT_CACHE_MAX_BYTES: u64 = 50 * 1024 * 1024;
/// Bound the sum of kept at-most-once receipt payloads so 4096 live receipts up to
/// 256 KiB each stay well below the 50 MiB compaction threshold and 100 MiB load limit.
const AT_MOST_ONCE_MAX_TOTAL_PAYLOAD_BYTES: u64 = 32 * 1024 * 1024;
const COMMAND_RESULT_CACHE_MAX_AGE_MS: u64 = 24 * 60 * 60 * 1_000;
/// App receipts reuse the existing durable command receipt retention window.
pub const APP_RECEIPT_RETENTION_MS: u64 = COMMAND_RESULT_CACHE_MAX_AGE_MS;
// Legacy at-most-once readers reject this record and therefore fail closed.
const RECEIPT_EXPIRY_FENCE: &str = "chariox.app-receipts.requires-protocol-416";
const COMMAND_RESULT_COMPACTION_SKIP_LIMIT: u64 = 1_024;
const COMMAND_RESULT_COMPACTION_FILE_GROWTH_MULTIPLIER: u64 = 2;
const COMMAND_RESULT_CACHE_MAX_PERSISTED_RECORD_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CommandResultRetentionPolicy {
    max_entries: usize,
    max_memory_bytes: u64,
    max_total_bytes: Option<u64>,
    max_age_ms: Option<u64>,
    /// How long a settled at-most-once receipt is kept before its payload may be evicted;
    /// the identity stays fenced for good.
    receipt_window_ms: u64,
    at_most_once: bool,
}

impl CommandResultRetentionPolicy {
    fn memory() -> Self {
        Self {
            max_entries: COMMAND_RESULT_CACHE_LIMIT,
            max_memory_bytes: COMMAND_RESULT_CACHE_MAX_MEMORY_BYTES,
            max_total_bytes: None,
            max_age_ms: None,
            receipt_window_ms: APP_RECEIPT_RETENTION_MS,
            at_most_once: false,
        }
    }

    fn persistent() -> Self {
        Self {
            max_entries: COMMAND_RESULT_CACHE_LIMIT,
            max_memory_bytes: COMMAND_RESULT_CACHE_MAX_MEMORY_BYTES,
            max_total_bytes: Some(COMMAND_RESULT_CACHE_MAX_BYTES),
            max_age_ms: Some(COMMAND_RESULT_CACHE_MAX_AGE_MS),
            receipt_window_ms: APP_RECEIPT_RETENTION_MS,
            at_most_once: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedCommandResult {
    response: Option<Arc<RawValue>>,
    pub error: Option<KernelTransportError>,
    #[serde(default)]
    completed_at_ms: u64,
    fingerprint: CommandFingerprint,
}

impl CachedCommandResult {
    pub fn response_value(&self) -> Box<Option<Value>> {
        Box::new(self.response.as_ref().map(|response| {
            let mut deserializer = serde_json::Deserializer::from_str(response.get());
            // Responses are already validated Values; generated trees may exceed
            // the parser's default input nesting limit.
            deserializer.disable_recursion_limit();
            Value::deserialize(&mut deserializer).expect("cached response is valid JSON")
        }))
    }
}

impl CachedCommandResult {
    /// What was said on a call or written in a text message goes into no receipt on disk. True when something was
    /// taken out.
    fn drop_private_words(&mut self) -> bool {
        match self.fingerprint.command_type.as_str() {
            "call" => self.drop_call_words(),
            kind if answers_with_messages(kind) => self.drop_messages(),
            _ => false,
        }
    }

    /// Row 1968: only that the request ran is kept. The notices the Inbox answers with hold the text of a message or
    /// the summary of a call.
    fn drop_messages(&mut self) -> bool {
        let Some(mut response) = *self.response_value() else {
            return false;
        };
        // The gateway ledger keeps the answer under `ok`.
        let answer = if response.get("ok").is_some() {
            &mut response["ok"]
        } else {
            &mut response
        };
        if !["Messages", "PersonInbox", "InboxCards"]
            .iter()
            .any(|kind| answer.get(kind).is_some())
        {
            return false;
        }
        *answer = crate::runtime::kernel_gateway::ledger::completed_without_details(answer);
        self.response = serialized_response(&Some(response));
        true
    }

    /// Row 1936: a receipt on disk says that a call request ran and which call it was, never what was said on the
    /// call. True when something was taken out.
    fn drop_call_words(&mut self) -> bool {
        let Some(mut response) = *self.response_value() else {
            return false;
        };
        // The gateway ledger keeps the answer under `ok`.
        let answer = if response.get("ok").is_some() {
            &mut response["ok"]
        } else {
            &mut response
        };
        let Some(stored) = answer.pointer_mut("/Call/result") else {
            return false;
        };
        match serde_json::from_value::<crate::local::CallResult>(stored.clone()) {
            Ok(mut result) => {
                let before = result.clone();
                crate::runtime::state::call_texts::redact_call_words_for_receipt(&mut result);
                if result == before {
                    return false;
                }
                *stored = serde_json::to_value(result).expect("a call result is JSON");
            }
            // Another kernel version wrote it: only that the request ran is kept.
            Err(_) => {
                *answer = crate::runtime::kernel_gateway::ledger::completed_without_details(answer)
            }
        }
        self.response = serialized_response(&Some(response));
        true
    }
}

fn serialized_response(response: &Option<Value>) -> Option<Arc<RawValue>> {
    response
        .as_ref()
        .map(|value| Arc::from(serde_json::value::to_raw_value(value).expect("response is JSON")))
}

#[derive(Debug)]
enum CommandResultEntry {
    Pending {
        fingerprint: CommandFingerprint,
        accepted_at_ms: u64,
        waiters: Vec<oneshot::Sender<CachedCommandResult>>,
    },
    Completed(CachedCommandResult),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandFingerprint {
    command_type: String,
    source: String,
    session_id: Option<String>,
    attachment_id: Option<String>,
    request_hash: u64,
    // MD-N3 / MP-11: browser/note receipts belong to the authenticated terminal identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    browser_caller: Option<crate::runtime::command::KernelCaller>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    browser_protection_revision: Option<u64>,
    // Receipt reads have no request bytes to prove who originally sent this command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gateway_grant: Option<String>,
}

impl CommandFingerprint {
    pub(crate) fn command_type(&self) -> &str {
        &self.command_type
    }

    pub fn with_browser_protection_revision(mut self, revision: Option<u64>) -> Self {
        self.browser_protection_revision = revision;
        self
    }
    pub fn from_command_and_request(command: &KernelCommand, request: &LocalDaemonRequest) -> Self {
        let request_bytes = receipt_request_bytes(command, request);
        Self {
            command_type: command.command_type.clone(),
            source: serde_json::to_string(&command.source)
                .unwrap_or_else(|_| "unknown".to_string()),
            session_id: command.session_id.clone(),
            attachment_id: crate::runtime::command::receipt_attachment_id(command),
            request_hash: stable_hash64(&request_bytes),
            browser_caller: matches!(
                request,
                LocalDaemonRequest::KernelBrowser(_)
                    | LocalDaemonRequest::Notes(_)
                    | LocalDaemonRequest::Dictation(_)
                    | LocalDaemonRequest::Call(_)
                    | LocalDaemonRequest::Messages(_)
                    | LocalDaemonRequest::PersonContacts(_)
                    | LocalDaemonRequest::Voice(_)
                    | LocalDaemonRequest::VoiceConversation(_)
            )
            .then(|| command.caller.clone()),
            browser_protection_revision: None,
            gateway_grant: None,
        }
    }
}

fn receipt_request_bytes(command: &KernelCommand, request: &LocalDaemonRequest) -> Vec<u8> {
    // A fingerprint is written to disk, and the hash of a four-digit SIM PIN gives the PIN to
    // whoever reads it, as the hash of a contact gives a phone number. These requests are told
    // apart by their payload, which holds neither a typed secret nor a contact.
    if matches!(
        request,
        LocalDaemonRequest::Device(_)
            | LocalDaemonRequest::Messages(_)
            | LocalDaemonRequest::PersonContacts(_)
    ) {
        return serde_json::to_vec(&command.payload).expect("command payload serializes");
    }
    if matches!(request, LocalDaemonRequest::SteerActivePrompt(_)) {
        let payload = serde_json::to_value(request).expect("request serializes");
        return serde_json::to_vec(&crate::runtime::command::receipt_payload(&payload))
            .expect("receipt payload serializes");
    }
    serde_json::to_vec(request).expect("request serializes")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandConflictDetail {
    pub prior_command_type: String,
    pub prior_at_ms: u64,
    pub in_flight: bool,
}

impl CommandConflictDetail {
    pub fn from_completed(cached: &CachedCommandResult) -> Self {
        Self {
            prior_command_type: cached.fingerprint.command_type.clone(),
            prior_at_ms: cached.completed_at_ms,
            in_flight: false,
        }
    }

    pub fn from_pending(fingerprint: &CommandFingerprint, accepted_at_ms: u64) -> Self {
        Self {
            prior_command_type: fingerprint.command_type.clone(),
            prior_at_ms: accepted_at_ms,
            in_flight: true,
        }
    }

    pub fn format_message(&self, command_id: &str) -> String {
        let kind = if self.prior_command_type.is_empty() {
            "unknown"
        } else {
            self.prior_command_type.as_str()
        };
        let phase = if self.in_flight {
            "started"
        } else {
            "recorded"
        };
        match format_conflict_timestamp_utc(self.prior_at_ms) {
            Some(timestamp) => format!(
                "command_id `{command_id}` was already used by `{kind}` ({phase} at {timestamp}); retry with a fresh unique command_id"
            ),
            None => format!(
                "command_id `{command_id}` was already used by `{kind}` ({phase}); retry with a fresh unique command_id"
            ),
        }
    }
}

fn format_conflict_timestamp_utc(unix_ms: u64) -> Option<String> {
    if unix_ms == 0 {
        return None;
    }
    let millis = i64::try_from(unix_ms).ok()?;
    let dt = chrono::DateTime::from_timestamp_millis(millis)?;
    Some(dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

pub enum CommandReservation {
    Dispatch,
    Wait(oneshot::Receiver<CachedCommandResult>),
    Conflict(CommandConflictDetail),
}

pub fn request_is_cacheable(request: &LocalDaemonRequest) -> bool {
    // A read is answered again on replay; keeping its result only holds memory.
    // File contents and heartbeats are reads too, so they never enter the cache.
    if crate::runtime::kernel_gateway::ledger::is_repeatable(request)
        || crate::runtime::kernel_gateway::ledger::reads_calls(request)
    {
        return false;
    }
    // Exec byte pages and stdin acknowledgements are owned by the bounded
    // stream, not this transport cache. Every operation that starts, releases,
    // or places a command or job needs a receipt so a retry never runs it twice.
    if matches!(request, LocalDaemonRequest::RunCommand(command)
    if !matches!(
        command.operation,
        crate::local::RunCommandOperation::ExecOpen { .. }
            | crate::local::RunCommandOperation::ExecOpenJob { .. }
            | crate::local::RunCommandOperation::ExecStartNow { .. }
            | crate::local::RunCommandOperation::ExecPlace { .. }
            | crate::local::RunCommandOperation::JobRun { .. }
    )) {
        return false;
    }
    if crate::runtime::state::is_outside_event_request(request) {
        return false;
    }
    if matches!(request, LocalDaemonRequest::GetSliceDisplayEndpoint(request) if request.shared_display.is_some())
    {
        return false;
    }
    if matches!(
        request,
        LocalDaemonRequest::CaptureVisibleRegion(_)
            | LocalDaemonRequest::KernelBrowser(crate::local::KernelBrowserRequest {
                command: crate::local::KernelBrowserCommand::DisplayNext { .. }
                    | crate::local::KernelBrowserCommand::DisplaySuspend { .. }
                    | crate::local::KernelBrowserCommand::DisplayResume { .. }
                    | crate::local::KernelBrowserCommand::DisplayPark { .. }
                    | crate::local::KernelBrowserCommand::DisplayFilm { .. }
                    | crate::local::KernelBrowserCommand::DisplayFocus { .. }
                    | crate::local::KernelBrowserCommand::DisplayAck { .. }
                    | crate::local::KernelBrowserCommand::DownloadsWait { .. }
                    | crate::local::KernelBrowserCommand::MirrorNext { .. }
            })
    ) {
        return false;
    }
    // App requests and browser-import consent must reach owner authorization and
    // current durable state. Their own owner-scoped ledgers deduplicate retries;
    // this older transport fingerprint does not carry the caller, and cached
    // results could outlive live authority. Other commands retain in-memory
    // deduplication; disk exclusions are separate. An excluded request with no
    // ledger that a replay would run again must be on the kernel client's
    // KERNEL_REQUESTS_RUN_AGAIN_ON_REPLAY (packages/kernel-client/src/ipc.ts),
    // which never resends it once written; the tests hold the two lists equal.
    !matches!(
        request,
        LocalDaemonRequest::RequestKernelSudo(_)
            // Owner inputs and revealed values stay out of transport receipts.
            // Each operation must also recheck current owner/unlock authority.
            | LocalDaemonRequest::OwnerVault(_)
            | LocalDaemonRequest::SetProjectEnvironmentSecret(_)
            | LocalDaemonRequest::RequestVaultSecret(_)
            | LocalDaemonRequest::ExtendKernelSudo(_)
            | LocalDaemonRequest::RenewKernelSudoRequester(_)
            // The result carries a relay token that joins a terminal; it is
            // never kept in this cache, on disk or in memory.
            | LocalDaemonRequest::CreateTerminalPairingLink(_)
            // MP-11 A07: physical owner input carrying a value is never
            // fingerprinted, cached or replayed.
            | LocalDaemonRequest::RespondToHandoff(_)
            | LocalDaemonRequest::RequestKernelAccess(_)
            | LocalDaemonRequest::GetKernelAccessStatus(_)
            | LocalDaemonRequest::CoverKernelAccessProcess(_)
            | LocalDaemonRequest::CoverKernelAccessJob(_)
            | LocalDaemonRequest::RevokeKernelAccessGrant(_)
            | LocalDaemonRequest::BeginAppPublisherEnrollment(_)
            | LocalDaemonRequest::CancelAppPublisherEnrollment(_)
            | LocalDaemonRequest::BeginAppInstall(_)
            | LocalDaemonRequest::BeginAppUpdate(_)
            | LocalDaemonRequest::CancelAppInstallOperation(_)
            | LocalDaemonRequest::BeginAppPackageUpload(_)
            | LocalDaemonRequest::PutAppPackageUploadChunk(_)
            | LocalDaemonRequest::AbortAppPackageUpload(_)
            | LocalDaemonRequest::ControlAppWorker(_)
            | LocalDaemonRequest::RestoreAppDataSnapshot(_)
            | LocalDaemonRequest::ConfigureAppAutomation(_)
            | LocalDaemonRequest::DisableAppAutomation(_)
            | LocalDaemonRequest::OpenUserAppView(_)
            | LocalDaemonRequest::ClientAppView(_)
            | LocalDaemonRequest::CloseUserAppView(_)
            | LocalDaemonRequest::CallUserAppView(_)
            | LocalDaemonRequest::SubscribeUserAppViews(_)
            | LocalDaemonRequest::AppViewPrepareReady(_)
            | LocalDaemonRequest::GetAppViewOperation(_)
            | LocalDaemonRequest::AnswerUserDomainInteraction(_)
            | LocalDaemonRequest::InspectAppView(_)
            | LocalDaemonRequest::InspectAppConfirmationInput(_)
            | LocalDaemonRequest::StartAppOAuth(_)
            | LocalDaemonRequest::GetAppOAuthStatus(_)
            | LocalDaemonRequest::CancelAppOAuth(_)
            | LocalDaemonRequest::SetAppViewPanel(_)
            | LocalDaemonRequest::UninstallApp(_)
            | LocalDaemonRequest::CreateAppInboxRoute(_)
            | LocalDaemonRequest::RemoveAppInboxRoute(_)
            | LocalDaemonRequest::SetAppInboxRoutePaused(_)
            | LocalDaemonRequest::PauseAppAutomation(_)
            | LocalDaemonRequest::TestAppInboxRoute(_)
            | LocalDaemonRequest::GrantAppConnection(_)
            | LocalDaemonRequest::PreviewDeploymentApps(_)
            | LocalDaemonRequest::PrepareDeploymentApps(_)
            | LocalDaemonRequest::RevokeAppConnection(_)
            | LocalDaemonRequest::GrantAppAccount(_)
            | LocalDaemonRequest::RevokeAppAccount(_)
            | LocalDaemonRequest::SetAppAgentRule(_)
            | LocalDaemonRequest::RevokeAppAgentPermission(_)
            | LocalDaemonRequest::SetAppAgentPermission(_)
            | LocalDaemonRequest::GrantAppFile(_)
            | LocalDaemonRequest::OpenAppExternalFiles(_)
            | LocalDaemonRequest::SaveAppFileExport(_)
            | LocalDaemonRequest::RevokeAppFileGrants(_)
            | LocalDaemonRequest::GrantAppFolder(_)
            | LocalDaemonRequest::DeclineAppFolderRequest(_)
            | LocalDaemonRequest::RevokeAppFolderGrant(_)
            | LocalDaemonRequest::AcceptAppHostAction(_)
            | LocalDaemonRequest::PrepareBrowserImport(_)
            | LocalDaemonRequest::ApproveBrowserImport(_)
            | LocalDaemonRequest::ClaimBrowserImportSource(_)
            | LocalDaemonRequest::AuthorizeBrowserImportSource(_)
            | LocalDaemonRequest::CancelBrowserImport(_)
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistentCommandResult {
    command_id: String,
    #[serde(default)]
    completed_at_ms: u64,
    result: CachedCommandResult,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LostCommandResult {
    command_id: String,
    #[serde(default)]
    completed_at_ms: u64,
    result_lost: bool,
}

#[derive(Debug)]
struct PersistentCommandResultWithBytes {
    entry: PersistentCommandResult,
    jsonl_bytes: u64,
}

#[derive(Debug, Default)]
struct LoadedPersistentCommandResults {
    entries: Vec<PersistentCommandResultWithBytes>,
    lost_command_ids: BTreeMap<String, u64>,
    compact_after_load: bool,
    damaged: bool,
}

#[derive(Debug)]
struct CommandResultPersistence {
    path: PathBuf,
    io_lock: Mutex<()>,
    skipped_compactions: AtomicU64,
    max_file_bytes_before_compaction: Option<u64>,
}

#[derive(Debug, Default)]
struct CommandResultMemoryAccounting {
    by_command_id: BTreeMap<String, u64>,
    total_estimated_bytes: u64,
}

#[derive(Debug)]
pub struct CommandResultCache {
    results: Mutex<BTreeMap<String, CommandResultEntry>>,
    lost_results: Mutex<BTreeMap<String, u64>>,
    order: Mutex<VecDeque<String>>,
    memory_accounting: Mutex<CommandResultMemoryAccounting>,
    retention: CommandResultRetentionPolicy,
    receipt_retention: Mutex<ReceiptRetention>,
    persistence: Option<CommandResultPersistence>,
    /// When each retried command id was last answered with its full result.
    retried_answers: std::sync::Mutex<BTreeMap<String, tokio::time::Instant>>,
    retry_answer_interval_ms: AtomicU64,
    #[cfg(any(test, feature = "test-support"))]
    fail_settlement_sync: AtomicBool,
    #[cfg(any(test, feature = "test-support"))]
    dispatch_pause: Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
}

impl Default for CommandResultCache {
    fn default() -> Self {
        Self {
            results: Mutex::new(BTreeMap::new()),
            lost_results: Mutex::new(BTreeMap::new()),
            order: Mutex::new(VecDeque::new()),
            memory_accounting: Mutex::new(CommandResultMemoryAccounting::default()),
            retention: CommandResultRetentionPolicy::memory(),
            receipt_retention: Mutex::new(ReceiptRetention::default()),
            retried_answers: std::sync::Mutex::default(),
            retry_answer_interval_ms: AtomicU64::new(RETRY_ANSWER_INTERVAL_MS),
            persistence: None,
            #[cfg(any(test, feature = "test-support"))]
            fail_settlement_sync: AtomicBool::new(false),
            #[cfg(any(test, feature = "test-support"))]
            dispatch_pause: Mutex::new(None),
        }
    }
}

impl CommandResultCache {
    #[cfg(any(test, feature = "test-support"))]
    pub async fn pause_next_dispatch_for_test(
        &self,
    ) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, reserved) = oneshot::channel();
        let (release, resume) = oneshot::channel();
        *self.dispatch_pause.lock().await = Some((entered, resume));
        (reserved, release)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn await_dispatch_for_test(&self) {
        let pause = self.dispatch_pause.lock().await.take();
        if let Some((entered, resume)) = pause {
            let _ = entered.send(());
            let _ = resume.await;
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_retry_answer_interval_for_test(&self, interval: std::time::Duration) {
        self.retry_answer_interval_ms.store(
            u64::try_from(interval.as_millis()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }

    pub fn new_with_persistent_path(path: impl Into<PathBuf>) -> io::Result<Self> {
        Self::new_with_persistent_path_and_retention(
            path,
            CommandResultRetentionPolicy::persistent(),
        )
    }

    /// Keep 512 owner-scoped identities; only old completed receipts can be evicted.
    /// Durable identity markers always refuse an evicted replay.
    pub fn new_at_most_once(path: impl Into<PathBuf>) -> io::Result<Self> {
        Self::new_with_persistent_path_and_retention(
            path,
            CommandResultRetentionPolicy {
                at_most_once: true,
                max_age_ms: None,
                ..CommandResultRetentionPolicy::persistent()
            },
        )
    }

    /// An at-most-once journal for callers whose retries come soon after the request: a
    /// settled receipt can be evicted `receipt_window_ms` later (a replay of its command
    /// id is still refused, never run again), and `max_entries` receipts fit before then.
    pub fn new_at_most_once_expiring(
        path: impl Into<PathBuf>,
        receipt_window_ms: u64,
        max_entries: usize,
    ) -> io::Result<Self> {
        Self::new_with_persistent_path_and_retention(
            path,
            CommandResultRetentionPolicy {
                at_most_once: true,
                max_age_ms: None,
                receipt_window_ms,
                max_entries,
                ..CommandResultRetentionPolicy::persistent()
            },
        )
    }

    fn new_with_persistent_path_and_retention(
        path: impl Into<PathBuf>,
        retention: CommandResultRetentionPolicy,
    ) -> io::Result<Self> {
        Self::new_with_retention_loader(path, retention, ReceiptRetention::load)
    }

    fn new_with_retention_loader(
        path: impl Into<PathBuf>,
        retention: CommandResultRetentionPolicy,
        load: impl FnOnce(&std::path::Path) -> io::Result<ReceiptRetention>,
    ) -> io::Result<Self> {
        let path = path.into();
        let mut cache = Self {
            results: Mutex::new(BTreeMap::new()),
            lost_results: Mutex::new(BTreeMap::new()),
            order: Mutex::new(VecDeque::new()),
            memory_accounting: Mutex::new(CommandResultMemoryAccounting::default()),
            retention,
            receipt_retention: Mutex::new(ReceiptRetention::default()),
            retried_answers: std::sync::Mutex::default(),
            retry_answer_interval_ms: AtomicU64::new(RETRY_ANSWER_INTERVAL_MS),
            #[cfg(any(test, feature = "test-support"))]
            fail_settlement_sync: AtomicBool::new(false),
            #[cfg(any(test, feature = "test-support"))]
            dispatch_pause: Mutex::new(None),
            persistence: Some(CommandResultPersistence {
                path: path.clone(),
                io_lock: Mutex::new(()),
                skipped_compactions: AtomicU64::new(0),
                max_file_bytes_before_compaction: retention.max_total_bytes.map(|bytes| {
                    if retention.at_most_once {
                        bytes
                    } else {
                        bytes.saturating_mul(COMMAND_RESULT_COMPACTION_FILE_GROWTH_MULTIPLIER)
                    }
                }),
            }),
        };
        let expired = if retention.at_most_once {
            load(&path)?
        } else {
            ReceiptRetention::default()
        };
        let mut retained = match read_persistent_results(&path, retention) {
            Ok(retained) => retained,
            Err(error) if !retention.at_most_once => {
                let kept_beside = keep_damaged_file_beside(&path);
                crate::logging::warn_with_fields(
                    "daemon.runtime_transport",
                    "The saved command result cache could not be read; kept the old file beside it and started with an empty command result cache.",
                    serde_json::json!({
                        "path": path.display().to_string(),
                        "kept_beside": kept_beside.as_ref().map(|p| p.display().to_string()),
                        "error": error.to_string(),
                    }),
                );
                return Ok(cache);
            }
            Err(error) => return Err(error),
        };
        if !retention.at_most_once && retained.damaged {
            let kept_beside = keep_damaged_file_beside(&path);
            crate::logging::warn_with_fields(
                "daemon.runtime_transport",
                "The saved command result cache was damaged; kept the old file beside it, restored the readable entries, and fenced damaged command IDs so earlier commands will not run twice.",
                serde_json::json!({
                    "path": path.display().to_string(),
                    "kept_beside": kept_beside.as_ref().map(|p| p.display().to_string()),
                    "restored_entries": retained.entries.len(),
                    "fenced_command_ids": retained.lost_command_ids.len(),
                }),
            );
        } else if let Err(error) = restrict_to_owner(&path) {
            if retention.at_most_once {
                return Err(error);
            }
            crate::logging::warn_with_fields(
                "daemon.runtime_transport",
                "Could not update permissions on the saved command result cache; kept the file and continued starting.",
                serde_json::json!({
                    "path": path.display().to_string(),
                    "error": error.to_string(),
                }),
            );
        }
        let count = retained.entries.len();
        retained
            .entries
            .retain(|entry| !expired.contains(&entry.entry.command_id));
        retained.compact_after_load |= retained.entries.len() != count;
        // Up to v0.1.0 the receipts also kept what was said on a call or written in a message: the file is written
        // anew without it.
        for entry in &mut retained.entries {
            retained.compact_after_load |= entry.entry.result.drop_private_words();
        }
        cache.receipt_retention = Mutex::new(expired);
        if retained.compact_after_load {
            let entries = retained
                .entries
                .iter()
                .map(|entry| entry.entry.clone())
                .collect::<Vec<_>>();
            let rewrite =
                rewrite_persistent_results_with_lost(&path, &entries, &retained.lost_command_ids);
            if let Err(error) = rewrite {
                if retention.at_most_once {
                    return Err(error);
                }
                crate::logging::warn_with_fields(
                    "daemon.runtime_transport",
                    "Could not write the repaired command result cache; kept the existing file and continued with the restored entries in memory.",
                    serde_json::json!({
                        "path": path.display().to_string(),
                        "error": error.to_string(),
                    }),
                );
            }
        }
        let mut results = BTreeMap::new();
        let mut order = VecDeque::new();
        let mut memory_accounting = CommandResultMemoryAccounting::default();
        for retained in retained.entries {
            let entry = retained.entry;
            let entry_bytes = cached_command_result_memory_bytes(&entry.command_id, &entry.result);
            memory_accounting.total_estimated_bytes = memory_accounting
                .total_estimated_bytes
                .saturating_add(entry_bytes);
            memory_accounting
                .by_command_id
                .insert(entry.command_id.clone(), entry_bytes);
            order.push_back(entry.command_id.clone());
            results.insert(
                entry.command_id,
                CommandResultEntry::Completed(entry.result),
            );
        }
        cache.results = Mutex::new(results);
        cache.lost_results = Mutex::new(retained.lost_command_ids);
        cache.order = Mutex::new(order);
        cache.memory_accounting = Mutex::new(memory_accounting);
        Ok(cache)
    }

    /// Whether a retry of `command_id` may be answered with the full result now: once per
    /// ten seconds. A caller that retries faster than it reads would otherwise
    /// receive the same large answer again and again.
    pub fn may_answer_retry(&self, command_id: &str) -> bool {
        let now = tokio::time::Instant::now();
        let mut answered = self
            .retried_answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let interval =
            std::time::Duration::from_millis(self.retry_answer_interval_ms.load(Ordering::Relaxed));
        answered.retain(|_, at| now.duration_since(*at) < interval);
        if answered.contains_key(command_id) {
            return false;
        }
        answered.insert(command_id.to_string(), now);
        true
    }

    pub async fn reserve(
        &self,
        command_id: &str,
        fingerprint: &CommandFingerprint,
    ) -> CommandReservation {
        let mut results = self.results.lock().await;
        match results.get_mut(command_id) {
            Some(CommandResultEntry::Completed(cached)) => {
                if cached.fingerprint == *fingerprint {
                    let (tx, rx) = oneshot::channel();
                    let _ = tx.send(cached.clone());
                    CommandReservation::Wait(rx)
                } else {
                    CommandReservation::Conflict(CommandConflictDetail::from_completed(cached))
                }
            }
            Some(CommandResultEntry::Pending {
                fingerprint: existing,
                accepted_at_ms,
                waiters,
            }) => {
                if existing == fingerprint {
                    let (tx, rx) = oneshot::channel();
                    waiters.push(tx);
                    CommandReservation::Wait(rx)
                } else {
                    CommandReservation::Conflict(CommandConflictDetail::from_pending(
                        existing,
                        *accepted_at_ms,
                    ))
                }
            }
            None => {
                if let Some(&lost_at_ms) = self.lost_results.lock().await.get(command_id) {
                    let (tx, rx) = oneshot::channel();
                    let _ = tx.send(CachedCommandResult {
                        response: None,
                        error: Some(KernelTransportError {
                            code: "command_result_lost".to_string(),
                            message: "The saved result for this earlier command was lost when the command cache was damaged; check whether it already ran before sending a new command.".to_string(),
                            retryable: false,
                        }),
                        completed_at_ms: lost_at_ms,
                        fingerprint: fingerprint.clone(),
                    });
                    return CommandReservation::Wait(rx);
                }
                results.insert(
                    command_id.to_string(),
                    CommandResultEntry::Pending {
                        fingerprint: fingerprint.clone(),
                        accepted_at_ms: crate::session::unix_epoch_ms(),
                        waiters: Vec::new(),
                    },
                );
                CommandReservation::Dispatch
            }
        }
    }

    /// A reserved command that was cancelled before it began: nothing ran, so nothing is kept. A later attempt with the
    /// same id dispatches afresh; one that waited on this reservation is told the result is unavailable and retries.
    pub async fn release_unstarted(&self, command_id: &str) {
        let mut results = self.results.lock().await;
        if matches!(
            results.get(command_id),
            Some(CommandResultEntry::Pending { .. })
        ) {
            results.remove(command_id);
        }
    }

    pub async fn complete(
        &self,
        command_id: String,
        fingerprint: CommandFingerprint,
        frame: &KernelOutgoingFrame,
    ) {
        let KernelOutgoingFrame::Response {
            response, error, ..
        } = frame
        else {
            return;
        };
        let cached = CachedCommandResult {
            fingerprint,
            completed_at_ms: crate::session::unix_epoch_ms(),
            response: serialized_response(response),
            error: error.clone(),
        };
        self.publish_completed_result(&command_id, &cached).await;
        self.record_completed_order(command_id, cached).await;
    }

    async fn publish_completed_result(&self, command_id: &str, cached: &CachedCommandResult) {
        let waiters = {
            let mut results = self.results.lock().await;
            match results.insert(
                command_id.to_owned(),
                CommandResultEntry::Completed(cached.clone()),
            ) {
                Some(CommandResultEntry::Pending { waiters, .. }) => waiters,
                _ => Vec::new(),
            }
        };
        for waiter in waiters {
            let _ = waiter.send(cached.clone());
        }
    }

    async fn record_completed_order(&self, command_id: String, cached: CachedCommandResult) {
        // Account serialized response bytes even when the result is excluded from disk.
        // Do not clone and serialize large read-only responses merely to decide that they should
        // not be written. History outlines are intentionally paged and may still be large enough
        // for this work to become visible on every browser refresh.
        let result_jsonl_bytes = should_persist_completed_result(&cached.fingerprint)
            .then(|| PersistentCommandResult {
                command_id: command_id.clone(),
                completed_at_ms: cached.completed_at_ms,
                result: cached.clone(),
            })
            .and_then(|persisted| persistent_result_jsonl_bytes(&persisted).ok());
        let result_memory_bytes = cached_command_result_memory_bytes(&command_id, &cached);
        let persisted_bytes = result_jsonl_bytes
            .filter(|bytes| *bytes <= COMMAND_RESULT_CACHE_MAX_PERSISTED_RECORD_BYTES);
        let should_persist = persisted_bytes.is_some();
        self.apply_retention_to_completed_results(&command_id, result_memory_bytes)
            .await;
        if !should_persist {
            return;
        }
        if let Err(error) = self.persist_completed_result(command_id, cached).await {
            crate::logging::warn_with_fields(
                "daemon.runtime_transport",
                "failed to persist command result cache",
                serde_json::json!({
                    "error": error.to_string(),
                }),
            );
        }
    }

    async fn persist_completed_result(
        &self,
        command_id: String,
        cached: CachedCommandResult,
    ) -> io::Result<()> {
        let Some(persistence) = &self.persistence else {
            return Ok(());
        };
        let persisted = PersistentCommandResult {
            command_id,
            completed_at_ms: cached.completed_at_ms,
            result: cached,
        };
        let next_append_bytes = persistent_result_jsonl_bytes(&persisted).unwrap_or(0);
        if next_append_bytes > COMMAND_RESULT_CACHE_MAX_PERSISTED_RECORD_BYTES {
            return Ok(());
        }
        let compact_snapshot =
            if !self.retention.at_most_once && persistence.should_compact_now(next_append_bytes)? {
                Some((
                    self.persistable_completed_results_snapshot().await,
                    self.lost_results.lock().await.clone(),
                ))
            } else {
                None
            };
        let _guard = persistence.io_lock.lock().await;
        if let Some(parent) = persistence.path.parent() {
            fs::create_dir_all(parent)?;
        }
        if self.retention.at_most_once && persistence.should_compact_now(next_append_bytes)? {
            // Reloading preserves durable reservations for effects still pending.
            let loaded = read_persistent_results(&persistence.path, self.retention)?;
            let entries = loaded
                .entries
                .into_iter()
                .map(|entry| entry.entry)
                .collect::<Vec<_>>();
            rewrite_persistent_results(&persistence.path, &entries)?;
            persistence.skipped_compactions.store(0, Ordering::Release);
        }
        append_persistent_result(&persistence.path, &persisted)?;
        if self.retention.at_most_once {
            #[cfg(any(test, feature = "test-support"))]
            if self.fail_settlement_sync.swap(false, Ordering::SeqCst) {
                return Err(io::Error::other("injected settlement sync failure"));
            }
            fs::OpenOptions::new()
                .write(true)
                .open(&persistence.path)?
                .sync_all()?;
        }
        if let Some((snapshot, lost_snapshot)) = compact_snapshot {
            rewrite_persistent_results_with_lost(&persistence.path, &snapshot, &lost_snapshot)?;
            persistence.skipped_compactions.store(0, Ordering::Release);
        }
        Ok(())
    }

    async fn apply_retention_to_completed_results(
        &self,
        completed_command_id: &str,
        completed_memory_bytes: u64,
    ) {
        let mut order = self.order.lock().await;
        let mut results = self.results.lock().await;
        let mut memory_accounting = self.memory_accounting.lock().await;

        if let Some(existing_index) = order.iter().position(|entry| entry == completed_command_id) {
            order.remove(existing_index);
        }
        order.push_back(completed_command_id.to_string());

        if let Some(previous_bytes) = memory_accounting
            .by_command_id
            .insert(completed_command_id.to_string(), completed_memory_bytes)
        {
            memory_accounting.total_estimated_bytes = memory_accounting
                .total_estimated_bytes
                .saturating_sub(previous_bytes);
        }
        memory_accounting.total_estimated_bytes = memory_accounting
            .total_estimated_bytes
            .saturating_add(completed_memory_bytes);

        let now_ms = crate::session::unix_epoch_ms();

        if self.retention.at_most_once {
            if memory_accounting.total_estimated_bytes > AT_MOST_ONCE_MAX_TOTAL_PAYLOAD_BYTES {
                for command_id in order.iter() {
                    if memory_accounting.total_estimated_bytes
                        <= AT_MOST_ONCE_MAX_TOTAL_PAYLOAD_BYTES
                    {
                        break;
                    }
                    if command_id == completed_command_id {
                        continue;
                    }
                    let Some(CommandResultEntry::Completed(cached)) = results.get_mut(command_id)
                    else {
                        continue;
                    };
                    if compact_at_most_once_cached_result(cached) {
                        let next_bytes = cached_command_result_memory_bytes(command_id, cached);
                        if let Some(previous_bytes) = memory_accounting
                            .by_command_id
                            .insert(command_id.clone(), next_bytes)
                        {
                            memory_accounting.total_estimated_bytes = memory_accounting
                                .total_estimated_bytes
                                .saturating_sub(previous_bytes);
                        }
                        memory_accounting.total_estimated_bytes = memory_accounting
                            .total_estimated_bytes
                            .saturating_add(next_bytes);
                    }
                }
            }
            return;
        }

        if let Some(max_age_ms) = self.retention.max_age_ms {
            while order.front().is_some_and(|command_id| {
                results
                    .get(command_id)
                    .and_then(|entry| match entry {
                        CommandResultEntry::Completed(result) => Some(result.completed_at_ms),
                        CommandResultEntry::Pending { .. } => None,
                    })
                    .is_some_and(|completed_at_ms| {
                        completed_at_ms != 0 && now_ms.saturating_sub(completed_at_ms) > max_age_ms
                    })
            }) {
                remove_oldest_completed_result(&mut order, &mut results, &mut memory_accounting);
            }
        }

        while order.len() > self.retention.max_entries {
            remove_oldest_completed_result(&mut order, &mut results, &mut memory_accounting);
        }

        while memory_accounting.total_estimated_bytes > self.retention.max_memory_bytes {
            if !remove_oldest_completed_result(&mut order, &mut results, &mut memory_accounting) {
                break;
            }
        }
    }

    async fn completed_results_snapshot(&self) -> Vec<PersistentCommandResult> {
        let order = self.order.lock().await;
        let results = self.results.lock().await;
        order
            .iter()
            .filter_map(|command_id| {
                let Some(CommandResultEntry::Completed(result)) = results.get(command_id) else {
                    return None;
                };
                Some(PersistentCommandResult {
                    command_id: command_id.clone(),
                    completed_at_ms: result.completed_at_ms,
                    result: result.clone(),
                })
            })
            .collect()
    }

    async fn persistable_completed_results_snapshot(&self) -> Vec<PersistentCommandResult> {
        let mut entries = self
            .completed_results_snapshot()
            .await
            .into_iter()
            .filter(|entry| should_persist_completed_result(&entry.result.fingerprint))
            .filter_map(|entry| {
                let jsonl_bytes = persistent_result_jsonl_bytes(&entry).ok()?;
                (jsonl_bytes <= COMMAND_RESULT_CACHE_MAX_PERSISTED_RECORD_BYTES)
                    .then_some(PersistentCommandResultWithBytes { entry, jsonl_bytes })
            })
            .collect::<Vec<_>>();
        apply_persistent_retention(&mut entries, self.retention);
        entries.into_iter().map(|entry| entry.entry).collect()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn completed_count(&self) -> usize {
        self.completed_results_snapshot().await.len()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn completed_browser_caller(
        &self,
        command_id: &str,
    ) -> Option<crate::runtime::command::KernelCaller> {
        self.completed_results_snapshot()
            .await
            .into_iter()
            .find(|entry| entry.command_id == command_id)?
            .result
            .fingerprint
            .browser_caller
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn insert_completed_for_test(
        &self,
        command_id: String,
        fingerprint: CommandFingerprint,
        response: Option<Value>,
    ) {
        let cached = CachedCommandResult {
            fingerprint,
            completed_at_ms: crate::session::unix_epoch_ms(),
            response: serialized_response(&response),
            error: None,
        };
        self.results.lock().await.insert(
            command_id.clone(),
            CommandResultEntry::Completed(cached.clone()),
        );
        self.record_completed_order(command_id, cached).await;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fingerprint_for_test(request: &LocalDaemonRequest) -> CommandFingerprint {
        let command = KernelCommand::from_local_request_with_caller(
            "test-command".to_string(),
            crate::runtime::command::KernelCommandSource::LocalCli,
            crate::runtime::command::KernelCaller::for_source(
                &crate::runtime::command::KernelCommandSource::LocalCli,
            ),
            None,
            None,
            request,
        );
        CommandFingerprint::from_command_and_request(&command, request)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fingerprint_from_bytes_for_test(bytes: &[u8]) -> CommandFingerprint {
        CommandFingerprint {
            command_type: "test".to_string(),
            source: "test".to_string(),
            session_id: None,
            attachment_id: None,
            request_hash: stable_hash64(bytes),
            browser_caller: None,
            browser_protection_revision: None,
            gateway_grant: None,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn request_hash_for_test(fingerprint: &CommandFingerprint) -> u64 {
        fingerprint.request_hash
    }

    pub async fn forget_pending(&self, command_id: &str) {
        let mut results = self.results.lock().await;
        if matches!(
            results.get(command_id),
            Some(CommandResultEntry::Pending { .. })
        ) {
            results.remove(command_id);
        }
    }
}

impl CommandResultPersistence {
    fn should_compact_now(&self, next_append_bytes: u64) -> io::Result<bool> {
        let skipped = self.skipped_compactions.fetch_add(1, Ordering::AcqRel) + 1;
        if skipped >= COMMAND_RESULT_COMPACTION_SKIP_LIMIT {
            return Ok(true);
        }
        if let Some(max_file_bytes) = self.max_file_bytes_before_compaction {
            let file_bytes = match fs::metadata(&self.path) {
                Ok(metadata) => metadata.len(),
                Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
                Err(error) => return Err(error),
            };
            return Ok(file_bytes.saturating_add(next_append_bytes) > max_file_bytes);
        }
        Ok(false)
    }
}

fn remove_oldest_completed_result(
    order: &mut VecDeque<String>,
    results: &mut BTreeMap<String, CommandResultEntry>,
    memory_accounting: &mut CommandResultMemoryAccounting,
) -> bool {
    let Some(command_id) = order.pop_front() else {
        return false;
    };
    results.remove(&command_id);
    if let Some(bytes) = memory_accounting.by_command_id.remove(&command_id) {
        memory_accounting.total_estimated_bytes = memory_accounting
            .total_estimated_bytes
            .saturating_sub(bytes);
    }
    true
}

fn cached_command_result_memory_bytes(command_id: &str, result: &CachedCommandResult) -> u64 {
    let mut bytes = std::mem::size_of::<CachedCommandResult>() as u64;
    // The command id is owned once by the result map and once by the completion order.
    bytes = bytes.saturating_add((command_id.len() as u64).saturating_mul(2));
    bytes = bytes
        .saturating_add(result.fingerprint.command_type.capacity() as u64)
        .saturating_add(result.fingerprint.source.capacity() as u64)
        .saturating_add(
            result
                .fingerprint
                .session_id
                .as_ref()
                .map_or(0, |value| value.capacity() as u64),
        )
        .saturating_add(
            result
                .fingerprint
                .attachment_id
                .as_ref()
                .map_or(0, |value| value.capacity() as u64),
        );
    if let Some(error) = &result.error {
        bytes = bytes
            .saturating_add(error.code.capacity() as u64)
            .saturating_add(error.message.capacity() as u64);
    }
    if let Some(response) = &result.response {
        bytes = bytes
            .saturating_add((2 * std::mem::size_of::<usize>()) as u64)
            .saturating_add(response.get().len() as u64);
    }
    bytes
}

fn stable_hash64(bytes: &[u8]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x100000001b3;
    bytes.iter().fold(FNV_OFFSET, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(FNV_PRIME)
    })
}

fn read_persistent_results(
    path: &PathBuf,
    retention: CommandResultRetentionPolicy,
) -> io::Result<LoadedPersistentCommandResults> {
    read_persistent_results_with_receipt_fence(path, retention, true)
}

fn read_persistent_results_with_receipt_fence(
    path: &PathBuf,
    retention: CommandResultRetentionPolicy,
    supports_expiry: bool,
) -> io::Result<LoadedPersistentCommandResults> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(LoadedPersistentCommandResults::default());
        }
        Err(error) => return Err(error),
    };
    if !metadata.is_file() {
        return Err(io::Error::other(
            "command result cache is not a regular file",
        ));
    }
    if let Some(max_total_bytes) = retention.max_total_bytes {
        let max_load_bytes =
            max_total_bytes.saturating_mul(COMMAND_RESULT_COMPACTION_FILE_GROWTH_MULTIPLIER);
        if metadata.len() > max_load_bytes {
            if retention.at_most_once {
                return Err(io::Error::other(
                    "at-most-once receipts exceed the load limit",
                ));
            }
            return Ok(LoadedPersistentCommandResults {
                entries: Vec::new(),
                lost_command_ids: BTreeMap::new(),
                compact_after_load: true,
                damaged: true,
            });
        }
    }

    let file = fs::File::open(path)?;
    let mut reader = io::BufReader::new(file);
    let mut results = BTreeMap::<String, PersistentCommandResultWithBytes>::new();
    let mut lost_command_ids = BTreeMap::<String, u64>::new();
    let mut order = VecDeque::<String>::new();
    let mut compact_after_load = false;
    let mut damaged = false;
    let now_ms = crate::session::unix_epoch_ms();
    let mut raw_line = Vec::new();
    let mut line_start_offset: u64 = 0;
    loop {
        let (bytes_read, exceeded_cap, ended_with_newline) = read_raw_line_bounded(
            &mut reader,
            &mut raw_line,
            COMMAND_RESULT_CACHE_MAX_PERSISTED_RECORD_BYTES,
        )?;
        if bytes_read == 0 {
            break;
        }
        let current_line_offset = line_start_offset;
        line_start_offset = line_start_offset.saturating_add(bytes_read as u64);
        let trimmed_bytes = trim_ascii_line_end(&raw_line);
        if trimmed_bytes.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if exceeded_cap {
            if retention.at_most_once {
                if !ended_with_newline && reader.fill_buf()?.is_empty() {
                    drop(reader);
                    truncate_torn_at_most_once_tail(path, current_line_offset)?;
                    break;
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    AtMostOnceCorruptionError {
                        journal_corrupt: true,
                        expired_corrupt: false,
                    },
                ));
            }
            damaged = true;
            compact_after_load = true;
            if let Some(command_id) = extract_damaged_command_id(trimmed_bytes) {
                if !results.contains_key(&command_id) {
                    lost_command_ids.entry(command_id).or_insert(now_ms);
                }
            }
            continue;
        }
        let Ok(line) = std::str::from_utf8(trimmed_bytes) else {
            if retention.at_most_once {
                if !ended_with_newline && reader.fill_buf()?.is_empty() {
                    drop(reader);
                    truncate_torn_at_most_once_tail(path, current_line_offset)?;
                    break;
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    AtMostOnceCorruptionError {
                        journal_corrupt: true,
                        expired_corrupt: false,
                    },
                ));
            }
            damaged = true;
            compact_after_load = true;
            if let Some(command_id) = extract_damaged_command_id(trimmed_bytes) {
                if !results.contains_key(&command_id) {
                    lost_command_ids.entry(command_id).or_insert(now_ms);
                }
            }
            continue;
        };
        if retention.at_most_once && supports_expiry && line == RECEIPT_EXPIRY_FENCE {
            if !ended_with_newline {
                compact_after_load = true;
            }
            continue;
        }
        let jsonl_bytes = line.len().saturating_add(1) as u64;
        if jsonl_bytes > COMMAND_RESULT_CACHE_MAX_PERSISTED_RECORD_BYTES {
            if retention.at_most_once {
                if !ended_with_newline && reader.fill_buf()?.is_empty() {
                    drop(reader);
                    truncate_torn_at_most_once_tail(path, current_line_offset)?;
                    break;
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    AtMostOnceCorruptionError {
                        journal_corrupt: true,
                        expired_corrupt: false,
                    },
                ));
            }
            damaged = true;
            compact_after_load = true;
            if let Some(command_id) = extract_damaged_command_id(trimmed_bytes) {
                if !results.contains_key(&command_id) {
                    lost_command_ids.entry(command_id).or_insert(now_ms);
                }
            }
            continue;
        }
        let mut entry = match serde_json::from_str::<PersistentCommandResult>(line) {
            Ok(entry) => {
                if retention.at_most_once && !ended_with_newline {
                    compact_after_load = true;
                }
                entry
            }
            Err(_) => {
                if !retention.at_most_once {
                    if let Ok(lost) = serde_json::from_str::<LostCommandResult>(line) {
                        if lost.result_lost && !lost.command_id.is_empty() {
                            if !results.contains_key(&lost.command_id) {
                                lost_command_ids
                                    .entry(lost.command_id)
                                    .or_insert(lost.completed_at_ms);
                            }
                            continue;
                        }
                    }
                }
                if retention.at_most_once {
                    if !ended_with_newline && reader.fill_buf()?.is_empty() {
                        drop(reader);
                        truncate_torn_at_most_once_tail(path, current_line_offset)?;
                        break;
                    }
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        AtMostOnceCorruptionError {
                            journal_corrupt: true,
                            expired_corrupt: false,
                        },
                    ));
                }
                damaged = true;
                compact_after_load = true;
                if let Some(command_id) = extract_damaged_command_id(trimmed_bytes) {
                    if !results.contains_key(&command_id) {
                        lost_command_ids.entry(command_id).or_insert(now_ms);
                    }
                }
                continue;
            }
        };
        // An at-most-once journal keeps a receipt for every request it reserved
        // (the kernel gateway ledger also answers approvals); the exclusion
        // list only trims ordinary result caches.
        if !retention.at_most_once && !should_persist_completed_result(&entry.result.fingerprint) {
            compact_after_load = true;
            continue;
        }
        let mut completed_at_ms = persistent_result_completed_at_ms(&entry);
        if retention.at_most_once {
            if let Some(previous) = results.get(&entry.command_id) {
                let prior = persistent_result_completed_at_ms(&previous.entry);
                // All receipt timestamps must be outside retention, including
                // acceptance preceding a wall-clock regression at settlement.
                completed_at_ms = if prior == 0 || completed_at_ms == 0 {
                    0
                } else {
                    prior.max(completed_at_ms)
                };
            }
        }
        entry.completed_at_ms = completed_at_ms;
        entry.result.completed_at_ms = completed_at_ms;
        lost_command_ids.remove(&entry.command_id);
        if let Some(existing_index) = order
            .iter()
            .position(|command_id| command_id == &entry.command_id)
        {
            order.remove(existing_index);
            compact_after_load = true;
        }
        order.push_back(entry.command_id.clone());
        if results
            .insert(
                entry.command_id.clone(),
                PersistentCommandResultWithBytes { entry, jsonl_bytes },
            )
            .is_some()
        {
            compact_after_load = true;
        }
    }
    if let Some(max_age_ms) = retention.max_age_ms {
        let before_lost = lost_command_ids.len();
        lost_command_ids
            .retain(|_, &mut lost_at| lost_at == 0 || now_ms.saturating_sub(lost_at) <= max_age_ms);
        compact_after_load |= lost_command_ids.len() != before_lost;
    }
    let mut entries = order
        .into_iter()
        .filter_map(|command_id| results.remove(&command_id))
        .collect::<Vec<_>>();
    compact_after_load |= apply_persistent_retention(&mut entries, retention);
    Ok(LoadedPersistentCommandResults {
        entries,
        lost_command_ids,
        compact_after_load,
        damaged,
    })
}

fn apply_persistent_retention(
    entries: &mut Vec<PersistentCommandResultWithBytes>,
    retention: CommandResultRetentionPolicy,
) -> bool {
    if retention.at_most_once {
        return compact_at_most_once_entries_to_budget(
            entries,
            AT_MOST_ONCE_MAX_TOTAL_PAYLOAD_BYTES,
        );
    }
    let original_len = entries.len();
    let now_ms = crate::session::unix_epoch_ms();
    if let Some(max_age_ms) = retention.max_age_ms {
        entries.retain(|entry| {
            let completed_at_ms = persistent_result_completed_at_ms(&entry.entry);
            completed_at_ms == 0 || now_ms.saturating_sub(completed_at_ms) <= max_age_ms
        });
    }
    let mut compacted = entries.len() != original_len;
    if entries.len() > retention.max_entries {
        let drop_count = entries.len().saturating_sub(retention.max_entries);
        entries.drain(0..drop_count);
        compacted = true;
    }
    if let Some(max_total_bytes) = retention.max_total_bytes {
        let mut total_bytes = entries.iter().fold(0_u64, |total, entry| {
            total.saturating_add(entry.jsonl_bytes)
        });
        while total_bytes > max_total_bytes {
            if entries.is_empty() {
                break;
            }
            let removed = entries.remove(0);
            total_bytes = total_bytes.saturating_sub(removed.jsonl_bytes);
            compacted = true;
        }
    }
    compacted
}

fn persistent_result_completed_at_ms(entry: &PersistentCommandResult) -> u64 {
    if entry.completed_at_ms != 0 {
        entry.completed_at_ms
    } else {
        entry.result.completed_at_ms
    }
}

fn persistent_result_jsonl_bytes(entry: &PersistentCommandResult) -> io::Result<u64> {
    let bytes = serde_json::to_vec(entry).map_err(io::Error::other)?;
    Ok(bytes.len().saturating_add(1) as u64)
}

/// Requests that answer with text messages: those of Messages, and the changes in the Inbox, which answer with every
/// notice that is left.
fn answers_with_messages(command_type: &str) -> bool {
    command_type == "messages" || command_type.starts_with("person_inbox.")
}

pub(crate) fn should_persist_completed_result(fingerprint: &CommandFingerprint) -> bool {
    // A change in the Inbox that is repeated after a restart is made again and answers with what is there then.
    if answers_with_messages(&fingerprint.command_type) {
        return false;
    }
    !matches!(
        fingerprint.command_type.as_str(),
        "kernel_browser"
            | "vault.owner"
            | "notes"
            // A reply to a contacts or location request holds personal data;
            // contacts keep their own durable store, and location stays in memory only.
            | "person_contacts"
            | "device.location"
            // The devices signed in with this phone are the person's own.
            | "device.sign_ins"
            | "credential_enrollment.interaction.request"
            | "interaction.respond"
            | "native_provider.interaction.request"
            // The one-time enrollment code is written nowhere, not even to this owner-only file.
            | "machine.enroll"
            // These answers carry a relay token or the Cloud account's identity, which must not
            // outlive a sign-out on disk (row 1575). A replay after a restart asks again.
            | "cloud_relay.login.poll"
            | "cloud_relay.connect"
            | "cloud_relay.client_token.issue"
            | "kernel.client_connection.resolve"
            | "relay_issuer.client_token.issue"
            | "terminal_pairing_link.join"
    )
}

/// Results can carry secrets a client asked for, so only the kernel's user reads the file.
fn restrict_to_owner(path: &std::path::Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    match fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// The one way a receipt gets into a file, appended or rewritten: the copy in memory may still hold what was said on
/// a call or written in a message, for a repeated request of the same client.
fn write_receipt(file: &mut impl Write, entry: &PersistentCommandResult) -> io::Result<()> {
    let kind = entry.result.fingerprint.command_type.as_str();
    let written = if kind == "call" || answers_with_messages(kind) {
        let mut entry = entry.clone();
        entry.result.drop_private_words();
        serde_json::to_writer(&mut *file, &entry)
    } else {
        serde_json::to_writer(&mut *file, entry)
    };
    written.map_err(io::Error::other)?;
    file.write_all(b"\n")
}

fn append_persistent_result(path: &PathBuf, entry: &PersistentCommandResult) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = BufWriter::new(
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)?,
    );
    write_receipt(&mut file, entry)?;
    file.flush()
}

fn rewrite_persistent_results(
    path: &PathBuf,
    entries: &[PersistentCommandResult],
) -> io::Result<()> {
    rewrite_persistent_results_with_lost(path, entries, &BTreeMap::new())
}

fn rewrite_persistent_results_with_lost(
    path: &PathBuf,
    entries: &[PersistentCommandResult],
    lost_command_ids: &BTreeMap<String, u64>,
) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = path.with_extension("jsonl.tmp");
    let mut file = BufWriter::new(
        fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp_path)?,
    );
    // A downgraded kernel must not treat a missing expired identity as new.
    // Preserve this fail-closed fence through every payload compaction.
    match fs::metadata(ReceiptRetention::marker_path(path)) {
        Ok(metadata) if metadata.len() != 0 => writeln!(file, "{RECEIPT_EXPIRY_FENCE}")?,
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    for entry in entries {
        write_receipt(&mut file, entry)?;
    }
    for (command_id, &completed_at_ms) in lost_command_ids {
        serde_json::to_writer(
            &mut file,
            &LostCommandResult {
                command_id: command_id.clone(),
                completed_at_ms,
                result_lost: true,
            },
        )
        .map_err(io::Error::other)?;
        file.write_all(b"\n")?;
    }
    file.flush()?;
    file.get_ref().sync_all()?;
    fs::rename(tmp_path, path)?;
    if let Some(parent) = path.parent() {
        fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}

fn keep_damaged_file_beside(path: &std::path::Path) -> Option<PathBuf> {
    if fs::symlink_metadata(path).is_err() {
        return None;
    }
    let file_name = path.file_name()?.to_string_lossy();
    let stamp = crate::session::unix_epoch_ms();
    for attempt in 0..1000_u32 {
        let candidate_name = if attempt == 0 {
            format!("{file_name}.damaged-{stamp}")
        } else {
            format!("{file_name}.damaged-{stamp}-{attempt}")
        };
        let candidate = path.with_file_name(candidate_name);
        if fs::symlink_metadata(&candidate).is_err() {
            if fs::rename(path, &candidate).is_ok() {
                return Some(candidate);
            }
            return None;
        }
    }
    None
}

fn truncate_torn_at_most_once_tail(path: &std::path::Path, valid_bytes: u64) -> io::Result<()> {
    let file = fs::OpenOptions::new().write(true).open(path)?;
    file.set_len(valid_bytes)?;
    file.sync_all()?;
    crate::logging::warn_with_fields(
        "daemon.runtime_transport",
        "Truncated a torn final line in the at-most-once receipt journal so prior receipts stay intact.",
        serde_json::json!({
            "path": path.display().to_string(),
            "truncated_to_bytes": valid_bytes,
        }),
    );
    Ok(())
}

fn compact_at_most_once_cached_result(cached: &mut CachedCommandResult) -> bool {
    let Some(mut stored) = *cached.response_value() else {
        return false;
    };
    let changed = match stored.as_object_mut() {
        Some(obj) if obj.contains_key("ok") => {
            let ok = obj.get("ok").unwrap();
            if ok.get("GatewayWriteCompleted").is_some() {
                false
            } else if let Some((response_kind, payload)) =
                ok.as_object().and_then(|tagged| tagged.iter().next())
            {
                let session_id = payload
                    .get("session_id")
                    .or_else(|| payload.pointer("/result/session_id"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let exit_code = payload
                    .pointer("/result/exit_code")
                    .and_then(Value::as_i64)
                    .and_then(|code| i32::try_from(code).ok());
                obj.insert(
                    "ok".to_string(),
                    serde_json::json!(crate::local::LocalDaemonResponse::GatewayWriteCompleted {
                        response_kind: response_kind.clone(),
                        session_id,
                        exit_code,
                    }),
                );
                true
            } else {
                false
            }
        }
        Some(obj) if obj.contains_key("err") => {
            if let Some(err) = obj.get_mut("err").and_then(Value::as_object_mut) {
                if err
                    .get("message")
                    .and_then(Value::as_str)
                    .is_some_and(|message| message.len() > 512)
                {
                    err.insert(
                        "message".to_string(),
                        Value::String(
                            "The request failed and its error details were compacted to stay within the ledger payload limit."
                                .to_string(),
                        ),
                    );
                    err.insert("retryable".to_string(), Value::Bool(false));
                    true
                } else {
                    false
                }
            } else {
                false
            }
        }
        _ => false,
    };
    if !changed {
        return false;
    }
    let next_response = serialized_response(&Some(stored));
    let before = cached.response.as_ref().map_or(0, |raw| raw.get().len());
    let after = next_response.as_ref().map_or(0, |raw| raw.get().len());
    if after >= before {
        return false;
    }
    cached.response = next_response;
    true
}

fn compact_at_most_once_entries_to_budget(
    entries: &mut [PersistentCommandResultWithBytes],
    max_total_bytes: u64,
) -> bool {
    let mut total_bytes = entries.iter().fold(0_u64, |total, entry| {
        total.saturating_add(entry.jsonl_bytes)
    });
    if total_bytes <= max_total_bytes {
        return false;
    }
    let mut compacted = false;
    let keep_newest = entries.len().saturating_sub(1);
    for entry in entries.iter_mut().take(keep_newest) {
        if total_bytes <= max_total_bytes {
            break;
        }
        if compact_at_most_once_cached_result(&mut entry.entry.result) {
            let next_bytes =
                persistent_result_jsonl_bytes(&entry.entry).unwrap_or(entry.jsonl_bytes);
            total_bytes = total_bytes
                .saturating_sub(entry.jsonl_bytes)
                .saturating_add(next_bytes);
            entry.jsonl_bytes = next_bytes;
            compacted = true;
        }
    }
    compacted
}

pub(crate) fn quarantine_damaged_at_most_once_files(
    path: &std::path::Path,
    quarantine_journal: bool,
    quarantine_expired: bool,
) -> (Option<PathBuf>, Option<PathBuf>) {
    let kept_journal = quarantine_journal
        .then(|| keep_damaged_file_beside(path))
        .flatten();
    let kept_expired = quarantine_expired
        .then(|| keep_damaged_file_beside(&ReceiptRetention::marker_path(path)))
        .flatten();
    if let Some(parent) = path.parent() {
        let _ = fs::File::open(parent).and_then(|dir| dir.sync_all());
    }
    (kept_journal, kept_expired)
}

fn read_raw_line_bounded(
    reader: &mut impl BufRead,
    out: &mut Vec<u8>,
    max_bytes: u64,
) -> io::Result<(usize, bool, bool)> {
    out.clear();
    let cap = usize::try_from(max_bytes).unwrap_or(usize::MAX);
    let mut total = 0_usize;
    let mut exceeded = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok((total, exceeded, false));
        }
        let (consume, found_newline) = match available.iter().position(|&byte| byte == b'\n') {
            Some(pos) => (pos + 1, true),
            None => (available.len(), false),
        };
        if out.len() < cap {
            let room = cap - out.len();
            let take = consume.min(room);
            out.extend_from_slice(&available[..take]);
            if take < consume {
                exceeded = true;
            }
        } else {
            exceeded = true;
        }
        total = total.saturating_add(consume);
        reader.consume(consume);
        if found_newline {
            return Ok((total, exceeded, true));
        }
    }
}

fn trim_ascii_line_end(mut bytes: &[u8]) -> &[u8] {
    if let Some(stripped) = bytes.strip_suffix(b"\n") {
        bytes = stripped;
    }
    if let Some(stripped) = bytes.strip_suffix(b"\r") {
        bytes = stripped;
    }
    bytes
}

/// Best-effort extraction of `"command_id":"..."` from a damaged or non-UTF-8 JSONL line so
/// replays of that earlier command are refused instead of running the command a second time.
fn extract_damaged_command_id(raw: &[u8]) -> Option<String> {
    const KEY: &[u8] = b"\"command_id\"";
    let key_pos = raw.windows(KEY.len()).position(|window| window == KEY)?;
    let mut rest = &raw[key_pos + KEY.len()..];
    while let Some((&byte, tail)) = rest.split_first() {
        if byte.is_ascii_whitespace() {
            rest = tail;
        } else {
            break;
        }
    }
    rest = rest.strip_prefix(b":")?;
    while let Some((&byte, tail)) = rest.split_first() {
        if byte.is_ascii_whitespace() {
            rest = tail;
        } else {
            break;
        }
    }
    if !rest.starts_with(b"\"") {
        return None;
    }
    let mut index = 1;
    let mut escaped = false;
    while index < rest.len() {
        let byte = rest[index];
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b'"' {
            let literal = std::str::from_utf8(&rest[..=index]).ok()?;
            let command_id = serde_json::from_str::<String>(literal).ok()?;
            return (!command_id.is_empty()).then_some(command_id);
        }
        index += 1;
    }
    None
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod notes_tests;

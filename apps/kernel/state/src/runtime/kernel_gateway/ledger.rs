// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Target side of at-most-once: a state-changing request forwarded by a gateway
//! is reserved durably BEFORE it runs and settled after. A retry of an
//! interrupted reservation is answered "outcome unknown" and never run again.
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::runtime_transport::command_cache::{
    at_most_once_corruption_error, is_receipt_capacity_error, is_receipt_expired_error,
    quarantine_damaged_at_most_once_files, should_persist_completed_result, CommandConflictDetail,
    CommandFingerprint, CommandReservation, CommandResultCache, ReceiptStatus,
};

/// A refusal or failure the request itself ended with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

#[derive(Debug)]
pub enum Settled {
    Done(Result<Value, Failure>),
    /// The reservation exists without a receipt: the request may or may not have run.
    OutcomeUnknown,
    /// The command id was used for a different request.
    Conflict(CommandConflictDetail),
    /// The ledger is full or unreadable; nothing was run.
    Unavailable(String),
}

/// A retry of a forwarded request comes within a minute (the origin retries once, at
/// once), so a settled receipt is kept 15 minutes. The ordinary 24 hours filled the ledger
/// after 512 terminal inputs and locked an agent out of state-changing requests for a day.
const RECEIPT_WINDOW_MS: u64 = 15 * 60 * 1_000;
const LEDGER_ENTRIES: usize = 4096;

#[cfg(any(test, feature = "test-support"))]
type TestPauseSlot = Arc<
    tokio::sync::Mutex<
        Option<(
            tokio::sync::oneshot::Sender<()>,
            tokio::sync::oneshot::Receiver<bool>,
        )>,
    >,
>;

#[derive(Debug)]
pub struct GatewayLedger {
    cache: Option<Arc<CommandResultCache>>,
    #[cfg(any(test, feature = "test-support"))]
    settlement_pause: TestPauseSlot,
}

fn interrupted() -> Value {
    json!({"gateway": "outcome_unknown"})
}

/// Separate each forwarded grant on a gateway so two outside agents on the same
/// machine never share a receipt or collide on the same command_id.
pub fn key_for_grant(gateway_public_key: &str, grant_id: &str, command_id: &str) -> String {
    json!([gateway_public_key, grant_id, command_id]).to_string()
}

fn non_retryable_replay_failure(failure: &Failure) -> Failure {
    Failure {
        code: failure.code.clone(),
        message: format!(
            "{} (this command_id already recorded this failure; check the current state and retry with a fresh unique command_id)",
            failure.message
        ),
        retryable: false,
    }
}

impl GatewayLedger {
    pub async fn status(
        &self,
        key: &str,
        grant_id: &str,
    ) -> Result<crate::local::GatewayCommandStatus, Failure> {
        use crate::local::{GatewayCommandResult, GatewayCommandStatus};
        let cache = self.cache.as_ref().ok_or_else(|| Failure {
            code: "ledger_unavailable".into(),
            message:
                "The kernel could not open the command receipts. Try reading the status again."
                    .into(),
            retryable: true,
        })?;
        Ok(match cache.receipt_status(key, grant_id).await {
            ReceiptStatus::Missing => GatewayCommandStatus::NotRun,
            ReceiptStatus::Pending => GatewayCommandStatus::Running,
            ReceiptStatus::Inaccessible => {
                return Err(Failure {
                    code: "command_receipt_unavailable".into(),
                    message: "The original receipt is unavailable to this gateway grant. Check the target Room before submitting a new command.".into(),
                    retryable: false,
                });
            }
            ReceiptStatus::Expired => GatewayCommandStatus::Expired {
                next_step: "Check the target Room before submitting a new command.".into(),
            },
            ReceiptStatus::Recorded(stored) => match decode(stored) {
                Settled::Done(Ok(value)) => GatewayCommandStatus::Ran {
                    result: GatewayCommandResult::Response(value),
                },
                Settled::Done(Err(error)) => GatewayCommandStatus::Ran {
                    result: GatewayCommandResult::Error {
                        code: error.code,
                        message: error.message,
                        retryable: error.retryable,
                    },
                },
                _ => GatewayCommandStatus::Interrupted {
                    next_step: "The effect is unknown. Check the target Room before submitting a new command.".into(),
                },
            },
        })
    }

    pub fn open(path: PathBuf) -> Self {
        Self::open_expiring(path, RECEIPT_WINDOW_MS, LEDGER_ENTRIES)
    }

    fn open_expiring(path: PathBuf, receipt_window_ms: u64, max_entries: usize) -> Self {
        let mut cache = None;
        for _ in 0..3 {
            match CommandResultCache::new_at_most_once_expiring(
                path.clone(),
                receipt_window_ms,
                max_entries,
            ) {
                Ok(opened) => {
                    cache = Some(Arc::new(opened));
                    break;
                }
                Err(error) => {
                    let Some(corruption) = at_most_once_corruption_error(&error) else {
                        crate::logging::warn_with_fields(
                            "daemon.kernel_gateway",
                            "The saved command ledger could not be opened; failing closed without moving ledger files.",
                            json!({
                                "path": path.display().to_string(),
                                "error": error.to_string(),
                            }),
                        );
                        break;
                    };
                    let (kept_journal, kept_expired) = quarantine_damaged_at_most_once_files(
                        &path,
                        corruption.journal_corrupt,
                        corruption.expired_corrupt,
                    );
                    crate::logging::warn_with_fields(
                        "daemon.kernel_gateway",
                        "The saved command ledger was damaged; moved the damaged file aside and continued.",
                        json!({
                            "path": path.display().to_string(),
                            "kept_beside": kept_journal.as_ref().map(|p| p.display().to_string()),
                            "kept_expired_beside": kept_expired.as_ref().map(|p| p.display().to_string()),
                            "error": error.to_string(),
                        }),
                    );
                    if kept_journal.is_none() && kept_expired.is_none() {
                        break;
                    }
                }
            }
        }
        Self {
            cache,
            #[cfg(any(test, feature = "test-support"))]
            settlement_pause: Arc::new(tokio::sync::Mutex::new(None)),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn pause_next_dispatch_for_test(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        self.cache
            .as_ref()
            .expect("test ledger must be open")
            .pause_next_dispatch_for_test()
            .await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn pause_next_settlement_for_test(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<bool>,
    ) {
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
        *self.settlement_pause.lock().await = Some((entered_tx, resume_rx));
        (entered_rx, resume_tx)
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn await_settlement_for_test(&self) -> bool {
        let pause = self.settlement_pause.lock().await.take();
        if let Some((entered, resume)) = pause {
            let _ = entered.send(());
            return matches!(resume.await, Ok(true));
        }
        true
    }

    pub async fn run<F>(&self, key: &str, fingerprint: CommandFingerprint, execute: F) -> Settled
    where
        F: Future<Output = Result<Value, Failure>>,
    {
        self.run_inner(key, fingerprint, true, execute).await
    }

    /// Durable at-most-once execution for own-machine external agents: reserves on disk
    /// before dispatch and preserves full local response shapes unless the reply carries
    /// location coordinates or exceeds the 256 KiB receipt limit.
    pub async fn run_local<F>(
        &self,
        key: &str,
        fingerprint: CommandFingerprint,
        execute: F,
    ) -> Settled
    where
        F: Future<Output = Result<Value, Failure>>,
    {
        self.run_inner(key, fingerprint, false, execute).await
    }

    async fn run_inner<F>(
        &self,
        key: &str,
        fingerprint: CommandFingerprint,
        compact_writes: bool,
        execute: F,
    ) -> Settled
    where
        F: Future<Output = Result<Value, Failure>>,
    {
        let Some(cache) = self.cache.as_ref() else {
            return Settled::Unavailable("the gateway ledger could not be loaded".into());
        };
        match cache
            .reserve_at_most_once(key, &fingerprint, interrupted())
            .await
        {
            Ok(CommandReservation::Dispatch) => {
                let mut guard = Unsettled {
                    cache: Arc::clone(cache),
                    key: key.to_string(),
                    fingerprint: fingerprint.clone(),
                    armed: true,
                };
                #[cfg(any(test, feature = "test-support"))]
                cache.await_dispatch_for_test().await;
                let mut result = execute.await;
                #[cfg(any(test, feature = "test-support"))]
                if !self.await_settlement_for_test().await {
                    return Settled::OutcomeUnknown;
                }
                // Fault injection for the crash-after-effect drill (EA2-09 e): debug builds only.
                #[cfg(debug_assertions)]
                if std::env::var_os("CHARIOX_TEST_CRASH_BEFORE_RECEIPT").is_some() {
                    std::process::abort();
                }
                guard.armed = false;
                if compact_writes {
                    if let Ok(response) = &mut result {
                        super::write_receipt::compact(response);
                    }
                }
                // Live callers receive the full response (compacted only for forwarded gateway
                // writes). On disk, excluded/sensitive kinds persist only completion metadata,
                // Room/prompt payloads are compacted, and retryable failures are recorded as
                // non-retryable on replay so repeating the same command_id never loops forever.
                let mut stored = match &result {
                    Ok(response) => {
                        let exclude_details = has_location_points(response)
                            || (!should_persist_completed_result(&fingerprint)
                                && (!compact_writes
                                    || fingerprint.command_type() != "interaction.respond"));
                        if exclude_details {
                            stored_of(&Ok(completed_without_details(response)))
                        } else if compact_writes {
                            stored_of(&Ok(response.clone()))
                        } else {
                            let mut compact_receipt = response.clone();
                            super::write_receipt::compact(&mut compact_receipt);
                            stored_of(&Ok(compact_receipt))
                        }
                    }
                    Err(failure) if failure.retryable => {
                        stored_of(&Err(non_retryable_replay_failure(failure)))
                    }
                    Err(failure) => stored_of(&Err(failure.clone())),
                };
                if let Err(limit) = CommandResultCache::receipt_room(key, &fingerprint, &stored) {
                    let compacted = match &result {
                        Ok(response) => Ok(completed_without_details(response)),
                        Err(failure) => {
                            let mut truncated = Failure {
                                code: failure.code.clone(),
                                message: format!(
                                    "The request failed and its error details exceed the {limit}-byte receipt limit."
                                ),
                                retryable: false,
                            };
                            if failure.retryable {
                                truncated = non_retryable_replay_failure(&truncated);
                            }
                            Err(truncated)
                        }
                    };
                    stored = stored_of(&compacted);
                    if compact_writes {
                        result = compacted;
                    }
                }
                match cache
                    .complete_at_most_once(key.to_string(), fingerprint, stored, interrupted())
                    .await
                {
                    Ok(()) => Settled::Done(result),
                    // The effect ran but its receipt did not sync: never claim success.
                    Err(_) => Settled::OutcomeUnknown,
                }
            }
            Ok(CommandReservation::Wait(wait)) => {
                drop(execute);
                match wait.await {
                    Ok(cached) => decode(*cached.response_value()),
                    Err(_) => Settled::OutcomeUnknown,
                }
            }
            Ok(CommandReservation::Conflict(detail)) => Settled::Conflict(detail),
            Err(error) if is_receipt_expired_error(&error) => Settled::OutcomeUnknown,
            Err(error) if is_receipt_capacity_error(&error) => Settled::Unavailable(
                "the command ledger is full; its receipts expire 15 minutes after their request, so retry in a few minutes".into(),
            ),
            Err(error) => {
                Settled::Unavailable(format!("the command ledger refused the request: {error}"))
            }
        }
    }
}

fn stored_of(result: &Result<Value, Failure>) -> Value {
    match result {
        Ok(value) => json!({"ok": value}),
        Err(failure) => json!({"err": {
            "code": failure.code, "message": failure.message, "retryable": failure.retryable,
        }}),
    }
}

fn has_location_points(response: &Value) -> bool {
    response
        .pointer("/Device/result/op")
        .and_then(Value::as_str)
        == Some("location")
        && response
            .pointer("/Device/result/location/points")
            .and_then(Value::as_array)
            .is_some_and(|points| !points.is_empty())
}

pub fn completed_without_details(response: &Value) -> Value {
    let (response_kind, payload) = response
        .as_object()
        .and_then(|tagged| tagged.iter().next())
        .expect("an oversized typed response has a payload");
    let session_id = payload
        .get("session_id")
        .or_else(|| payload.pointer("/result/session_id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let exit_code = payload
        .pointer("/result/exit_code")
        .and_then(Value::as_i64)
        .and_then(|code| i32::try_from(code).ok());
    json!(crate::local::LocalDaemonResponse::GatewayWriteCompleted {
        response_kind: response_kind.clone(),
        session_id,
        exit_code,
    })
}

fn decode(stored: Option<Value>) -> Settled {
    let Some(stored) = stored else {
        return Settled::OutcomeUnknown;
    };
    if let Some(value) = stored.get("ok") {
        return Settled::Done(Ok(value.clone()));
    }
    if let Some(err) = stored.get("err") {
        let text = |field| {
            err.get(field)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        return Settled::Done(Err(Failure {
            code: text("code"),
            message: text("message"),
            retryable: err
                .get("retryable")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }));
    }
    Settled::OutcomeUnknown
}

/// Settles a reservation as interrupted if the request future is dropped
/// mid-flight, so a retry is answered instead of waiting forever.
struct Unsettled {
    cache: Arc<CommandResultCache>,
    key: String,
    fingerprint: CommandFingerprint,
    armed: bool,
}

impl Drop for Unsettled {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let (cache, key, fingerprint) = (
            Arc::clone(&self.cache),
            std::mem::take(&mut self.key),
            self.fingerprint.clone(),
        );
        tokio::spawn(async move {
            let _ = cache
                .complete_at_most_once(key, fingerprint, interrupted(), interrupted())
                .await;
        });
    }
}

/// The request's variant name, for the audit trail and the retry rule: no payload.
pub fn variant_name(request: &crate::local::LocalDaemonRequest) -> String {
    match serde_json::to_value(request) {
        Ok(Value::Object(tagged)) => tagged.keys().next().cloned().unwrap_or_default(),
        Ok(Value::String(name)) => name,
        _ => String::new(),
    }
}

/// The terminal operation a request carries, in a Room or on the kernel itself.
fn terminal_operation(
    request: &crate::local::LocalDaemonRequest,
) -> Option<&crate::local::RoomTerminalOperation> {
    use crate::local::LocalDaemonRequest;
    match request {
        LocalDaemonRequest::RoomTerminal(terminal) => Some(&terminal.operation),
        LocalDaemonRequest::KernelTerminal(terminal) => Some(&terminal.operation),
        _ => None,
    }
}

/// Reads, the attachment heartbeat and a file chunk (which names its own offset)
/// may simply run again on a retry. Everything else is state-changing and goes
/// through the ledger.
pub fn is_repeatable(request: &crate::local::LocalDaemonRequest) -> bool {
    use crate::local::RoomTerminalOperation;
    if matches!(request, crate::local::LocalDaemonRequest::ResolveSession(_)) {
        return true;
    }
    // A terminal is read by listing, a snapshot, an offset or a wait; typing, opening,
    // resizing and closing change it, so a retried `input` never types twice.
    if let Some(operation) = terminal_operation(request) {
        return matches!(
            operation,
            RoomTerminalOperation::List
                | RoomTerminalOperation::Snapshot { .. }
                | RoomTerminalOperation::ReadOutput { .. }
                | RoomTerminalOperation::Wait { .. }
        );
    }
    if let crate::local::LocalDaemonRequest::NativeProviderServer(request) = request {
        return request.operation.is_repeatable();
    }
    // Listing the device areas and reading the state of one of them changes nothing.
    if let crate::local::LocalDaemonRequest::Device(request) = request {
        return request.command.is_read();
    }
    if let crate::local::LocalDaemonRequest::Messages(request) = request {
        return request.command.is_read();
    }
    if let crate::local::LocalDaemonRequest::PersonContacts(request) = request {
        return request.command.is_read();
    }
    if let crate::local::LocalDaemonRequest::RunCommand(request) = request {
        use crate::local::RunCommandOperation as Op;
        return matches!(
            request.operation,
            Op::ExecList
                | Op::ExecRead { .. }
                | Op::ExecWrite { .. }
                | Op::ExecStdinClose { .. }
                | Op::ExecCancel { .. }
                | Op::ExecClose { .. }
                | Op::JobList
                | Op::JobShow { .. }
        );
    }
    if let crate::local::LocalDaemonRequest::SkillsV2(request) = request {
        use crate::skill::v2::SkillsV2Request;
        return matches!(
            request,
            SkillsV2Request::Catalog { .. }
                | SkillsV2Request::Get { .. }
                | SkillsV2Request::NativeInventory { .. }
                | SkillsV2Request::NativeDetails { .. }
                | SkillsV2Request::NativeDetailsBatch { .. }
                | SkillsV2Request::Loads { .. }
                | SkillsV2Request::List { .. }
        );
    }
    let variant = variant_name(request);
    [
        "List",
        "Get",
        "InspectAppView",
        "Search",
        "Stat",
        "Heartbeat",
        "ReadKernelFile",
        "WriteKernelFile",
        // A chunk the kernel already holds changes nothing, so a retried upload chunk is harmless.
        "ReadPersonAsset",
        "WritePersonAsset",
        "ReadLocalUiState",
    ]
    .iter()
    .any(|prefix| variant.starts_with(prefix))
}

/// Reads of the phone's calls. Their answers hold what was said on a call, so no receipt or reply cache keeps
/// one: each is answered anew, and refused once the phone is locked (row 1936). They stay audited.
pub fn reads_calls(request: &crate::local::LocalDaemonRequest) -> bool {
    use crate::local::{CallCommand, LocalDaemonRequest};
    matches!(request, LocalDaemonRequest::Call(call) if matches!(
        call.command,
        CallCommand::Status | CallCommand::History { .. } | CallCommand::Read { .. }
    ))
}

/// Whether the target records a gateway request in its durable audit: every request
/// that changes state, and content reads of the machine's files. Status, list and
/// state polls are not recorded.
pub fn is_audited(request: &crate::local::LocalDaemonRequest) -> bool {
    use crate::local::LocalDaemonRequest;
    use crate::skill::v2::SkillsV2Request;
    match request {
        LocalDaemonRequest::ReadKernelFile(_) | LocalDaemonRequest::WriteKernelFile(_) => true,
        LocalDaemonRequest::SkillsV2(
            SkillsV2Request::Get { .. }
            | SkillsV2Request::NativeDetails { .. }
            | SkillsV2Request::NativeDetailsBatch { .. },
        ) => true,
        LocalDaemonRequest::RelayStatus(_)
        | LocalDaemonRequest::CloudRelayStatus(_)
        | LocalDaemonRequest::ReadLocalUiState(_)
        | LocalDaemonRequest::SaveLocalUiState(_) => false,
        request => !is_repeatable(request),
    }
}

/// The target's default for waiting on an access answer (`kernel_access.request_timeout_minutes`).
const SUDO_ANSWER_WAIT: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// Whole-file SHA-256 on multi-GiB files (`StatKernelFile { with_sha256: true }` or a final
/// `WriteKernelFile` that resumes from disk) can exceed the 30 s per-chunk request deadline.
const FILE_HASH_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// How long the origin waits for the kernel's answer: a terminal wait or long read
/// is answered when it ends, so its own wait comes first.
pub fn deadline_for(request: &crate::local::LocalDaemonRequest) -> std::time::Duration {
    use crate::local::{LocalDaemonRequest, RoomTerminalOperation};
    let wait_ms = match terminal_operation(request) {
        Some(RoomTerminalOperation::Wait { timeout_ms, .. }) => *timeout_ms,
        Some(RoomTerminalOperation::ReadOutput { wait_ms, .. }) => *wait_ms,
        _ => match request {
            LocalDaemonRequest::RunCommand(request) => match request.operation {
                crate::local::RunCommandOperation::ExecRead { wait_ms, .. } => wait_ms,
                _ => 0,
            },
            LocalDaemonRequest::NativeProviderServer(request) => request.operation.wait_ms(),
            _ => 0,
        },
    };
    // The terminal service caps a wait at four minutes.
    let wait = std::time::Duration::from_millis(wait_ms.min(240_000));
    match request {
        // The answer comes when the person has answered the popup there.
        LocalDaemonRequest::RequestKernelSudo(_) => super::REQUEST_DEADLINE + SUDO_ANSWER_WAIT,
        // Owner discovery, the protocol probe and the official verification turn are bounded independently.
        LocalDaemonRequest::CopyProviderAccountToKernel(_) => std::time::Duration::from_secs(150),
        LocalDaemonRequest::CopyVaultEntryToKernel(_) => std::time::Duration::from_secs(90),
        LocalDaemonRequest::CopyProviderAccountFromKernel(_) => std::time::Duration::from_secs(450),
        // Vault-backed login fill waits up to KEY_PROMPT_WAIT (30s) for the login CLI prompt;
        // add a buffer above REQUEST_DEADLINE so a stalled login returns its structured timeout.
        LocalDaemonRequest::SendProviderLoginVaultEntry(_) => {
            super::REQUEST_DEADLINE + std::time::Duration::from_secs(10)
        }
        // A Wi-Fi join and a Bluetooth pairing or connection answer when the network or the
        // device has answered.
        LocalDaemonRequest::Device(request) => {
            super::REQUEST_DEADLINE + request.command.outside_wait()
        }
        // An assistant's App call may wait on the person's card there (row 1182).
        LocalDaemonRequest::CallUserAppView(_) => {
            super::REQUEST_DEADLINE
                + std::time::Duration::from_secs(
                    crate::runtime::client_app_view_confirm::REMOTE_ASSISTANT_CARD_TIMEOUT_SEC,
                )
        }
        LocalDaemonRequest::StatKernelFile(stat) if stat.with_sha256 => FILE_HASH_DEADLINE,
        LocalDaemonRequest::WriteKernelFile(write)
            if write
                .offset
                .saturating_add(crate::local::KERNEL_FILE_MAX_CHUNK_BYTES)
                >= write.total_size =>
        {
            FILE_HASH_DEADLINE
        }
        _ => super::REQUEST_DEADLINE + wait,
    }
}

/// A request that holds the connection for a wait (a terminal wait or long read) rather than
/// answering at once.
pub fn is_long_wait(request: &crate::local::LocalDaemonRequest) -> bool {
    deadline_for(request) > super::REQUEST_DEADLINE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::{
        DeleteSessionRequest, ListProjectsRequest, ListSessionsRequest, LocalDaemonRequest,
    };
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    fn fingerprint(request: &LocalDaemonRequest) -> CommandFingerprint {
        let command = crate::runtime::command::KernelCommand::from_local_request_with_caller(
            "c",
            crate::runtime::command::KernelCommandSource::RelayClient,
            crate::runtime::command::KernelCaller::for_relay_request(None),
            None,
            None,
            request,
        );
        CommandFingerprint::for_app_control(&command, request)
    }

    fn create() -> LocalDaemonRequest {
        LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: "s".into(),
            workspace_id: None,
        })
    }

    #[test]
    fn reading_the_persons_contacts_leaves_no_receipt_and_every_change_does() {
        let contacts = |command: serde_json::Value| -> LocalDaemonRequest {
            serde_json::from_value(json!({"PersonContacts": {"command": command}})).unwrap()
        };
        let details = json!({"name": "Anna Example", "favorite": false, "is_me": false});
        for read in [
            json!({"action": "list", "query": "Anna"}),
            json!({"action": "get", "id": "one"}),
            json!({"action": "by_number", "number": "+99 100 20001"}),
            json!({"action": "maybe_one"}),
            json!({"action": "preview_import", "path": "/home/person/contacts.vcf"}),
            json!({"action": "export_vcard"}),
            json!({"action": "book_status"}),
        ] {
            let request = contacts(read);
            assert!(is_repeatable(&request) && !is_audited(&request));
        }
        for change in [
            json!({"action": "create", "contact": details}),
            json!({"action": "update", "id": "one", "now": details}),
            json!({"action": "delete", "id": "one"}),
            json!({"action": "answer_maybe_one", "one": "one", "other": "two", "same": true}),
            json!({"action": "import_vcard", "path": "/home/person/contacts.vcf"}),
            json!({"action": "undo_import", "batch_id": "imp-1"}),
            json!({"action": "take_book_over"}),
            json!({"action": "put_book_back"}),
            json!({"action": "answer_book_gone", "deleted": false}),
        ] {
            let request = contacts(change);
            assert!(!is_repeatable(&request) && is_audited(&request));
        }
    }

    #[test]
    fn an_app_call_waits_for_the_persons_card_there_within_the_agents_tool_limit() {
        let call = serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({
            "CallUserAppView": {"view_id": "v", "method": "mail_preferences", "input": {}}
        }))
        .unwrap();
        let card = Duration::from_secs(
            crate::runtime::client_app_view_confirm::REMOTE_ASSISTANT_CARD_TIMEOUT_SEC,
        );
        assert_eq!(deadline_for(&call), super::super::REQUEST_DEADLINE + card);
        // Codex gives a chariox tool call 300 s: the assistant reads the person's answer.
        assert!(deadline_for(&call) < Duration::from_secs(300));
        assert!(is_long_wait(&call) && !is_repeatable(&call));
    }

    fn journal() -> PathBuf {
        let dir = PathBuf::from(std::env::var("TMPDIR").unwrap_or_else(|_| "/var/tmp".into()))
            .join(format!(
                "gateway-ledger-{}-{}",
                std::process::id(),
                crate::session::unix_epoch_ms()
            ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("ledger.jsonl")
    }

    #[tokio::test]
    async fn reconnected_steer_replays_the_first_result_and_still_conflicts_on_changed_text() {
        let dir = crate::test_support::TestTempDir::new("reconnected-steer-receipt");
        let path = dir.join("ledger.jsonl");
        let steer = |attachment: &str, text: &str| {
            LocalDaemonRequest::SteerActivePrompt(crate::local::SteerActivePromptRequest {
                session_id: "room".into(),
                attachment_id: attachment.into(),
                target_agent_id: "agent".into(),
                expected_active_prompt_id: "turn".into(),
                require_exact_turn: false,
                prompt: text.into(),
                attachments: vec![],
            })
        };
        let first = steer("before-reconnect", "change direction");
        let retry = steer("after-reconnect", "change direction");
        let ledger = GatewayLedger::open(path.clone());
        let result = json!({"PromptSteered": {"id": "first-delivery"}});
        assert!(matches!(
            ledger
                .run("same-id", fingerprint(&first), async { Ok(result.clone()) })
                .await,
            Settled::Done(Ok(_))
        ));
        for _ in 0..2 {
            assert!(
                matches!(ledger.run("same-id", fingerprint(&retry), async { panic!("retry must not execute") }).await,
                Settled::Done(Ok(value)) if value == result)
            );
        }
        drop(ledger);
        let ledger = GatewayLedger::open(path.clone());
        assert!(
            matches!(ledger.run("same-id", fingerprint(&retry), async { panic!("cold retry must not execute") }).await,
            Settled::Done(Ok(value)) if value == result)
        );
        let conflict = ledger
            .run(
                "same-id",
                fingerprint(&steer("after-reconnect", "different text")),
                async { panic!("conflict must not execute") },
            )
            .await;
        match conflict {
            Settled::Conflict(detail) => {
                assert!(!detail.prior_command_type.is_empty());
                assert!(detail.prior_at_ms > 0);
                let msg = detail.format_message("same-id");
                assert!(
                    msg.contains("retry with a fresh unique command_id"),
                    "{msg}"
                );
            }
            other => panic!("expected Settled::Conflict, got {other:?}"),
        }
        drop(ledger);
    }

    #[tokio::test]
    async fn a_command_status_reads_pending_and_recovers_its_original_receipt() {
        use crate::local::{GatewayCommandResult, GatewayCommandStatus};
        let path = journal();
        let ledger = Arc::new(GatewayLedger::open(path.clone()));
        let id = key_for_grant("paired-key", "grant-a", "spawn");
        assert_eq!(
            ledger.status(&id, "grant-a").await.unwrap(),
            GatewayCommandStatus::NotRun
        );
        let (entered, running) = tokio::sync::oneshot::channel();
        let (release, waiting) = tokio::sync::oneshot::channel();
        let work = tokio::spawn({
            let ledger = Arc::clone(&ledger);
            let id = id.clone();
            async move {
                ledger
                    .run(
                        &id,
                        fingerprint(&create()).with_gateway_grant("grant-a"),
                        async {
                            entered.send(()).unwrap();
                            waiting.await.unwrap();
                            Ok(json!({"AgentSpawned": {"id": "original"}}))
                        },
                    )
                    .await
            }
        });
        running.await.unwrap();
        assert_eq!(
            ledger.status(&id, "grant-a").await.unwrap(),
            GatewayCommandStatus::Running
        );
        assert_eq!(
            ledger.status(&id, "grant-b").await.unwrap_err().code,
            "command_receipt_unavailable"
        );
        release.send(()).unwrap();
        assert!(matches!(work.await.unwrap(), Settled::Done(Ok(_))));
        drop(ledger);

        let ledger = GatewayLedger::open(path.clone());
        let expected = json!({"AgentSpawned": {"id": "original"}});
        assert_eq!(
            ledger.status(&id, "grant-a").await.unwrap(),
            GatewayCommandStatus::Ran {
                result: GatewayCommandResult::Response(expected.clone()),
            }
        );
        let replay = ledger
            .run(
                &id,
                fingerprint(&create()).with_gateway_grant("grant-a"),
                async { panic!("reading a receipt must not redispatch the command") },
            )
            .await;
        assert!(matches!(replay, Settled::Done(Ok(value)) if value == expected));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    // EA2-09(e): the side effect ran, the kernel went away before its receipt, and the
    // retry of the same command id after the restart is NOT run again.
    #[tokio::test]
    async fn an_interrupted_reservation_is_never_run_again_after_a_restart() {
        let path = journal();
        let runs = AtomicU32::new(0);
        let ledger = GatewayLedger::open(path.clone());
        let attempt = tokio::time::timeout(
            Duration::from_millis(50),
            ledger.run(
                "k1",
                fingerprint(&create()).with_gateway_grant("grant-a"),
                async {
                    runs.fetch_add(1, Ordering::SeqCst);
                    std::future::pending::<()>().await;
                    Ok(json!({}))
                },
            ),
        )
        .await;
        assert!(attempt.is_err(), "the request never settled");
        drop(ledger);
        let ledger = GatewayLedger::open(path.clone());
        assert!(matches!(
            ledger.status("k1", "grant-a").await.unwrap(),
            crate::local::GatewayCommandStatus::Interrupted { .. }
        ));
        let retry = ledger
            .run(
                "k1",
                fingerprint(&create()).with_gateway_grant("grant-a"),
                async {
                    runs.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({}))
                },
            )
            .await;
        assert!(matches!(retry, Settled::OutcomeUnknown));
        assert_eq!(
            runs.load(Ordering::SeqCst),
            1,
            "the effect ran exactly once"
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn a_reservation_keeps_its_duplicate_fence_when_its_receipt_has_no_grant() {
        let path = journal();
        let ledger = GatewayLedger::open(path.clone());
        let id = json!(["paired-key", "older-command"]).to_string();
        let request = create();
        assert!(matches!(
            ledger
                .run(&id, fingerprint(&request), async { Ok(json!({})) })
                .await,
            Settled::Done(Ok(_))
        ));
        drop(ledger);
        let ledger = GatewayLedger::open(path.clone());
        assert_eq!(
            ledger.status(&id, "grant-a").await.unwrap_err().code,
            "command_receipt_unavailable"
        );
        let retry = ledger
            .run(
                &id,
                fingerprint(&request).with_gateway_grant("grant-a"),
                async { panic!("an older reservation must fence this retry") },
            )
            .await;
        assert!(matches!(retry, Settled::Conflict(_)));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    // p8 finding: 512 terminal inputs filled the ledger and every state-changing request
    // was refused for 24 hours. Settled receipts are evicted after the window; the evicted
    // id stays fenced.
    #[tokio::test]
    async fn a_full_ledger_makes_room_once_a_receipt_is_older_than_the_window() {
        let path = journal();
        let runs = AtomicU32::new(0);
        let ledger = GatewayLedger::open_expiring(path.clone(), 2_000, 3);
        let run = |id: &'static str| {
            let ledger = &ledger;
            let runs = &runs;
            async move {
                ledger
                    .run(id, fingerprint(&create()), async {
                        runs.fetch_add(1, Ordering::SeqCst);
                        Ok(json!({}))
                    })
                    .await
            }
        };
        for id in ["k1", "k2", "k3"] {
            assert!(matches!(run(id).await, Settled::Done(Ok(_))));
        }
        assert!(
            matches!(run("k4").await, Settled::Unavailable(_)),
            "inside the window nothing can be evicted"
        );
        tokio::time::sleep(Duration::from_millis(2_300)).await;
        assert!(
            matches!(run("k4").await, Settled::Done(Ok(_))),
            "an old receipt made room"
        );
        let runs_before = runs.load(Ordering::SeqCst);
        assert!(
            !matches!(run("k1").await, Settled::Done(_)),
            "an evicted id is refused, never run again"
        );
        assert_eq!(runs.load(Ordering::SeqCst), runs_before);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    // A 300 KB answer does not fit its receipt record. Preserve the write's successful
    // outcome across a restart without keeping its large response.
    #[tokio::test]
    async fn a_large_result_keeps_its_successful_receipt_without_the_details() {
        let path = journal();
        let runs = AtomicU32::new(0);
        let answer = |size: usize| {
            json!({"ShellCommandCompleted": {"result": {
                "session_id": "room", "exit_code": 17, "stdout": "x".repeat(size)
            }}})
        };
        let run = |size| {
            let runs = &runs;
            async move {
                runs.fetch_add(1, Ordering::SeqCst);
                Ok(answer(size))
            }
        };
        let expected = json!({"GatewayWriteCompleted": {
            "response_kind": "ShellCommandCompleted", "session_id": "room", "exit_code": 17,
        }});
        let ledger = GatewayLedger::open(path.clone());
        let small = ledger
            .run("small", fingerprint(&create()), run(120_000))
            .await;
        assert!(matches!(small, Settled::Done(Ok(value)) if value == answer(120_000)));
        let large = ledger
            .run("big", fingerprint(&create()), run(300_000))
            .await;
        assert!(matches!(large, Settled::Done(Ok(value)) if value == expected));
        drop(ledger);
        let ledger = GatewayLedger::open(path.clone());
        let replay = ledger
            .run("big", fingerprint(&create()), run(300_000))
            .await;
        assert!(matches!(replay, Settled::Done(Ok(value)) if value == expected));
        assert_eq!(runs.load(Ordering::SeqCst), 2, "each id ran exactly once");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn location_current_gateway_receipt_never_persists_coordinates() {
        let path = journal();
        let current: LocalDaemonRequest = serde_json::from_value(json!({
            "Device": {"command": {"op": "location", "action": "current"}}
        }))
        .unwrap();
        let reply = json!({
            "Device": {"result": {"op": "location", "location": {
                "allow_agents": true,
                "enabled": true,
                "in_use": false,
                "tracking": false,
                "actor": null,
                "interval_s": null,
                "issue": null,
                "points": [{
                    "latitude_e7": 10000000,
                    "longitude_e7": -20000000,
                    "accuracy_m": 4,
                    "accuracy_estimated": true,
                    "time_ms": 1700000000000u64,
                    "source": "gps"
                }],
                "track": null
            }}}
        });
        let ledger = GatewayLedger::open(path.clone());
        let live = ledger
            .run("loc-gw-1", fingerprint(&current), async {
                Ok(reply.clone())
            })
            .await;
        assert!(matches!(live, Settled::Done(Ok(value)) if value == reply));
        let persisted = std::fs::read_to_string(&path).unwrap_or_default();
        for needle in ["10000000", "-20000000", "latitude_e7", "longitude_e7"] {
            assert!(
                !persisted.contains(needle),
                "gateway ledger leaked {needle} in {persisted}"
            );
        }
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn a_large_error_keeps_its_failure_code_on_replay() {
        let path = journal();
        let ledger = GatewayLedger::open(path.clone());
        let failed = async {
            Err(Failure {
                code: "fixture_failure".into(),
                message: "x".repeat(300_000),
                retryable: false,
            })
        };
        let result = ledger.run("failed", fingerprint(&create()), failed).await;
        let Settled::Done(Err(failure)) = result else {
            panic!("an oversized error must retain its failure outcome");
        };
        assert_eq!(failure.code, "fixture_failure");
        assert!(!failure.retryable);
        assert!(failure.message.contains("receipt limit"));
        let replay = ledger
            .run("failed", fingerprint(&create()), async {
                panic!("a completed failed write must not run again");
            })
            .await;
        assert!(matches!(replay, Settled::Done(Err(cached)) if cached == failure));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn a_settled_request_returns_its_original_result_and_a_new_id_runs() {
        let path = journal();
        let runs = AtomicU32::new(0);
        let ledger = GatewayLedger::open(path.clone());
        let first = ledger
            .run("k1", fingerprint(&create()), async {
                runs.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"SessionCreated": 1}))
            })
            .await;
        assert!(matches!(first, Settled::Done(Ok(ref v)) if v == &json!({"SessionCreated": 1})));
        drop(ledger);
        let ledger = GatewayLedger::open(path.clone());
        let again = ledger
            .run("k1", fingerprint(&create()), async {
                runs.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"SessionCreated": 2}))
            })
            .await;
        assert!(matches!(again, Settled::Done(Ok(ref v)) if v == &json!({"SessionCreated": 1})));
        let other = ledger
            .run("k2", fingerprint(&create()), async {
                runs.fetch_add(1, Ordering::SeqCst);
                Err(Failure {
                    code: "refused".into(),
                    message: "no".into(),
                    retryable: false,
                })
            })
            .await;
        assert!(matches!(other, Settled::Done(Err(ref f)) if f.code == "refused"));
        let different = LocalDaemonRequest::ListProjects(ListProjectsRequest {
            include_archived: true,
        });
        let conflict = ledger
            .run("k1", fingerprint(&different), async { Ok(json!({})) })
            .await;
        assert!(matches!(conflict, Settled::Conflict(_)));
        assert_eq!(runs.load(Ordering::SeqCst), 2);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    // EA2-09/EA2-10: an approval answered through the gateway is on the ledger
    // like any state-changing request, and the ledger still loads after a restart.
    #[tokio::test]
    async fn an_answered_approval_keeps_the_ledger_loadable_after_a_restart() {
        let path = journal();
        let answer: LocalDaemonRequest = serde_json::from_value(json!({"RespondToInteraction":
            {"session_id":"s","interaction_id":"i","choice_id":"allow"}}))
        .unwrap();
        let ledger = GatewayLedger::open(path.clone());
        let first = ledger
            .run("k1", fingerprint(&answer), async {
                Ok(json!({"InteractionResponded": 1}))
            })
            .await;
        assert!(matches!(first, Settled::Done(Ok(_))));
        drop(ledger);
        let ledger = GatewayLedger::open(path.clone());
        let next = ledger
            .run("k2", fingerprint(&create()), async {
                Ok(json!({"SessionCreated": 2}))
            })
            .await;
        assert!(
            matches!(next, Settled::Done(Ok(ref v)) if v == &json!({"SessionCreated": 2})),
            "the ledger loads after the restart"
        );
        let again = ledger
            .run("k1", fingerprint(&answer), async {
                Ok(json!({"InteractionResponded": 2}))
            })
            .await;
        assert!(
            matches!(again, Settled::Done(Ok(ref v)) if v == &json!({"InteractionResponded": 1}))
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    // EA2-09: a forwarded request that ended in a failure keeps the ledger
    // loadable; after a restart its retry gets the same failure, a new id runs.
    #[tokio::test]
    async fn a_failed_request_survives_a_restart_of_the_ledger() {
        let path = journal();
        let failed = || async {
            Err(Failure {
                code: "attachment_not_found".into(),
                message: "no attachment".into(),
                retryable: false,
            })
        };
        let ledger = GatewayLedger::open(path.clone());
        let first = ledger.run("k1", fingerprint(&create()), failed()).await;
        assert!(matches!(first, Settled::Done(Err(ref f)) if f.code == "attachment_not_found"));
        drop(ledger);
        let ledger = GatewayLedger::open(path.clone());
        let again = ledger
            .run("k1", fingerprint(&create()), async { Ok(json!({})) })
            .await;
        assert!(
            matches!(again, Settled::Done(Err(ref f)) if f.code == "attachment_not_found"),
            "the ledger reloads and answers the original failure"
        );
        let other = ledger
            .run("k2", fingerprint(&create()), async { Ok(json!({"ok": 2})) })
            .await;
        assert!(matches!(other, Settled::Done(Ok(_))));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    // Only a request that holds the connection for a wait is watched for a revoke while it waits.
    #[test]
    fn only_a_wait_counts_as_a_long_wait() {
        use crate::local::RoomTerminalOperation as Op;
        let terminal = |operation| {
            LocalDaemonRequest::RoomTerminal(crate::local::RoomTerminalRequest {
                session_id: "s".into(),
                acting_agent: None,
                host_agent: None,
                operation,
            })
        };
        assert!(!is_long_wait(&LocalDaemonRequest::ListSessions(
            ListSessionsRequest
        )));
        assert!(!is_long_wait(&terminal(Op::List)));
        assert!(is_long_wait(&terminal(Op::ReadOutput {
            terminal_id: "t".into(),
            after_offset: 0,
            wait_ms: 20_000,
        })));
        assert!(is_long_wait(&terminal(Op::Wait {
            terminal_id: "t".into(),
            watches: Vec::new(),
            after_offset: None,
            timeout_ms: 60_000,
        })));
    }

    /// Reads of the conversation never enter the ledger or the answer cache, which reach the disk.
    #[test]
    fn what_opencodes_window_reads_is_repeated_and_what_it_changes_is_not() {
        use crate::local::NativeServerOperation as Op;
        let ask = |operation| {
            LocalDaemonRequest::NativeProviderServer(crate::local::NativeProviderServerRequest {
                session_id: "s".into(),
                agent_id: "a".into(),
                operation,
            })
        };
        let request = |method: &str| Op::Request {
            method: method.into(),
            path: "/api/session/ses_1".into(),
            body: None,
        };
        let read = Op::ReadEvents {
            stream_id: "e".into(),
            after: 0,
            wait_ms: 4_000,
        };
        assert_eq!(
            deadline_for(&ask(read.clone())),
            super::super::REQUEST_DEADLINE + std::time::Duration::from_secs(4)
        );
        let close = Op::CloseEvents {
            stream_id: "e".into(),
        };
        for repeats in [request("GET"), Op::OpenEvents, read, close] {
            let ask = ask(repeats);
            assert!(is_repeatable(&ask));
            assert!(!crate::runtime_transport::command_cache::request_is_cacheable(&ask));
        }
        for changes in [request("POST"), request("DELETE")] {
            assert!(!is_repeatable(&ask(changes)));
        }
    }

    #[test]
    fn only_reads_skip_the_ledger() {
        assert!(is_repeatable(&LocalDaemonRequest::ListSessions(
            ListSessionsRequest
        )));
        assert!(!is_repeatable(&create()));
        let terminal = |operation| {
            LocalDaemonRequest::RoomTerminal(crate::local::RoomTerminalRequest {
                session_id: "s".into(),
                acting_agent: None,
                host_agent: None,
                operation,
            })
        };
        use crate::local::RoomTerminalOperation as Op;
        for repeats in [
            Op::List,
            Op::Snapshot {
                terminal_id: "t".into(),
            },
            Op::ReadOutput {
                terminal_id: "t".into(),
                after_offset: 0,
                wait_ms: 0,
            },
            Op::Wait {
                terminal_id: "t".into(),
                watches: vec![],
                after_offset: None,
                timeout_ms: 1,
            },
        ] {
            assert!(is_repeatable(&terminal(repeats)));
        }
        for changes in [
            Op::Open {
                cols: 80,
                rows: 24,
                title: None,
                command: None,
                stdin: None,
            },
            Op::Input {
                terminal_id: "t".into(),
                data_base64: "bHMK".into(),
            },
            Op::Resize {
                terminal_id: "t".into(),
                cols: 80,
                rows: 24,
            },
            Op::Close {
                terminal_id: "t".into(),
            },
        ] {
            assert!(!is_repeatable(&terminal(changes)));
        }
        // A wait is given its own length on top of the usual deadline.
        assert_eq!(deadline_for(&create()), super::super::REQUEST_DEADLINE);
        assert_eq!(
            deadline_for(&terminal(Op::Wait {
                terminal_id: "t".into(),
                watches: vec![],
                after_offset: None,
                timeout_ms: 60_000
            })),
            super::super::REQUEST_DEADLINE + Duration::from_secs(60)
        );
        assert_eq!(variant_name(&create()), "DeleteSession");
        // A heartbeat and a file chunk name their own state, so a retry is safe.
        let beat =
            LocalDaemonRequest::HeartbeatAttachments(crate::local::HeartbeatAttachmentsRequest {
                attachments: Vec::new(),
            });
        assert!(is_repeatable(&beat));
        // Pairing is a person's act and never retried by the ledger's rule.
        let forget =
            LocalDaemonRequest::ForgetGatewayKernel(crate::local::ForgetGatewayKernelRequest {
                name: "b3".into(),
            });
        assert!(!is_repeatable(&forget));
    }

    #[test]
    fn command_start_returns_without_waiting_for_its_deadline() {
        use crate::local::{CommandTarget, RunCommandOperation as Op, RunCommandRequest};
        let command = |operation| {
            LocalDaemonRequest::RunCommand(RunCommandRequest {
                target: CommandTarget::Kernel,
                acting_agent: None,
                operation,
            })
        };
        let opening = command(Op::ExecOpen {
            command: vec!["sleep".into(), "400".into()],
            directory: None,
            timeout_ms: Some(400_000),
            deadline_unix_ms: None,
            stdin_file: None,
        });
        assert_eq!(deadline_for(&opening), super::super::REQUEST_DEADLINE);
        assert!(!is_long_wait(&opening));
        assert!(!is_repeatable(&opening));
        for operation in [
            Op::ExecList,
            Op::ExecRead {
                exec_id: "e".into(),
                after_cursor: 0,
                wait_ms: 0,
            },
            Op::ExecWrite {
                exec_id: "e".into(),
                offset: 0,
                data_base64: "YQ==".into(),
            },
            Op::ExecStdinClose {
                exec_id: "e".into(),
                offset: 0,
            },
            Op::ExecCancel {
                exec_id: "e".into(),
            },
            Op::ExecClose {
                exec_id: "e".into(),
            },
        ] {
            assert!(is_repeatable(&command(operation)));
        }
        let read = command(Op::ExecRead {
            exec_id: "e".into(),
            after_cursor: 0,
            wait_ms: 400_000,
        });
        assert_eq!(
            deadline_for(&read),
            super::super::REQUEST_DEADLINE + Duration::from_secs(240)
        );
        assert!(is_long_wait(&read));
    }

    // EA2-11: the answer to a forwarded sudo request is the person's, so the origin waits
    // for the popup rather than the usual 30 s, and holds the connection like a long wait.
    #[test]
    fn a_forwarded_sudo_request_waits_for_the_popup_answer() {
        let sudo = LocalDaemonRequest::RequestKernelSudo(crate::local::RequestKernelSudoRequest {
            agent_id: "a".into(),
            prompt: "p".into(),
        });
        assert!(deadline_for(&sudo) >= Duration::from_secs(10 * 60));
        assert!(is_long_wait(&sudo));
        assert!(!is_repeatable(&sudo));
    }

    #[test]
    fn device_reads_skip_the_ledger_and_device_changes_do_not() {
        let device = |command: serde_json::Value| -> LocalDaemonRequest {
            serde_json::from_value(serde_json::json!({"Device": {"command": command}})).unwrap()
        };
        for read in [
            serde_json::json!({"op": "areas"}),
            serde_json::json!({"op": "wifi", "action": "status"}),
            serde_json::json!({"op": "bluetooth", "action": "status"}),
            serde_json::json!({"op": "mobile", "action": "status"}),
            serde_json::json!({"op": "sound", "action": "status"}),
            serde_json::json!({"op": "display", "action": "status"}),
            serde_json::json!({"op": "power", "action": "status"}),
        ] {
            let read = device(read);
            assert!(is_repeatable(&read), "{read:?}");
            assert!(!is_audited(&read), "{read:?}");
            assert!(!is_long_wait(&read), "{read:?}");
        }
        for change in [
            serde_json::json!({"op": "wifi", "action": "set_enabled", "enabled": true}),
            serde_json::json!({"op": "wifi", "action": "scan"}),
            serde_json::json!({"op": "wifi", "action": "connect", "ssid": "Home"}),
            serde_json::json!({"op": "wifi", "action": "forget", "ssid": "Home"}),
            serde_json::json!({"op": "bluetooth", "action": "set_enabled", "enabled": false}),
            serde_json::json!({"op": "bluetooth", "action": "set_discovering", "on": true}),
            serde_json::json!({"op": "bluetooth", "action": "pair", "address": "AA:00:00:00:00:03"}),
            serde_json::json!({"op": "bluetooth", "action": "connect", "address": "AA:00:00:00:00:03"}),
            serde_json::json!({"op": "bluetooth", "action": "disconnect", "address": "AA:00:00:00:00:03"}),
            serde_json::json!({"op": "bluetooth", "action": "forget", "address": "AA:00:00:00:00:03"}),
            serde_json::json!({"op": "mobile", "action": "set_data_enabled", "on": true}),
            serde_json::json!({"op": "mobile", "action": "set_data_roaming", "allowed": false}),
            serde_json::json!({"op": "mobile", "action": "unlock_sim", "pin": "0000"}),
            serde_json::json!({"op": "sound", "action": "set_volume", "target": "output", "percent": 40}),
            serde_json::json!({"op": "sound", "action": "set_muted", "target": "input", "muted": true}),
            serde_json::json!({"op": "sound", "action": "set_default", "target": "output", "id": 46}),
            serde_json::json!({"op": "display", "action": "set_brightness", "percent": 40}),
        ] {
            let change = device(change);
            assert!(!is_repeatable(&change), "{change:?}");
            assert!(is_audited(&change), "{change:?}");
        }
    }

    #[test]
    fn row_1936_what_was_said_on_a_call_is_never_kept_for_a_replay() {
        let call = |command: serde_json::Value| -> LocalDaemonRequest {
            serde_json::from_value(serde_json::json!({"Call": {"command": command}})).unwrap()
        };
        for read in [
            serde_json::json!({"op": "status"}),
            serde_json::json!({"op": "history", "limit": 5}),
            serde_json::json!({"op": "read", "call_id": "call-1"}),
        ] {
            let read = call(read);
            assert!(reads_calls(&read), "{read:?}");
            assert!(is_audited(&read), "{read:?}");
            assert!(
                !crate::runtime_transport::command_cache::request_is_cacheable(&read),
                "{read:?}"
            );
        }
        let change = call(serde_json::json!({"op": "hangup", "call_id": "call-1"}));
        assert!(!reads_calls(&change));
        assert!(crate::runtime_transport::command_cache::request_is_cacheable(&change));
    }

    // A join or a pairing answers when the network or the device has, which the usual 30 s
    // does not cover.
    #[test]
    fn device_commands_that_wait_for_another_device_get_that_wait() {
        let device = |command: serde_json::Value| -> LocalDaemonRequest {
            serde_json::from_value(serde_json::json!({"Device": {"command": command}})).unwrap()
        };
        let join = device(serde_json::json!({"op": "wifi", "action": "connect", "ssid": "Home"}));
        let pair = device(
            serde_json::json!({"op": "bluetooth", "action": "pair", "address": "AA:00:00:00:00:03"}),
        );
        let connect = device(
            serde_json::json!({"op": "bluetooth", "action": "connect", "address": "AA:00:00:00:00:03"}),
        );
        let switch =
            device(serde_json::json!({"op": "wifi", "action": "set_enabled", "enabled": true}));
        assert_eq!(
            deadline_for(&join),
            super::super::REQUEST_DEADLINE
                + crate::local::WIFI_JOIN_WAIT
                + crate::local::WIFI_PASSWORD_WAIT
        );
        // A pairing may also wait for the owner's answer on its card (row 1079).
        assert_eq!(
            deadline_for(&pair),
            super::super::REQUEST_DEADLINE
                + crate::local::BLUETOOTH_LINK_WAIT
                + crate::local::BLUETOOTH_PAIR_ANSWER_WAIT
        );
        assert_eq!(
            deadline_for(&connect),
            super::super::REQUEST_DEADLINE + crate::local::BLUETOOTH_LINK_WAIT
        );
        assert_eq!(deadline_for(&switch), super::super::REQUEST_DEADLINE);
    }

    // Camera captures still allow sensor warm-up and encoding time; there is no approval card wait.
    #[test]
    fn a_camera_call_waits_for_capture_within_the_agents_tool_limit() {
        let camera = |command: serde_json::Value| -> Duration {
            let mut command = command;
            command["op"] = "camera".into();
            deadline_for(
                &serde_json::from_value(serde_json::json!({"Device": {"command": command}}))
                    .unwrap(),
            )
        };
        let photo = camera(serde_json::json!({"action": "capture_photo"}));
        assert_eq!(
            photo,
            super::super::REQUEST_DEADLINE + crate::local::CAMERA_CAPTURE_WAIT
        );
        assert!(photo < Duration::from_secs(300));
        let delete = camera(serde_json::json!({"action": "delete_media", "path": "a.jpg"}));
        assert_eq!(delete, super::super::REQUEST_DEADLINE);
        let list = camera(serde_json::json!({"action": "list"}));
        assert_eq!(list, super::super::REQUEST_DEADLINE);
    }

    #[test]
    fn send_provider_login_vault_entry_deadline_exceeds_key_prompt_wait() {
        let fill = LocalDaemonRequest::SendProviderLoginVaultEntry(
            crate::local::SendProviderLoginVaultEntryRequest {
                login_id: "login-1".into(),
                credential_id: "cred-1".into(),
            },
        );
        assert!(deadline_for(&fill) > super::super::REQUEST_DEADLINE);
        assert!(is_long_wait(&fill));
        assert!(!is_repeatable(&fill));
    }

    #[test]
    fn whole_file_hash_requests_get_extended_deadline_while_chunks_stay_bounded() {
        use crate::local::{
            StatKernelFileRequest, WriteKernelFileRequest, KERNEL_FILE_MAX_CHUNK_BYTES,
        };
        let three_gib: u64 = 3 * 1024 * 1024 * 1024;
        let plain_stat = LocalDaemonRequest::StatKernelFile(StatKernelFileRequest {
            path: "/tmp/big.bin".into(),
            with_sha256: false,
        });
        assert_eq!(deadline_for(&plain_stat), super::super::REQUEST_DEADLINE);
        assert!(!is_long_wait(&plain_stat));

        let hashed_stat = LocalDaemonRequest::StatKernelFile(StatKernelFileRequest {
            path: "/tmp/big.bin".into(),
            with_sha256: true,
        });
        assert_eq!(deadline_for(&hashed_stat), FILE_HASH_DEADLINE);
        assert!(is_long_wait(&hashed_stat));

        let mid_chunk = LocalDaemonRequest::WriteKernelFile(WriteKernelFileRequest {
            upload_id: uuid::Uuid::from_u128(1),
            path: "/tmp/big.bin".into(),
            offset: 0,
            data_base64: "AA==".into(),
            total_size: three_gib,
            sha256: None,
            overwrite: false,
        });
        assert_eq!(deadline_for(&mid_chunk), super::super::REQUEST_DEADLINE);
        assert!(!is_long_wait(&mid_chunk));

        let final_chunk = LocalDaemonRequest::WriteKernelFile(WriteKernelFileRequest {
            upload_id: uuid::Uuid::from_u128(1),
            path: "/tmp/big.bin".into(),
            offset: three_gib - KERNEL_FILE_MAX_CHUNK_BYTES,
            data_base64: "AA==".into(),
            total_size: three_gib,
            sha256: None,
            overwrite: false,
        });
        assert_eq!(deadline_for(&final_chunk), FILE_HASH_DEADLINE);
        assert!(is_long_wait(&final_chunk));

        let finish_empty = LocalDaemonRequest::WriteKernelFile(WriteKernelFileRequest {
            upload_id: uuid::Uuid::from_u128(1),
            path: "/tmp/big.bin".into(),
            offset: three_gib,
            data_base64: String::new(),
            total_size: three_gib,
            sha256: None,
            overwrite: false,
        });
        assert_eq!(deadline_for(&finish_empty), FILE_HASH_DEADLINE);
        assert!(is_long_wait(&finish_empty));
    }

    #[test]
    fn skills_v2_reads_skip_the_ledger_while_mutations_do_not() {
        use crate::skill::v2::{SkillCatalogMutation, SkillScope, SkillSelection, SkillsV2Request};
        for repeatable in [
            SkillsV2Request::Catalog {
                project_id: Some("p".into()),
                agent_id: None,
            },
            SkillsV2Request::Get {
                skill_id: "s".into(),
                project_id: Some("p".into()),
            },
            SkillsV2Request::NativeInventory {
                agent_id: "a".into(),
                refresh: false,
            },
            SkillsV2Request::NativeDetails {
                agent_id: None,
                selection: SkillSelection::Native {
                    entry_id: "e".into(),
                    name: "n".into(),
                    provider: "claude".into(),
                    account_profile: "default".into(),
                    execution_id: "exec".into(),
                    inventory_revision: "rev".into(),
                },
            },
            SkillsV2Request::NativeDetailsBatch {
                project_id: Some("p".into()),
                agent_id: None,
                cursor: None,
                limit: Some(50),
            },
            SkillsV2Request::Loads {
                session_id: "s".into(),
                agent_id: None,
            },
            SkillsV2Request::List {
                session_id: "s".into(),
                agent_id: "a".into(),
                cursor: None,
                limit: 20,
            },
        ] {
            let req = LocalDaemonRequest::SkillsV2(repeatable);
            assert!(is_repeatable(&req), "{req:?} must skip the durable ledger");
        }
        let batch = LocalDaemonRequest::SkillsV2(SkillsV2Request::NativeDetailsBatch {
            project_id: Some("p".into()),
            agent_id: None,
            cursor: None,
            limit: None,
        });
        assert!(is_audited(&batch));
        let mutate = LocalDaemonRequest::SkillsV2(SkillsV2Request::Mutate {
            mutation: SkillCatalogMutation {
                scope: SkillScope::Chariox,
                expected_revision: 0,
                actions: vec![],
            },
            review_receipt_id: "r".into(),
        });
        assert!(!is_repeatable(&mutate));
        assert!(is_audited(&mutate));
    }

    #[tokio::test]
    async fn row3296_gateway_ledger_replays_aged_receipt_below_capacity_and_separates_grants() {
        let dir = crate::test_support::TestTempDir::new("row3296-ledger-aged");
        let path = dir.path().join("gateway-ledger.jsonl");
        let runs = AtomicU32::new(0);
        let ledger = GatewayLedger::open(path.clone());
        let key_a = key_for_grant("paired-key", "grant-a", "cmd-shared");
        let key_b = key_for_grant("paired-key", "grant-b", "cmd-shared");
        assert_ne!(key_a, key_b);

        let first = ledger
            .run(
                &key_a,
                fingerprint(&create()).with_gateway_grant("grant-a"),
                async {
                    runs.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({"SessionCreated": {"id": "room-a"}}))
                },
            )
            .await;
        assert!(
            matches!(first, Settled::Done(Ok(ref v)) if v == &json!({"SessionCreated": {"id": "room-a"}}))
        );

        // A second grant on the same gateway with the same command_id gets its own execution.
        let second = ledger
            .run(
                &key_b,
                fingerprint(&create()).with_gateway_grant("grant-b"),
                async {
                    runs.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({"SessionCreated": {"id": "room-b"}}))
                },
            )
            .await;
        assert!(
            matches!(second, Settled::Done(Ok(ref v)) if v == &json!({"SessionCreated": {"id": "room-b"}}))
        );
        assert_eq!(runs.load(Ordering::SeqCst), 2);
        drop(ledger);

        // Below the 4096-entry capacity bound, an aged receipt survives restart and replays.
        let old_ms = crate::session::unix_epoch_ms().saturating_sub(24 * 60 * 60 * 1_000);
        let raw = std::fs::read_to_string(&path).unwrap();
        let aged: String = raw
            .lines()
            .map(|line| {
                let mut value: serde_json::Value = serde_json::from_str(line).unwrap();
                value["completed_at_ms"] = serde_json::json!(old_ms);
                value["result"]["completed_at_ms"] = serde_json::json!(old_ms);
                serde_json::to_string(&value).unwrap() + "\n"
            })
            .collect();
        std::fs::write(&path, aged).unwrap();

        let reopened = GatewayLedger::open(path);
        let replay = reopened
            .run(
                &key_a,
                fingerprint(&create()).with_gateway_grant("grant-a"),
                async { panic!("aged receipt below capacity must replay without running again") },
            )
            .await;
        assert!(
            matches!(replay, Settled::Done(Ok(ref v)) if v == &json!({"SessionCreated": {"id": "room-a"}}))
        );
    }

    #[tokio::test]
    async fn row3296_retryable_failure_replays_as_non_retryable_with_fresh_id_guidance() {
        let dir = crate::test_support::TestTempDir::new("row3296-retryable-replay");
        let path = dir.path().join("ledger.jsonl");
        let runs = AtomicU32::new(0);
        let ledger = GatewayLedger::open(path.clone());
        let first = ledger
            .run_local("k-retryable", fingerprint(&create()), async {
                runs.fetch_add(1, Ordering::SeqCst);
                Err(Failure {
                    code: "workspace_claim_conflict".into(),
                    message: "workspace busy".into(),
                    retryable: true,
                })
            })
            .await;
        let Settled::Done(Err(first_err)) = first else {
            panic!("expected retryable failure on first run");
        };
        assert_eq!(first_err.code, "workspace_claim_conflict");
        assert!(first_err.retryable);

        let replay = ledger
            .run_local("k-retryable", fingerprint(&create()), async {
                runs.fetch_add(1, Ordering::SeqCst);
                Ok(json!({}))
            })
            .await;
        let Settled::Done(Err(replayed_err)) = replay else {
            panic!("expected cached failure on replay");
        };
        assert_eq!(replayed_err.code, "workspace_claim_conflict");
        assert!(
            !replayed_err.retryable,
            "replayed failure must not tell caller to retry the same command_id forever"
        );
        assert!(
            replayed_err.message.contains("fresh unique command_id"),
            "replayed failure must guide caller to a fresh command_id: {}",
            replayed_err.message
        );
        assert_eq!(runs.load(Ordering::SeqCst), 1);

        drop(ledger);
        let reopened = GatewayLedger::open(path);
        let cold_replay = reopened
            .run_local("k-retryable", fingerprint(&create()), async {
                runs.fetch_add(1, Ordering::SeqCst);
                Ok(json!({}))
            })
            .await;
        let Settled::Done(Err(cold_err)) = cold_replay else {
            panic!("expected persisted failure after restart");
        };
        assert!(!cold_err.retryable);
        assert!(cold_err.message.contains("fresh unique command_id"));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn row3296_run_local_persists_oversized_write_as_gateway_write_completed() {
        let dir = crate::test_support::TestTempDir::new("row3296-local-oversized");
        let path = dir.path().join("ledger.jsonl");
        let runs = AtomicU32::new(0);
        let big = json!({"ShellCommandCompleted": {"result": {
            "session_id": "room", "exit_code": 0, "stdout": "y".repeat(300_000)
        }}});
        let expected_receipt = json!({"GatewayWriteCompleted": {
            "response_kind": "ShellCommandCompleted", "session_id": "room", "exit_code": 0,
        }});
        let ledger = GatewayLedger::open(path.clone());
        let live = ledger
            .run_local("big-local", fingerprint(&create()), async {
                runs.fetch_add(1, Ordering::SeqCst);
                Ok(big.clone())
            })
            .await;
        assert!(
            matches!(live, Settled::Done(Ok(value)) if value == big),
            "live local caller receives the full response"
        );
        drop(ledger);
        let reopened = GatewayLedger::open(path);
        let replay = reopened
            .run_local("big-local", fingerprint(&create()), async {
                runs.fetch_add(1, Ordering::SeqCst);
                Ok(big.clone())
            })
            .await;
        assert!(
            matches!(replay, Settled::Done(Ok(value)) if value == expected_receipt),
            "replay after restart returns GatewayWriteCompleted without re-running"
        );
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn row3296_five_thousand_60kb_local_answers_survive_restart_and_next_request_runs() {
        let dir = crate::test_support::TestTempDir::new("row3296-5000-60kb");
        let path = dir.path().join("external-ledger.jsonl");
        let ledger = GatewayLedger::open_expiring(path.clone(), 0, LEDGER_ENTRIES);
        let room_pad = "r".repeat(60_000);
        let stdout_pad = "s".repeat(60_000);
        for index in 0..5_000_usize {
            let key = format!("bulk-{index}");
            let answer = if index % 2 == 0 {
                json!({"SessionCreated": {
                    "session": { "id": format!("room-{index}"), "title": room_pad }
                }})
            } else {
                json!({"ShellCommandCompleted": {
                    "result": { "session_id": "room", "exit_code": 0, "stdout": stdout_pad }
                }})
            };
            let settled = ledger
                .run_local(&key, fingerprint(&create()), async { Ok(answer.clone()) })
                .await;
            assert!(
                matches!(settled, Settled::Done(Ok(ref value)) if value == &answer),
                "request {index} must succeed and return the full answer to the live caller: {settled:?}"
            );
        }
        drop(ledger);
        let reopened = GatewayLedger::open_expiring(path.clone(), 0, LEDGER_ENTRIES);
        let next = reopened
            .run_local("after-5000", fingerprint(&create()), async {
                Ok(json!({"SessionCreated": {"session": {"id": "room-after"}}}))
            })
            .await;
        assert!(
            matches!(next, Settled::Done(Ok(_))),
            "after 5000 60KB answers and restart, the next request must run: {next:?}"
        );
    }

    #[tokio::test]
    async fn row3296_excluded_and_private_local_answers_never_persist_to_ledger_file() {
        let dir = crate::test_support::TestTempDir::new("row3296-private-ledger");
        let path = dir.path().join("external-ledger.jsonl");
        let ledger = GatewayLedger::open(path.clone());

        let connect_req =
            LocalDaemonRequest::ConnectCloudRelay(crate::local::ConnectCloudRelayRequest);
        let connect_live = json!({
            "CloudRelayConnected": { "relay_token": "relay-tok-secret-3296" }
        });
        let settled = ledger
            .run_local("k-connect", fingerprint(&connect_req), async {
                Ok(connect_live.clone())
            })
            .await;
        assert!(matches!(settled, Settled::Done(Ok(ref v)) if v == &connect_live));

        let notes_req = LocalDaemonRequest::Notes(crate::local::NotesRequest {
            command: crate::local::NoteCommand::CaptureSelection {
                window: crate::local::NoteWindow::Panel {
                    window_id: "w1".into(),
                },
            },
        });
        let notes_live = json!({
            "Notes": { "notes": [{ "id": "n1", "body": "private-note-body-3296" }] }
        });
        let settled = ledger
            .run_local("k-notes", fingerprint(&notes_req), async {
                Ok(notes_live.clone())
            })
            .await;
        assert!(matches!(settled, Settled::Done(Ok(ref v)) if v == &notes_live));

        let contacts_req =
            LocalDaemonRequest::PersonContacts(crate::local::PersonContactsRequest {
                command: crate::local::PersonContactsCommand::List {
                    query: None,
                    limit: None,
                    offset: None,
                },
            });
        let contacts_live = json!({
            "PersonContacts": { "contacts": [{ "id": "c1", "phone": "private-contact-phone-3296" }] }
        });
        let settled = ledger
            .run_local("k-contacts", fingerprint(&contacts_req), async {
                Ok(contacts_live.clone())
            })
            .await;
        assert!(matches!(settled, Settled::Done(Ok(ref v)) if v == &contacts_live));

        let disk = std::fs::read_to_string(&path).expect("read ledger file");
        for secret in [
            "relay-tok-secret-3296",
            "private-note-body-3296",
            "private-contact-phone-3296",
        ] {
            assert!(
                !disk.contains(secret),
                "excluded response detail `{secret}` must not be written to ledger file"
            );
        }
    }

    #[tokio::test]
    async fn row3296_torn_last_line_truncates_and_mid_file_damage_quarantines() {
        let dir = crate::test_support::TestTempDir::new("row3296-damage-recovery");
        let path = dir.path().join("external-ledger.jsonl");

        // Part 1: torn last line (crash mid-append, no trailing newline) is truncated,
        // preserving earlier settled receipts and allowing new requests.
        let ledger = GatewayLedger::open(path.clone());
        let first = ledger
            .run_local("k-valid", fingerprint(&create()), async {
                Ok(json!({"SessionCreated": {"session": {"id": "room-1"}}}))
            })
            .await;
        assert!(matches!(first, Settled::Done(Ok(_))));
        drop(ledger);

        {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap();
            file.write_all(br#"{"command_id":"k-torn","result":{"incomplete"#)
                .unwrap();
        }
        let after_torn = GatewayLedger::open(path.clone());
        let replayed = after_torn
            .run_local("k-valid", fingerprint(&create()), async {
                panic!("valid receipt before torn tail must replay without re-running")
            })
            .await;
        assert!(
            matches!(replayed, Settled::Done(Ok(_))),
            "valid receipt before torn tail must survive: {replayed:?}"
        );
        let next = after_torn
            .run_local("k-after-torn", fingerprint(&create()), async {
                Ok(json!({"SessionCreated": {"session": {"id": "room-2"}}}))
            })
            .await;
        assert!(
            matches!(next, Settled::Done(Ok(_))),
            "new request after torn tail truncation must succeed: {next:?}"
        );
        drop(after_torn);

        // Part 2: mid-file corruption is quarantined aside and a fresh ledger opens.
        let mut raw = std::fs::read_to_string(&path).unwrap();
        raw.insert_str(0, "corrupt-mid-file-line\n");
        std::fs::write(&path, raw).unwrap();
        let after_corrupt = GatewayLedger::open(path.clone());
        let fresh = after_corrupt
            .run_local("k-after-corrupt", fingerprint(&create()), async {
                Ok(json!({"SessionCreated": {"session": {"id": "room-3"}}}))
            })
            .await;
        assert!(
            matches!(fresh, Settled::Done(Ok(_))),
            "mid-file damage must quarantine the file and keep outside agents working: {fresh:?}"
        );
        let backups: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("external-ledger.jsonl.damaged-")
            })
            .collect();
        assert_eq!(
            backups.len(),
            1,
            "damaged ledger must be kept aside for inspection"
        );
    }

    #[tokio::test]
    async fn row3296_20kb_output_is_preserved_on_replay_and_gateway_status() {
        let dir = crate::test_support::TestTempDir::new("row3296-20kb-preserve");
        let path = dir.path().join("ledger.jsonl");
        let stdout_20kb = "o".repeat(20_000);
        let answer = json!({"ShellCommandCompleted": {"result": {
            "session_id": "room", "exit_code": 0, "stdout": stdout_20kb
        }}});
        let key_gw = key_for_grant("paired-key", "grant-a", "cmd-20kb-gw");
        let key_local = "local-20kb";

        let ledger = GatewayLedger::open(path.clone());
        let first_gw = ledger
            .run(
                &key_gw,
                fingerprint(&create()).with_gateway_grant("grant-a"),
                async { Ok(answer.clone()) },
            )
            .await;
        assert!(matches!(first_gw, Settled::Done(Ok(ref v)) if v == &answer));
        let first_local = ledger
            .run_local(key_local, fingerprint(&create()), async {
                Ok(answer.clone())
            })
            .await;
        assert!(matches!(first_local, Settled::Done(Ok(ref v)) if v == &answer));
        drop(ledger);

        let reopened = GatewayLedger::open(path);
        let replay_gw = reopened
            .run(
                &key_gw,
                fingerprint(&create()).with_gateway_grant("grant-a"),
                async { panic!("gateway 20KB receipt must replay without re-running") },
            )
            .await;
        assert!(
            matches!(replay_gw, Settled::Done(Ok(ref v)) if v == &answer),
            "20KB gateway replay must keep its full output, got: {replay_gw:?}"
        );
        let status_gw = reopened
            .status(&key_gw, "grant-a")
            .await
            .expect("status read must succeed");
        assert!(
            matches!(
                status_gw,
                crate::local::GatewayCommandStatus::Ran {
                    result: crate::local::GatewayCommandResult::Response(ref v)
                } if v == &answer
            ),
            "GetGatewayCommandStatus must return the full 20KB output, got: {status_gw:?}"
        );
        let replay_local = reopened
            .run_local(key_local, fingerprint(&create()), async {
                panic!("local 20KB receipt must replay without re-running")
            })
            .await;
        assert!(
            matches!(replay_local, Settled::Done(Ok(ref v)) if v == &answer),
            "20KB local replay must keep its full output, got: {replay_local:?}"
        );
    }

    #[tokio::test]
    async fn row3296_valid_last_line_without_newline_keeps_receipt_and_allows_clean_next_append() {
        let dir = crate::test_support::TestTempDir::new("row3296-no-trailing-nl");
        let path = dir.path().join("external-ledger.jsonl");

        let ledger = GatewayLedger::open(path.clone());
        let first = ledger
            .run_local("k-no-nl", fingerprint(&create()), async {
                Ok(json!({"SessionCreated": {"session": {"id": "room-1"}}}))
            })
            .await;
        assert!(matches!(first, Settled::Done(Ok(_))));
        drop(ledger);

        // Simulate a crash after writing the complete JSON record but before writing '\n'.
        let raw = std::fs::read_to_string(&path).unwrap();
        let trimmed = raw.trim_end_matches('\n');
        std::fs::write(&path, trimmed).unwrap();

        let after_first_restart = GatewayLedger::open(path.clone());
        let replayed = after_first_restart
            .run_local("k-no-nl", fingerprint(&create()), async {
                panic!("valid receipt lacking trailing newline must still replay")
            })
            .await;
        assert!(matches!(replayed, Settled::Done(Ok(_))));

        let second = after_first_restart
            .run_local("k-second", fingerprint(&create()), async {
                Ok(json!({"SessionCreated": {"session": {"id": "room-2"}}}))
            })
            .await;
        assert!(matches!(second, Settled::Done(Ok(_))));
        drop(after_first_restart);

        // Second restart must load both records cleanly without quarantining the ledger.
        let after_second_restart = GatewayLedger::open(path.clone());
        let replay_1 = after_second_restart
            .run_local("k-no-nl", fingerprint(&create()), async {
                panic!("first receipt must survive the second restart without quarantine")
            })
            .await;
        assert!(matches!(replay_1, Settled::Done(Ok(_))));
        let replay_2 = after_second_restart
            .run_local("k-second", fingerprint(&create()), async {
                panic!("second receipt must survive the second restart without quarantine")
            })
            .await;
        assert!(matches!(replay_2, Settled::Done(Ok(_))));
        let backups: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("external-ledger.jsonl.damaged-")
            })
            .collect();
        assert!(
            backups.is_empty(),
            "complete final line without newline must be healed, not quarantined later"
        );
    }

    #[tokio::test]
    async fn row3296_non_corruption_open_errors_fail_closed_without_quarantine() {
        // 1. Oversized .expired (> 50 MiB load limit) must fail closed without moving files.
        let dir = crate::test_support::TestTempDir::new("row3296-oversized-expired");
        let path = dir.path().join("external-ledger.jsonl");
        let ledger = GatewayLedger::open(path.clone());
        let first = ledger
            .run_local("k-keep", fingerprint(&create()), async {
                Ok(json!({"SessionCreated": {"session": {"id": "room-1"}}}))
            })
            .await;
        assert!(matches!(first, Settled::Done(Ok(_))));
        drop(ledger);

        let expired_path = path.with_extension("expired");
        let oversized = std::fs::File::create(&expired_path).unwrap();
        oversized.set_len(50 * 1024 * 1024 + 65).unwrap();
        drop(oversized);

        let failed = GatewayLedger::open(path.clone());
        let res = failed
            .run_local("k-after-oversized", fingerprint(&create()), async {
                panic!("fail-closed ledger must not execute commands")
            })
            .await;
        assert!(matches!(res, Settled::Unavailable(_)));
        assert!(
            path.exists(),
            "journal must not be quarantined on load limit"
        );
        assert!(
            expired_path.exists(),
            "oversized .expired must not be quarantined on load limit"
        );
        let backups: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".damaged-"))
            .collect();
        assert!(
            backups.is_empty(),
            "load-limit failure must not quarantine files: {backups:?}"
        );

        // 2. Non-regular-file OS error (directory at journal path) must fail closed without quarantine.
        let dir2 = crate::test_support::TestTempDir::new("row3296-dir-journal");
        let dir_journal = dir2.path().join("external-ledger.jsonl");
        std::fs::create_dir(&dir_journal).unwrap();
        let failed2 = GatewayLedger::open(dir_journal.clone());
        let res2 = failed2
            .run_local("k-dir", fingerprint(&create()), async {
                panic!("fail-closed ledger must not execute commands")
            })
            .await;
        assert!(matches!(res2, Settled::Unavailable(_)));
        assert!(
            dir_journal.is_dir(),
            "non-regular path must remain untouched on OS error"
        );
    }

    #[tokio::test]
    async fn row3296_corrupt_journal_preserves_healthy_expired_fence_and_mode_0600() {
        let dir = crate::test_support::TestTempDir::new("row3296-keep-expired");
        let path = dir.path().join("external-ledger.jsonl");
        let ledger = GatewayLedger::open_expiring(path.clone(), 0, 1);
        let first = ledger
            .run_local("k-expired", fingerprint(&create()), async {
                Ok(json!({"SessionCreated": {"session": {"id": "room-1"}}}))
            })
            .await;
        assert!(matches!(first, Settled::Done(Ok(_))));
        let second = ledger
            .run_local("k-second", fingerprint(&create()), async {
                Ok(json!({"SessionCreated": {"session": {"id": "room-2"}}}))
            })
            .await;
        assert!(matches!(second, Settled::Done(Ok(_))));
        drop(ledger);

        let expired_path = path.with_extension("expired");
        assert!(expired_path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&expired_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, ".expired file must be created with mode 0600");
        }

        // Corrupt only the journal; leave .expired intact.
        std::fs::write(&path, b"{not valid json}\n{\"still\":\"bad\"}\n").unwrap();

        let reopened = GatewayLedger::open_expiring(path.clone(), 0, 4);
        assert!(
            expired_path.exists(),
            "healthy .expired fence must remain in place when only journal is corrupt"
        );
        let expired_backups: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("external-ledger.expired.damaged-")
            })
            .collect();
        assert!(
            expired_backups.is_empty(),
            "healthy .expired must not be quarantined"
        );
        let replay_expired = reopened
            .run_local("k-expired", fingerprint(&create()), async {
                panic!("expired command_id must remain fenced after journal-only quarantine")
            })
            .await;
        assert!(matches!(replay_expired, Settled::OutcomeUnknown));
        let fresh = reopened
            .run_local("k-fresh", fingerprint(&create()), async {
                Ok(json!({"SessionCreated": {"session": {"id": "room-3"}}}))
            })
            .await;
        assert!(matches!(fresh, Settled::Done(Ok(_))));
    }

    #[tokio::test]
    async fn row3296_wait_drops_execute_future_before_awaiting_in_flight_leader() {
        struct DropFlag(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let dir = crate::test_support::TestTempDir::new("row3296-wait-drops-exec");
        let ledger = Arc::new(GatewayLedger::open(
            dir.path().join("external-ledger.jsonl"),
        ));
        let (entered, release) = ledger.pause_next_dispatch_for_test().await;

        let leader_ledger = Arc::clone(&ledger);
        let leader = tokio::spawn(async move {
            leader_ledger
                .run_local("k-dup", fingerprint(&create()), async {
                    Ok(json!({"SessionCreated": {"session": {"id": "room-1"}}}))
                })
                .await
        });
        entered.await.expect("leader should pause before dispatch");

        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let waiter_dropped = Arc::clone(&dropped);
        let waiter_ledger = Arc::clone(&ledger);
        let waiter = tokio::spawn(async move {
            let guard = DropFlag(waiter_dropped);
            waiter_ledger
                .run_local("k-dup", fingerprint(&create()), async move {
                    let _keep = guard;
                    panic!("duplicate waiter must never run execute")
                })
                .await
        });

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while !dropped.load(Ordering::SeqCst) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "waiter must drop its execute future before awaiting the leader"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        let _ = release.send(());
        let leader_res = leader.await.unwrap();
        let waiter_res = waiter.await.unwrap();
        assert!(matches!(leader_res, Settled::Done(Ok(_))));
        assert!(matches!(waiter_res, Settled::Done(Ok(_))));
    }
}

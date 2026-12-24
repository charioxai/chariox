//! Due-wake reads and delivery outcomes on the sole durable writer. Wake
//! registration itself composes with App state in `app_state`.
use super::{DurableKernelStateStore, DurableWriterRequest};
use chariox_app_runtime::managed_state::{self, DueWake, StateError, WakeFailureOutcome};
use rusqlite::Connection;
use std::sync::{mpsc, Arc};

const APP_WAKE_CLOCK_RECHECK_MS: u64 = 30_000;
const APP_WAKE_ERROR_RETRY_MS: u64 = 5_000;

/// Wall-clock jump guard when a durable App wake is scheduled in the future.
#[cfg(any(test, feature = "test-support"))]
const SCHEDULED_APP_WAKE_RECHECK_MS: u64 = 5_000;
/// Idle fallback recheck when no durable App wake is scheduled (`app_wake_changed`
/// still wakes the scheduler immediately on any schedule mutation).
#[cfg(any(test, feature = "test-support"))]
const IDLE_APP_WAKE_RECHECK_MS: u64 = 30_000;
/// Retry cadence when reading the next durable App wake transiently fails.
#[cfg(any(test, feature = "test-support"))]
const ERROR_APP_WAKE_RETRY_MS: u64 = 1_000;

#[cfg(any(test, feature = "test-support"))]
fn app_wake_wait_ms(next: Option<Result<Option<u64>, StateError>>, now: u64) -> Option<u64> {
    match next {
        Some(Ok(Some(due))) if due <= now => None,
        Some(Ok(Some(due))) => Some(due.saturating_sub(now).min(SCHEDULED_APP_WAKE_RECHECK_MS)),
        Some(Ok(None)) => Some(IDLE_APP_WAKE_RECHECK_MS),
        Some(Err(_)) | None => Some(ERROR_APP_WAKE_RETRY_MS),
    }
}

pub enum AppWakeOperation {
    Due {
        now_ms: u64,
        limit: usize,
    },
    Delivered(DueWake),
    /// Retried later, or dropped after the last attempt; the App's log
    /// records why either way.
    Failed {
        wake: DueWake,
        now_ms: u64,
        reason: String,
    },
    Postponed {
        wake: DueWake,
        until_ms: u64,
    },
}

#[derive(Debug, PartialEq)]
pub enum AppWakeOutcome {
    Due(Vec<DueWake>),
    Recorded,
}

pub struct AppWakeRequest {
    operation: AppWakeOperation,
    wake_changed: Arc<tokio::sync::Notify>,
    response: mpsc::Sender<Result<AppWakeOutcome, StateError>>,
}
impl std::fmt::Debug for AppWakeRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AppWakeRequest(..)")
    }
}

impl DurableKernelStateStore {
    /// Due work keeps a worker busy through delivery/settlement, including the
    /// interval before its lease is touched. Fail closed if storage is unhealthy.
    pub fn has_due_app_wakes(&self, owner: &str, installation: &str, now_ms: u64) -> bool {
        (|| {
            self.require_writer_healthy().ok()?;
            let connection = self.lock_connection("durable_state.busy_app_wake").ok()?;
            connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM app_wakes WHERE owner_id=?1
                 AND installation_id=?2 AND next_attempt_at_ms<=?3)",
                    rusqlite::params![owner, installation, now_ms.min(i64::MAX as u64) as i64],
                    |row| row.get::<_, bool>(0),
                )
                .ok()
        })()
        .unwrap_or(true)
    }

    /// Wait for the durable deadline or a committed schedule change. The one
    /// scheduler parks without polling when no wake is scheduled, and rechecks
    /// wall time periodically while a wake is armed so a clock correction cannot
    /// strand a monotonic sleep (#764).
    pub async fn wait_for_app_wake(&self) {
        loop {
            let notified = self.app_wake_changed.notified();
            tokio::pin!(notified);
            // Register interest before reading SQLite so a wake committed
            // while the blocking read is in flight cannot be missed.
            notified.as_mut().enable();
            #[cfg(any(test, feature = "test-support"))]
            self.app_wake_poll_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            let store = self.clone();
            let next = tokio::task::spawn_blocking(move || {
                store
                    .require_writer_healthy()
                    .map_err(|_| StateError::Corrupt)?;
                let connection = store
                    .lock_connection("durable_state.next_app_wake")
                    .map_err(|_| StateError::Corrupt)?;
                managed_state::next_wake_at_ms(&connection, crate::session::unix_epoch_ms())
            })
            .await;
            let now = crate::session::unix_epoch_ms();
            match next {
                Ok(Ok(Some(due))) if due <= now => return,
                Ok(Ok(Some(due))) => {
                    let delay_ms = due.saturating_sub(now).min(APP_WAKE_CLOCK_RECHECK_MS);
                    tokio::select! {
                        _ = notified => {},
                        _ = tokio::time::sleep(std::time::Duration::from_millis(delay_ms)) => {},
                    }
                }
                Ok(Ok(None)) => {
                    notified.await;
                }
                Err(_) | Ok(Err(_)) => {
                    tokio::select! {
                        _ = notified => {},
                        _ = tokio::time::sleep(std::time::Duration::from_millis(APP_WAKE_ERROR_RETRY_MS)) => {},
                    }
                }
            }
        }
    }

    pub fn app_wakes(
        &self,
        operation: AppWakeOperation,
    ) -> Result<AppWakeOutcome, StateError> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::AppWake(Box::new(AppWakeRequest {
                operation,
                wake_changed: self.app_wake_changed.clone(),
                response,
            })))
            .map_err(|_| StateError::Corrupt)?;
        crate::durable_state::await_writer_response(receiver).map_err(|_| StateError::Corrupt)?
    }
}

pub fn execute(connection: &mut Connection, request: AppWakeRequest) {
    let changes_schedule = matches!(
        request.operation,
        AppWakeOperation::Failed { .. } | AppWakeOperation::Postponed { .. }
    );
    let result = match request.operation {
        AppWakeOperation::Due { now_ms, limit } => {
            managed_state::due_wakes(connection, now_ms, limit).map(AppWakeOutcome::Due)
        }
        AppWakeOperation::Delivered(wake) => {
            managed_state::complete_wake(connection, &wake).map(|()| AppWakeOutcome::Recorded)
        }
        AppWakeOperation::Failed {
            wake,
            now_ms,
            reason,
        } => failed(connection, &wake, now_ms, &reason),
        AppWakeOperation::Postponed { wake, until_ms } => {
            managed_state::postpone_wake(connection, &wake, until_ms)
                .map(|()| AppWakeOutcome::Recorded)
        }
    };
    if result.is_ok() && changes_schedule {
        request.wake_changed.notify_one();
    }
    let _ = request.response.send(result);
}

fn failed(
    connection: &mut Connection,
    wake: &DueWake,
    now_ms: u64,
    reason: &str,
) -> Result<AppWakeOutcome, StateError> {
    let transaction = connection.transaction()?;
    let outcome = managed_state::defer_wake(&transaction, wake, now_ms)?;
    let mut fields = serde_json::Map::new();
    fields.insert("wake_id".into(), wake.wake.id.clone().into());
    fields.insert("revision".into(), wake.wake.revision.clone().into());
    fields.insert("due_at_ms".into(), wake.wake.due_at_ms.into());
    fields.insert("attempt".into(), (wake.attempts + 1).into());
    fields.insert("reason".into(), reason.into());
    super::app_logs::append_kernel_notice_in(
        &transaction,
        &wake.owner_id,
        &wake.installation_id,
        now_ms,
        match outcome {
            WakeFailureOutcome::Retried => "A due wake failed; it will be retried",
            WakeFailureOutcome::Dropped => "A due wake failed too often and was dropped",
            WakeFailureOutcome::Obsolete => {
                "A failed wake was cancelled or replaced; no retry was scheduled"
            }
        },
        fields,
    )?;
    transaction.commit()?;
    Ok(AppWakeOutcome::Recorded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_wake_wait_backs_off_when_idle_and_honors_exact_near_deadlines() {
        let now = 1_000_000;
        assert_eq!(app_wake_wait_ms(Some(Ok(Some(now))), now), None);
        assert_eq!(app_wake_wait_ms(Some(Ok(Some(now - 5))), now), None);
        assert_eq!(app_wake_wait_ms(Some(Ok(Some(now + 400))), now), Some(400));
        assert_eq!(
            app_wake_wait_ms(Some(Ok(Some(now + 60_000))), now),
            Some(SCHEDULED_APP_WAKE_RECHECK_MS)
        );
        assert_eq!(
            app_wake_wait_ms(Some(Ok(None)), now),
            Some(IDLE_APP_WAKE_RECHECK_MS)
        );
        assert_eq!(
            app_wake_wait_ms(Some(Err(StateError::Corrupt)), now),
            Some(ERROR_APP_WAKE_RETRY_MS)
        );
        assert_eq!(app_wake_wait_ms(None, now), Some(ERROR_APP_WAKE_RETRY_MS));
    }
}

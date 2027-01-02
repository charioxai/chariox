//! Reuse the command-result journal for durable reservations and guarded LRU retention.
use super::*;

#[derive(Debug, thiserror::Error)]
#[error("at-most-once receipt capacity reached")]
pub struct ReceiptCapacityError;

/// OS ENOMEM is also OutOfMemory, but must never authorize a control effect.
pub fn is_receipt_capacity_error(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|error| error.is::<ReceiptCapacityError>())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "corrupt at-most-once receipt storage (journal={journal_corrupt}, expired={expired_corrupt})"
)]
pub struct AtMostOnceCorruptionError {
    pub journal_corrupt: bool,
    pub expired_corrupt: bool,
}

pub fn at_most_once_corruption_error(error: &io::Error) -> Option<AtMostOnceCorruptionError> {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<AtMostOnceCorruptionError>())
        .copied()
}

#[derive(Debug, thiserror::Error)]
#[error("receipt expired")]
struct ReceiptExpiredError;

pub fn is_receipt_expired_error(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|error| error.is::<ReceiptExpiredError>())
}

impl CommandFingerprint {
    pub fn with_gateway_grant(mut self, grant_id: &str) -> Self {
        self.gateway_grant = Some(grant_id.to_owned());
        self
    }

    pub fn for_app_control(command: &KernelCommand, request: &LocalDaemonRequest) -> Self {
        use sha2::{Digest, Sha256};
        let mut fingerprint = Self::from_command_and_request(command, request);
        // Bind receipts to authenticated caller and steer content across reconnects.
        fingerprint.source = serde_json::json!({
            "source": command.source,
            "caller": command.caller,
            "request": format!("{:x}", Sha256::digest(receipt_request_bytes(command, request))),
        })
        .to_string();
        fingerprint
    }
}

pub enum ReceiptStatus {
    Missing,
    Pending,
    Recorded(Option<Value>),
    Expired,
    Inaccessible,
}

impl CommandResultCache {
    /// A status read doesn't add a waiter or renew the receipt's retention.
    pub async fn receipt_status(&self, command_id: &str, grant_id: &str) -> ReceiptStatus {
        let retention = self.receipt_retention.lock().await;
        if retention.contains(command_id) {
            return ReceiptStatus::Expired;
        }
        match self.results.lock().await.get(command_id) {
            None => ReceiptStatus::Missing,
            Some(CommandResultEntry::Pending { fingerprint, .. })
                if fingerprint.gateway_grant.as_deref() == Some(grant_id) =>
            {
                ReceiptStatus::Pending
            }
            Some(CommandResultEntry::Completed(cached))
                if cached.fingerprint.gateway_grant.as_deref() == Some(grant_id) =>
            {
                ReceiptStatus::Recorded(*cached.response_value())
            }
            Some(_) => ReceiptStatus::Inaccessible,
        }
    }

    pub async fn has_reserved(&self, command_id: &str) -> bool {
        let retention = self.receipt_retention.lock().await;
        retention.contains(command_id) || self.results.lock().await.contains_key(command_id)
    }

    /// Whether `response` fits the one record its receipt is stored in; otherwise the most
    /// bytes a response of this request may have, so the caller can say why it was refused.
    pub fn receipt_room(
        command_id: &str,
        fingerprint: &CommandFingerprint,
        response: &Value,
    ) -> Result<(), u64> {
        let cap = COMMAND_RESULT_CACHE_MAX_PERSISTED_RECORD_BYTES;
        let record = PersistentCommandResult {
            command_id: command_id.to_string(),
            completed_at_ms: crate::session::unix_epoch_ms(),
            result: CachedCommandResult {
                response: serialized_response(&Some(response.clone())),
                error: None,
                fingerprint: fingerprint.clone(),
                completed_at_ms: crate::session::unix_epoch_ms(),
            },
        };
        let bytes = persistent_result_jsonl_bytes(&record).unwrap_or(u64::MAX);
        if bytes <= cap {
            return Ok(());
        }
        let own = serde_json::to_vec(response).map_or(0, |bytes| bytes.len() as u64);
        let overhead = bytes.saturating_sub(own);
        Err(cap.saturating_sub(overhead))
    }

    /// No result is visible until its final receipt has been appended and synced.
    pub async fn complete_at_most_once(
        &self,
        command_id: String,
        fingerprint: CommandFingerprint,
        response: Value,
        interrupted_response: Value,
    ) -> io::Result<()> {
        let _retention = self.receipt_retention.lock().await;
        let now = crate::session::unix_epoch_ms();
        let completed_at_ms = match self.results.lock().await.get(&command_id) {
            Some(CommandResultEntry::Pending { accepted_at_ms, .. }) => now.max(*accepted_at_ms),
            Some(CommandResultEntry::Completed(result)) => now.max(result.completed_at_ms),
            None => now,
        };
        let mut cached = CachedCommandResult {
            response: serialized_response(&Some(response)),
            error: None,
            fingerprint,
            completed_at_ms,
        };
        // Strip private call/message words before measuring, persisting, or publishing
        // the replay receipt; live callers already hold their own response value.
        cached.drop_private_words();
        let record = PersistentCommandResult {
            command_id: command_id.clone(),
            completed_at_ms: cached.completed_at_ms,
            result: cached.clone(),
        };
        let settled = match persistent_result_jsonl_bytes(&record) {
            Err(error) => Err(error),
            Ok(bytes) if bytes > COMMAND_RESULT_CACHE_MAX_PERSISTED_RECORD_BYTES => {
                Err(io::Error::other("oversized at-most-once settlement"))
            }
            Ok(_) => {
                self.persist_completed_result(command_id.clone(), cached.clone())
                    .await
            }
        };
        if settled.is_err() {
            // Acceptance remains durable. Never expose an uncommitted success,
            // and never redispatch the effect after an ambiguous settlement.
            cached.response = serialized_response(&Some(interrupted_response));
        }
        self.publish_completed_result(&command_id, &cached).await;
        self.apply_retention_to_completed_results(
            &command_id,
            cached_command_result_memory_bytes(&command_id, &cached),
        )
        .await;
        settled
    }

    pub async fn reserve_at_most_once(
        &self,
        command_id: &str,
        fingerprint: &CommandFingerprint,
        interrupted_response: Value,
    ) -> io::Result<CommandReservation> {
        if !self.retention.at_most_once {
            return Err(io::Error::other(
                "at-most-once reservation requires durable persistence",
            ));
        }
        let mut retention = self.receipt_retention.lock().await;
        if retention.contains(command_id) {
            return Err(io::Error::other(ReceiptExpiredError));
        }
        let mut results = self.results.lock().await;
        match results.get_mut(command_id) {
            Some(CommandResultEntry::Completed(cached)) => {
                if cached.fingerprint != *fingerprint {
                    return Ok(CommandReservation::Conflict(
                        CommandConflictDetail::from_completed(cached),
                    ));
                }
                let cached = cached.clone();
                drop(results);
                // Preserve the completion age but persist the access order for LRU
                // across restarts. Touching a receipt never extends its age window.
                self.persist_completed_result(command_id.into(), cached.clone())
                    .await?;
                let mut order = self.order.lock().await;
                order.retain(|id| id != command_id);
                order.push_back(command_id.into());
                let (tx, rx) = oneshot::channel();
                let _ = tx.send(cached);
                return Ok(CommandReservation::Wait(rx));
            }
            Some(CommandResultEntry::Pending {
                fingerprint: prior,
                accepted_at_ms,
                waiters,
            }) => {
                if prior != fingerprint {
                    return Ok(CommandReservation::Conflict(
                        CommandConflictDetail::from_pending(prior, *accepted_at_ms),
                    ));
                }
                let (tx, rx) = oneshot::channel();
                waiters.push(tx);
                return Ok(CommandReservation::Wait(rx));
            }
            None => {}
        }
        if results.len() >= self.retention.max_entries {
            drop(results);
            self.evict_expired_receipt(&mut retention).await?;
            results = self.results.lock().await;
        }
        let persistence = self
            .persistence
            .as_ref()
            .ok_or_else(|| io::Error::other("at-most-once receipts require persistence"))?;
        let cached = CachedCommandResult {
            response: serialized_response(&Some(interrupted_response)),
            error: None,
            completed_at_ms: crate::session::unix_epoch_ms(),
            fingerprint: fingerprint.clone(),
        };
        // Even an ambiguous write failure must block redispatch in this process.
        results.insert(
            command_id.into(),
            CommandResultEntry::Completed(cached.clone()),
        );
        {
            let mut order = self.order.lock().await;
            order.retain(|id| id != command_id);
            order.push_back(command_id.into());
        }
        let _guard = persistence.io_lock.lock().await;
        if let Some(parent) = persistence.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let record = PersistentCommandResult {
            command_id: command_id.into(),
            completed_at_ms: cached.completed_at_ms,
            result: cached.clone(),
        };
        append_persistent_result(&persistence.path, &record)?;
        fs::OpenOptions::new()
            .write(true)
            .open(&persistence.path)?
            .sync_all()?;
        if let Some(parent) = persistence.path.parent() {
            fs::File::open(parent)?.sync_all()?;
        }
        results.insert(
            command_id.into(),
            CommandResultEntry::Pending {
                fingerprint: fingerprint.clone(),
                accepted_at_ms: cached.completed_at_ms,
                waiters: Vec::new(),
            },
        );
        Ok(CommandReservation::Dispatch)
    }
}

//! Serialize HTTP enqueueing with the existing installation/signer writer.
//! The transaction holds no mutation except a protected effect's approval
//! spend, which commits before the effect's task exists.
use super::{DurableKernelStateStore, DurableWriterCustomOp, DurableWriterHealth};
use crate::runtime::app_http::{HttpError, HttpJob};
use rusqlite::{Connection, TransactionBehavior};

#[derive(Debug)]
struct AppHttpWriteOp(HttpJob);

impl DurableWriterCustomOp for AppHttpWriteOp {
    fn execute(
        self: Box<Self>,
        connection: &mut Connection,
        _health: &DurableWriterHealth,
    ) -> bool {
        execute(connection, self.0);
        false
    }
}

pub(crate) trait DurableStoreAppHttpExt {
    fn enqueue_app_http(&self, job: HttpJob);
}

impl DurableStoreAppHttpExt for DurableKernelStateStore {
    fn enqueue_app_http(&self, job: HttpJob) {
        // On a closed writer, dropping the typed job closes its one response.
        // No transport operation has started and no alternate writer is used.
        let _ = self.enqueue_custom_write(Box::new(AppHttpWriteOp(job)));
    }
}

pub(super) fn execute(connection: &mut Connection, job: HttpJob) {
    match connection.transaction_with_behavior(TransactionBehavior::Immediate) {
        Ok(transaction) => {
            job.submit(&transaction);
            drop(transaction);
        }
        Err(_) => job.reject(HttpError::Busy),
    }
}

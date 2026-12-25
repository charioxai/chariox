//! Stage bounded private-file bytes outside the durable writer; publish only
//! inside its current installation/signer fence. No host paths or file grants.
use super::app_operation_budget::AppOperationBudget;
use crate::durable_state::{app_files::AppFileError, DurableKernelStateStore};
use base64::{engine::general_purpose::STANDARD, Engine};
use chariox_app_runtime::{
    app_outbox::EventCatalog,
    wire::RemoteError,
    worker_peer::BrokerRequest,
    worker_process::{PrivateData, PrivateDataError, DATA_QUOTA_BYTES},
};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::Semaphore;

#[derive(Clone)]
pub struct AppFilesBroker {
    store: DurableKernelStateStore,
    owner: String,
    catalog: Arc<EventCatalog>,
    admission: Arc<Semaphore>,
    data: PrivateData,
    #[cfg(any(test, feature = "test-support"))]
    budget_observer: Option<Arc<dyn Fn() + Send + Sync>>,
    #[cfg(any(test, feature = "test-support"))]
    publication_fault: Option<Arc<crate::durable_state::app_files::TestPublicationFault>>,
    #[cfg(any(test, feature = "test-support"))]
    panic_after_publish: bool,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Replace {
    path: String,
    contents_base64: String,
}
impl AppFilesBroker {
    pub fn new(
        store: DurableKernelStateStore,
        owner: String,
        catalog: Arc<EventCatalog>,
        admission: Arc<Semaphore>,
        data: PrivateData,
    ) -> Self {
        Self {
            store,
            owner,
            catalog,
            admission,
            data,
            #[cfg(any(test, feature = "test-support"))]
            budget_observer: None,
            #[cfg(any(test, feature = "test-support"))]
            publication_fault: None,
            #[cfg(any(test, feature = "test-support"))]
            panic_after_publish: false,
        }
    }
    pub async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
        let budget = AppOperationBudget::from_broker(&request);
        #[cfg(any(test, feature = "test-support"))]
        let budget = match &self.budget_observer {
            Some(observe) => budget.fixture_observe_checks(observe.clone()),
            None => budget,
        };
        budget
            .check()
            .map_err(|_| error("APP_OPERATION_STOPPED", false))?;
        if request.method != "files.atomic_replace" {
            return Err(error("METHOD_UNAVAILABLE", false));
        }
        let params: Replace =
            serde_json::from_value(request.params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        if params.contents_base64.len() > (512_usize * 1024).div_ceil(3) * 4 {
            return Err(error("INVALID_ARGUMENT", false));
        }
        let bytes = STANDARD
            .decode(params.contents_base64)
            .map_err(|_| error("INVALID_ARGUMENT", false))?;
        if bytes.len() > 512 * 1024 {
            return Err(error("INVALID_ARGUMENT", false));
        }
        let bytes_written = bytes.len();
        let permit = self
            .admission
            .clone()
            .try_acquire_owned()
            .map_err(|_| error("APP_BUSY", true))?;
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            // Admission/preparation remain owned if the awaiting SDK caller is cancelled.
            let _permit = permit;
            budget.check()?;
            let staged = service.data.prepare_replace(&params.path, &bytes)?;
            budget.check()?;
            #[cfg(any(test, feature = "test-support"))]
            if let Some(fault) = service.publication_fault {
                let result = service.store.fixture_publish_app_file(
                    &service.owner,
                    service.catalog,
                    staged,
                    budget,
                    fault,
                );
                if result.is_ok() && service.panic_after_publish {
                    panic!("fixture lost blocking-task completion after file publication");
                }
                return result;
            }
            service
                .store
                .publish_app_file(&service.owner, service.catalog, staged, budget)
        })
        .await
        .map_err(|_| error("APP_FILE_OUTCOME_UNCERTAIN", false))?
        .map_err(file_failure)?;
        Ok(serde_json::json!({"bytesWritten":bytes_written}))
    }
}
#[cfg(test)]
mod tests;
pub fn file_failure(failure: AppFileError) -> RemoteError {
    match failure {
        AppFileError::File(PrivateDataError::OutcomeUncertain) => {
            error("APP_FILE_OUTCOME_UNCERTAIN", false)
        }
        AppFileError::File(PrivateDataError::Invalid) => error("INVALID_ARGUMENT", false),
        AppFileError::File(PrivateDataError::StorageFull) => storage_full(),
        AppFileError::Stopped(_) => error("APP_OPERATION_STOPPED", false),
        AppFileError::Catalog(_) => error("APP_STALE", false),
        _ => error("APP_FILE_UNAVAILABLE", false),
    }
}
/// The installation's private data volume refused a write for space. Not
/// retryable: only deleting App data frees it.
pub fn storage_full() -> RemoteError {
    RemoteError {
        code: "APP_STORAGE_FULL".into(),
        message: format!(
            "App data storage is full ({} MiB quota); delete App data to free space",
            DATA_QUOTA_BYTES / (1024 * 1024)
        ),
        retryable: Some(false),
    }
}
fn error(code: &str, retryable: bool) -> RemoteError {
    let message = match code {
        "APP_FILE_OUTCOME_UNCERTAIN" => {
            "Private file publication may have completed; inspect it before retrying"
        }
        "APP_BUSY" => "App operation limit reached",
        "INVALID_ARGUMENT" => "Invalid private file replacement",
        "APP_STALE" => "App installation authority changed",
        _ => "Private file operation did not complete",
    };
    RemoteError {
        code: code.into(),
        message: message.into(),
        retryable: Some(retryable),
    }
}

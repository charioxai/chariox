//! HTTP namespace on the existing worker peer. Current authority is checked
//! by the durable writer before every socket start or stream operation enqueue.
use super::{
    account::AccountVault, decode, policy::AppHttpPolicy, streams::HttpStreams, HttpError,
    HttpLimits,
};
use crate::durable_state::app_validations::EffectReceipt;
use crate::{
    durable_state::{app_http::DurableStoreAppHttpExt as _, DurableKernelStateStore},
    runtime::app_operation_budget::AppOperationBudget,
};
use chariox_app_package::VerifiedApp;
use chariox_app_runtime::worker_peer::ResponsePublication;
use chariox_app_runtime::{
    app_catalog::AppCatalog, wire::RemoteError, worker_peer::BrokerRequest,
    worker_process::PrivateData,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::{runtime::Handle, sync::Semaphore};

pub(crate) struct HttpContext {
    pub(crate) limits: Arc<HttpLimits>,
    pub(crate) runtime: Handle,
    pub(crate) vault: Arc<dyn AccountVault>,
}
#[derive(Clone)]
pub(crate) struct AppHttpBroker {
    publications: Arc<Mutex<Publications>>,
    store: DurableKernelStateStore,
    owner: String,
    policy: Arc<AppHttpPolicy>,
    vault: Arc<dyn AccountVault>,
    streams: HttpStreams,
    admission: Arc<Semaphore>,
}
struct Publications {
    closed: bool,
    pending: BTreeMap<String, Box<dyn ResponsePublication>>,
}
impl AppHttpBroker {
    pub(crate) fn new(
        store: DurableKernelStateStore,
        owner: String,
        catalog: Arc<AppCatalog>,
        package: &impl VerifiedApp,
        data: PrivateData,
        admission: Arc<Semaphore>,
        context: HttpContext,
    ) -> super::Result<Self> {
        let policy = Arc::new(AppHttpPolicy::compile(package, catalog.clone())?);
        let vault = context.vault.clone();
        let redirects = super::redirect_log::app_log(
            store.clone(),
            owner.clone(),
            catalog.installation_id().to_owned(),
        );
        let streams = HttpStreams::new(
            owner.clone(),
            catalog,
            data,
            context.limits,
            context.runtime,
            redirects,
        )?;
        Ok(Self {
            publications: Arc::new(Mutex::new(Publications {
                closed: false,
                pending: BTreeMap::new(),
            })),
            store,
            owner,
            policy,
            vault,
            streams,
            admission,
        })
    }
    #[cfg(test)]
    pub(crate) fn fixture_network(&self, fixture: Arc<super::fixture::NetworkFixture>) {
        self.streams.fixture_network(fixture);
    }
    pub(crate) fn take_response_guard(&self, id: &str) -> Option<Box<dyn ResponsePublication>> {
        self.publications
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pending
            .remove(id)
    }
    pub(crate) fn begin_draining(&self) {
        let pending = {
            let mut publications = self
                .publications
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            publications.closed = true;
            std::mem::take(&mut publications.pending)
        };
        drop(pending);
        self.streams.begin_draining();
    }
    pub(crate) async fn drain(&self) {
        self.streams.join().await;
    }
    pub(crate) async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
        if !matches!(
            request.method.as_str(),
            "http.open" | "http.write" | "http.headers" | "http.read" | "http.cancel"
        ) {
            return Err(error("METHOD_UNAVAILABLE", "HTTP method is unavailable"));
        }
        let request_id = request.id.clone();
        let budget = AppOperationBudget::from_broker(&request);
        budget.check().map_err(|_| remote(HttpError::Cancelled))?;
        let command = decode::command(&request.method, request.params).map_err(remote)?;
        if let decode::Command::Cancel(id) = command {
            // Cleanup needs no new authority/admission; a stale or saturated App
            // must still be able to stop its own epoch's stream. Never crosses
            // the per-worker map and never exposes another worker's handles.
            return match self.streams.cancel(&id) {
                Ok(()) | Err(HttpError::Invalid | HttpError::Cancelled) => Ok(Value::Null),
                Err(failure) => Err(remote(failure)),
            };
        }
        // This waits only for an already completed operation's frame callback;
        // actual concurrent I/O returns Busy. Peer handler admission bounds
        // these metadata waiters, while the prior guard still owns shared8.
        self.streams
            .await_publication(&command, request.deadline, request.cancellation.clone())
            .await
            .map_err(remote)?;
        let permit = self
            .admission
            .clone()
            .try_acquire_owned()
            .map_err(|_| remote(HttpError::Busy))?;
        let broker = self.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            let catalog = broker.policy.catalog().clone();
            // Reads the approval; the writer spends it (see `HttpJob::submit`).
            let approved = |action: &str, operation: &str| {
                let mut receipt = EffectReceipt {
                    owner: broker.owner.clone(),
                    installation: catalog.installation_id().to_owned(),
                    generation: catalog.generation(),
                    action: action.to_owned(),
                    operation_id: operation.to_owned(),
                    digest: String::new(),
                };
                let operation = broker
                    .store
                    .approved_app_validation(&receipt, crate::session::unix_epoch_ms())
                    .map_err(|_| HttpError::Busy)?
                    .ok_or(HttpError::ValidationRequired)?;
                receipt.digest = operation.digest;
                Ok((operation.parameters, receipt))
            };
            let accounts = super::account::Accounts {
                store: &broker.store,
                owner: &broker.owner,
                installation: catalog.installation_id(),
                vault: Arc::clone(&broker.vault),
            };
            let (job, receiver) = broker.streams.job(
                &broker.policy,
                command,
                budget,
                request.deadline,
                request.cancellation,
                permit,
                &approved,
                &accounts,
            )?;
            broker.store.enqueue_app_http(job);
            Ok::<_, HttpError>(receiver)
        })
        .await
        .map_err(|_| {
            error(
                "APP_HTTP_OUTCOME_UNCERTAIN",
                "HTTP operation completion is unknown; do not replay body data",
            )
        })?
        .map_err(remote)?;
        let reply = prepared
            .await
            .map_err(|_| {
                error(
                    "APP_HTTP_OUTCOME_UNCERTAIN",
                    "HTTP operation completion is unknown; do not replay body data",
                )
            })?
            .map_err(remote)?;
        let (value, guard) = reply.into_publication();
        if let Some(guard) = guard {
            let mut publications = self
                .publications
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if publications.closed
                || publications.pending.len() >= 16
                || publications.pending.contains_key(&request_id)
            {
                drop(publications);
                drop(guard);
                return Err(remote(HttpError::Cancelled));
            }
            publications.pending.insert(request_id, guard);
        }
        Ok(value)
    }
}
fn remote(failure: HttpError) -> RemoteError {
    let (code, message) = match failure {
        HttpError::Invalid => ("INVALID_ARGUMENT", "Invalid HTTP operation"),
        HttpError::Destination => (
            "APP_HTTP_DESTINATION_DENIED",
            "HTTP destination is not permitted",
        ),
        HttpError::ConnectionAuthority => (
            "APP_HTTP_CONNECTION_UNSUPPORTED",
            "Opaque connection authority is not available for this HTTP operation",
        ),
        HttpError::AccountRequired => (
            "APP_HTTP_ACCOUNT_REQUIRED",
            "This destination is reached with an account: pass connection-id `account:<label>`",
        ),
        HttpError::AccountUnknown => (
            "APP_HTTP_ACCOUNT_UNKNOWN",
            "The owner has not bound this account to the App; ask them to bind it in the App's permissions",
        ),
        HttpError::RouteNotDeclared => (
            "APP_HTTP_ROUTE_NOT_DECLARED",
            "This method and path are not in the App's signed route table",
        ),
        HttpError::AccountNotAllowed => (
            "APP_HTTP_ACCOUNT_NOT_ALLOWED",
            "The owner allows this account less authority than this call needs",
        ),
        HttpError::AccountUnavailable => (
            "APP_HTTP_ACCOUNT_UNAVAILABLE",
            "The account's Vault entry could not be read; unlock the Vault or bind the account again",
        ),
        HttpError::ProtectedEffect => (
            "APP_HTTP_EFFECT_UNSUPPORTED",
            "Protected HTTP effects require kernel effect authorization",
        ),
        HttpError::ValidationRequired => (
            "VALIDATION_REQUIRED",
            "This protected action needs an unused human approval for exactly this operation",
        ),
        HttpError::Provenance => ("APP_STALE", "App installation authority changed"),
        HttpError::Limit => ("APP_HTTP_LIMIT", "HTTP resource limit reached"),
        HttpError::Cancelled => ("APP_OPERATION_STOPPED", "HTTP operation was cancelled"),
        HttpError::Deadline => ("APP_DEADLINE", "HTTP operation deadline expired"),
        HttpError::Busy => (
            "APP_BUSY",
            "HTTP operation is already in progress or capacity is occupied",
        ),
        HttpError::Network => ("APP_HTTP_NETWORK", "HTTP transport did not complete"),
        HttpError::Tls => (
            "APP_HTTP_TLS",
            "HTTPS handshake failed: the destination's certificate or TLS settings were not accepted",
        ),
        HttpError::OutcomeUncertain => (
            "APP_HTTP_OUTCOME_UNCERTAIN",
            "The approved effect was sent but its reply was lost; it may have taken effect. Check its outcome before requesting a new approval",
        ),
        HttpError::RedirectUnrecorded => (
            "APP_HTTP_REDIRECT_UNRECORDED",
            "The redirect was not followed because the kernel could not record it in the App log; try the call again",
        ),
        HttpError::AnswerNotText => (
            "APP_HTTP_ANSWER_NOT_TEXT",
            "An account's answer must be text (JSON, a diff, a log); this one is not, so it was not handed on. Fetch binary files without the account",
        ),
    };
    error(code, message)
}
fn error(code: &str, message: &str) -> RemoteError {
    RemoteError {
        code: code.into(),
        message: message.into(),
        retryable: Some(false),
    }
}

#[cfg(test)]
mod tests;

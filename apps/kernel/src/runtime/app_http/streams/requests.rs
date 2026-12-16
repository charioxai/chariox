//! Typed work admitted by the one durable writer; no arbitrary App callbacks.
use super::*;
use crate::durable_state::app_validations::EffectReceipt;
use crate::runtime::app_http::{
    account::{Accounts, DeferredAccountAuth},
    decode::Command,
    encode,
    policy::AppHttpPolicy,
};
use chariox_app_runtime::worker_peer::{BrokerCancellation, ResponsePublication};
use serde_json::Value;
use std::sync::atomic::Ordering;
use tokio::sync::{oneshot, OwnedSemaphorePermit};

pub(crate) struct HttpJob {
    // Field order also releases request pins before notifying drain on discard.
    request: HttpRequest,
    writer: WriterJob,
}
struct WriterJob(watch::Sender<usize>);
impl WriterJob {
    fn new(jobs: &watch::Sender<usize>) -> Self {
        jobs.send_modify(|count| *count += 1);
        Self(jobs.clone())
    }
}
impl Drop for WriterJob {
    fn drop(&mut self) {
        self.0.send_modify(|count| *count -= 1);
    }
}
struct HttpRequest {
    group: HttpStreams,
    operation: Operation,
    budget: AppOperationBudget,
    deadline: Instant,
    cancellation: BrokerCancellation,
    permit: OwnedSemaphorePermit,
    response: oneshot::Sender<Result<HttpReply>>,
}
pub(crate) struct HttpReply {
    value: Value,
    cleanup: Option<Cleanup>,
}
struct Cleanup {
    group: Weak<Inner>,
    id: String,
    stop: Option<watch::Sender<bool>>,
    gate: Option<PortGate>,
    permit: Option<OwnedSemaphorePermit>,
}
impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Some(stop) = &self.stop {
            retire(&self.group, &self.id, stop);
        }
    }
}
impl ResponsePublication for Cleanup {
    fn published(&mut self) {
        self.stop = None;
        self.permit.take();
        self.gate.take();
    }
}
impl HttpReply {
    pub(crate) fn into_publication(self) -> (Value, Option<Box<dyn ResponsePublication>>) {
        (
            self.value,
            self.cleanup
                .map(|cleanup| Box::new(cleanup) as Box<dyn ResponsePublication>),
        )
    }
}
struct PortGate(Arc<OperationGate>);
impl PortGate {
    fn acquire(flag: Arc<OperationGate>) -> Result<Self> {
        flag.phase
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| HttpError::Busy)?;
        Ok(Self(flag))
    }
    fn publishing(&self) {
        self.0.phase.store(2, Ordering::Release);
    }
}
impl Drop for PortGate {
    fn drop(&mut self) {
        self.0.phase.store(0, Ordering::Release);
        self.0.wake.notify_waiters();
    }
}
#[allow(
    clippy::large_enum_variant,
    reason = "Preserve the existing Operation typed actor payload layout"
)]
enum Operation {
    Open(
        PendingStart,
        PortGate,
        Option<EffectReceipt>,
        Option<DeferredAccountAuth>,
    ),
    Port(StreamPort, PortOperation, PortGate),
}
enum PortOperation {
    Write(bytes::Bytes, bool),
    Headers,
    Read,
}
impl std::fmt::Debug for HttpJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.request.fmt(f)
    }
}
impl std::fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppHttpJob")
            .field(
                "installation_id",
                &self.group.0.scope.catalog.installation_id(),
            )
            .field("generation", &self.group.0.scope.catalog.generation())
            .finish_non_exhaustive()
    }
}
impl HttpStreams {
    /// Called on bounded blocking admission, since opening reads host resolver
    /// configuration. No DNS query/socket starts before the writer fence.
    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing job operation signature and explicit context arguments"
    )]
    #[allow(
        clippy::type_complexity,
        reason = "Keep the explicit job state or return type at the existing boundary"
    )]
    pub(in crate::runtime::app_http) fn job(
        &self,
        policy: &AppHttpPolicy,
        command: Command,
        budget: AppOperationBudget,
        deadline: Instant,
        cancellation: BrokerCancellation,
        permit: OwnedSemaphorePermit,
        approved: &dyn Fn(&str, &str) -> Result<(String, EffectReceipt)>,
        accounts: &Accounts,
    ) -> Result<(HttpJob, oneshot::Receiver<Result<HttpReply>>)> {
        budget.check().map_err(|_| HttpError::Cancelled)?;
        let is_headers = matches!(&command, Command::Headers(_));
        let operation = match command {
            Command::Open(open) => {
                let mut receipt = None;
                let mut deferred_auth = None;
                let target = match (open.operation.as_deref(), open.connection.as_deref()) {
                    // A protected effect: the exact declared route and the
                    // approved parameters as the whole body. The writer spends
                    // the approval after admission and before any I/O.
                    (Some(_), Some(_)) => return Err(HttpError::ConnectionAuthority),
                    (Some(operation), None) => {
                        if open.has_body {
                            return Err(HttpError::ProtectedEffect);
                        }
                        let (target, action) =
                            policy.protected_target(&open.url, &open.method, &open.headers)?;
                        let (parameters, approval) = approved(&action, operation)?;
                        receipt = Some(approval);
                        target.with_approved_body(parameters)
                    }
                    (None, Some(connection)) => {
                        let (target, deferred) = accounts.prepare(
                            policy,
                            connection,
                            &open.url,
                            &open.method,
                            &open.headers,
                            open.has_body,
                        )?;
                        deferred_auth = deferred;
                        target
                    }
                    (None, None) => {
                        policy.anonymous_target(&open.url, &open.method, &open.headers)?
                    }
                };
                let pending = self.prepare(target, open.has_body)?;
                let gate = PortGate::acquire(pending.entry.opening.clone())?;
                Operation::Open(pending, gate, receipt, deferred_auth)
            }
            Command::Write { id, bytes, end } => {
                let port = self.port(&id)?;
                let gate = PortGate::acquire(port.entry.writing.clone())?;
                Operation::Port(port, PortOperation::Write(bytes, end), gate)
            }
            Command::Headers(id) | Command::Read(id) => {
                let port = self.port(&id)?;
                let gate = PortGate::acquire(port.entry.reading.clone())?;
                Operation::Port(
                    port,
                    if is_headers {
                        PortOperation::Headers
                    } else {
                        PortOperation::Read
                    },
                    gate,
                )
            }
            Command::Cancel(_) => return Err(HttpError::Invalid),
        };
        let (response, receiver) = oneshot::channel();
        Ok((
            HttpJob {
                writer: WriterJob::new(&self.0.writer_jobs),
                request: HttpRequest {
                    group: self.clone(),
                    operation,
                    budget,
                    deadline,
                    cancellation,
                    permit,
                    response,
                },
            },
            receiver,
        ))
    }
}
/// Spends a protected effect's approval in the writer transaction once every
/// local admission check passed, and makes that durable before the task that
/// sends any byte exists. The writer rolls back the fresh transaction after it.
pub(super) fn spend(
    receipt: Option<&EffectReceipt>,
    transaction: &rusqlite::Transaction<'_>,
) -> Result<()> {
    let Some(receipt) = receipt else {
        return Ok(());
    };
    receipt
        .consume_in(transaction, crate::session::unix_epoch_ms())
        .map_err(|code| match code {
            "VALIDATION_REQUIRED" => HttpError::ValidationRequired,
            _ => HttpError::Busy,
        })?;
    transaction
        .execute_batch("COMMIT")
        .map_err(|_| HttpError::Busy)?;
    // The spend is durable; nothing else uses this transaction. A deferred
    // BEGIN takes no lock, and the writer's rollback of it is a no-op.
    let _ = transaction.execute_batch("BEGIN");
    Ok(())
}
impl HttpJob {
    pub(crate) fn reject(self, error: HttpError) {
        let Self { request, writer } = self;
        request.reject(error);
        drop(writer);
    }
    pub(crate) fn submit(self, transaction: &rusqlite::Transaction<'_>) {
        let Self { request, writer } = self;
        request.submit(transaction);
        drop(writer);
    }
}
impl HttpRequest {
    pub(crate) fn reject(self, error: HttpError) {
        if let Operation::Port(port, _, _) = &self.operation {
            // A stale grant cannot keep transmitting an already-open stream.
            if !matches!(error, HttpError::Busy) {
                port.cancel();
            }
        }
        let _ = self.response.send(Err(error));
    }
    pub(crate) fn submit(self, transaction: &rusqlite::Transaction<'_>) {
        let admitted = self
            .budget
            .check()
            .map_err(|_| HttpError::Cancelled)
            .and_then(|()| {
                self.group
                    .0
                    .scope
                    .catalog
                    .require_current(transaction, &self.group.0.scope.owner)
                    .map_err(|_| HttpError::Provenance)
            });
        if let Err(error) = admitted {
            self.reject(error);
            return;
        }
        let Self {
            group,
            operation,
            budget,
            deadline,
            cancellation,
            permit,
            response,
        } = self;
        match operation {
            Operation::Open(pending, gate, receipt, deferred_auth) => {
                // The first task poll checks the original request budget before
                // acknowledging a new stream. Normal request completion may
                // close that cancellation watch, so it cannot govern the later
                // lifetime of an already acknowledged streaming operation.
                let id = pending.id.clone();
                let cleanup = Cleanup {
                    group: Arc::downgrade(&group.0),
                    id: id.clone(),
                    stop: Some(pending.entry.stop.clone()),
                    gate: Some(gate),
                    permit: Some(permit),
                };
                let reply = Arc::new(Mutex::new(Some(response)));
                let task_reply = reply.clone();
                let execution = budget.fork(|| false);
                let redirects = group.0.scope.redirects.clone();
                #[cfg(test)]
                let network = group.0.fixture.lock().unwrap().clone();
                // Spent once every local admission check passed, and durable
                // before the task that sends any byte exists. The writer rolls
                // back the fresh transaction that follows.
                let outcome = pending.start_with(
                    transaction,
                    &budget,
                    || spend(receipt.as_ref(), transaction),
                    move |transport, target, mut exchange, stopped, lease, admitted| async move {
                        let ready = execution.check().map_err(|_| HttpError::Cancelled);
                        let sender = task_reply
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .take();
                        let Some(sender) = sender else {
                            return Err(HttpError::Cancelled);
                        };
                        if let Some(gate) = &cleanup.gate {
                            gate.publishing();
                        }
                        let value = ready.map(|()| HttpReply {
                            value: encode::open(&id),
                            cleanup: Some(cleanup),
                        });
                        if sender.send(value).is_err() {
                            return Err(HttpError::Cancelled);
                        }
                        ready?;
                        let target = if let Some(auth) = deferred_auth {
                            let mut gate_stopped = stopped.clone();
                            let buffered = match exchange
                                .buffer_upload(
                                    super::super::graphql::MAX_GRAPHQL_BODY_BYTES,
                                    admitted + super::super::NETWORK_INACTIVITY,
                                    &mut gate_stopped,
                                )
                                .await
                            {
                                Ok(bytes) => bytes,
                                Err(error) => {
                                    exchange.fail(error);
                                    return Err(error);
                                }
                            };
                            let authorization = match tokio::task::spawn_blocking(move || {
                                auth.authorize(&buffered)
                            })
                            .await
                            .map_err(|_| HttpError::Busy)
                            .and_then(|outcome| outcome)
                            {
                                Ok(authorization) => authorization,
                                Err(error) => {
                                    exchange.fail(error);
                                    return Err(error);
                                }
                            };
                            target.with_authorization(authorization)
                        } else {
                            target
                        };
                        #[cfg(test)]
                        if let Some(network) = network {
                            let _lease = lease;
                            return network.run(exchange, stopped).await;
                        }
                        transport
                            .run(target, exchange, stopped, lease, admitted, &redirects)
                            .await
                    },
                );
                if let Err(error) = outcome {
                    if let Some(sender) = reply
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take()
                    {
                        let _ = sender.send(Err(error));
                    }
                }
            }
            Operation::Port(port, operation, gate) => {
                let mut tasks = match group.0.tasks.try_lock() {
                    Ok(tasks) => tasks,
                    Err(_) => {
                        let _ = response.send(Err(HttpError::Busy));
                        return;
                    }
                };
                while tasks.try_join_next().is_some() {}
                let current = group
                    .0
                    .state
                    .lock()
                    .map(|state| {
                        !state.closed
                            && state
                                .entries
                                .get(&port.id)
                                .is_some_and(|entry| Arc::ptr_eq(entry, &port.entry))
                    })
                    .unwrap_or(false);
                if !current || budget.check().is_err() || response.is_closed() {
                    port.cancel();
                    let _ = response.send(Err(HttpError::Cancelled));
                    return;
                }
                // No strong group is captured: its JoinSet cannot own itself.
                // Entry+permit survive cancelled callers until actual I/O ends.
                let mut delivery = Delivery {
                    port,
                    completed: false,
                };
                tasks.spawn_on(
                    async move {
                        let result = if budget.check().is_err() {
                            Err(HttpError::Cancelled)
                        } else {
                            execute_port(&delivery.port, operation, deadline, cancellation).await
                        };
                        // Busy/pending are safely completed operations. A missing
                        // receiver after consuming/enqueueing bytes retires the
                        // handle; neither side automatically replays body chunks.
                        if result
                            .as_ref()
                            .is_err_and(|error| *error != HttpError::Busy)
                        {
                            delivery.port.cancel();
                        }
                        gate.publishing();
                        let result = result.map(|value| HttpReply {
                            value,
                            cleanup: Some(Cleanup {
                                group: delivery.port.group.clone(),
                                id: delivery.port.id.clone(),
                                stop: Some(delivery.port.entry.stop.clone()),
                                gate: Some(gate),
                                permit: Some(permit),
                            }),
                        });
                        delivery.completed = response.send(result).is_ok();
                        // Keep the entire delivery guard on the socket task.
                        drop(delivery);
                    },
                    &group.0.runtime,
                );
            }
        }
    }
}
struct Delivery {
    port: StreamPort,
    completed: bool,
}
impl Drop for Delivery {
    fn drop(&mut self) {
        if !self.completed {
            self.port.cancel();
        }
    }
}
async fn execute_port(
    port: &StreamPort,
    operation: PortOperation,
    deadline: Instant,
    cancellation: BrokerCancellation,
) -> Result<Value> {
    let pull = (Instant::now() + std::time::Duration::from_secs(1)).min(deadline);
    match operation {
        PortOperation::Write(bytes, end) => {
            let written = bytes.len();
            port.write(bytes, end, deadline, cancellation).await?;
            Ok(encode::written(written))
        }
        PortOperation::Headers => Ok(encode::headers(port.headers(pull, cancellation).await?)),
        PortOperation::Read => Ok(encode::read(port.read(pull, cancellation).await?)),
    }
}

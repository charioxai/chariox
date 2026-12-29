// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::{
    durable_state::app_state::fixture_event_package,
    runtime::{app_backend_broker, app_worker::AppWorkerOwner},
};
use chariox_app_package::{verify, VerificationPolicy};
pub use chariox_app_runtime::worker_process::test_fixture::Mode;
use chariox_app_runtime::{
    wire::{Channel, Message, Outcome, Sender, WIRE_VERSION},
    worker_peer::{Broker, BrokerFuture, ControlEvent, PeerLimits, PeerTask, WorkerPeer},
    worker_process::{
        test_fixture::{Fixture as NativeFixture, Observation},
        PrivateData,
    },
};
use std::{path::PathBuf, time::Duration};
use tokio::{
    io::DuplexStream,
    runtime::{Builder, Runtime},
    sync::mpsc::Receiver,
    time::timeout,
};

pub const WAIT: Duration = Duration::from_secs(5);
pub struct Fixture {
    owner: Option<AppWorkerOwner>,
    data: Option<PrivateData>,
    pub observed: Observation,
    events: Receiver<ControlEvent>,
    pub store: DurableKernelStateStore,
    pub catalog: Arc<EventCatalog>,
    pub admission: Arc<Semaphore>,
    broker: Option<Arc<dyn Broker>>,
    pub runtime: Runtime,
    _scratch: Scratch,
}
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
impl Fixture {
    pub fn new(mode: Mode) -> Self {
        Self::with_clipboard(mode, false)
    }
    pub fn with_clipboard(mode: Mode, clipboard_write: bool) -> Self {
        let mut scratch = Scratch(
            std::env::temp_dir().join(format!("chariox-app-files-{:016x}", rand::random::<u64>())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        // The saved-tree API refuses every symlink ancestor; resolve the
        // trusted fixture root (including macOS's /var alias) before storing it.
        scratch.0 = std::fs::canonicalize(&scratch.0).unwrap();
        let store = DurableKernelStateStore::open_owned(scratch.0.join("kernel.sqlite")).unwrap();
        let (bytes, publisher) = if clipboard_write {
            crate::durable_state::app_state::fixture_host_package()
        } else {
            fixture_event_package()
        };
        let catalog = crate::durable_state::app_state::fixture_event_catalog_from_package(
            &store,
            (bytes.clone(), publisher.clone()),
        );
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let native = NativeFixture::compile().unwrap();
        let package = verify(
            &bytes,
            &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
        )
        .unwrap();
        let (process, observed) = native.spawn_blocking(mode, &package).unwrap();
        let data = process.private_data().unwrap();
        let admission = Arc::new(Semaphore::new(8));
        let delegate = app_backend_broker::broker(
            store.clone(),
            "alice".into(),
            catalog.clone(),
            admission.clone(),
            &process,
            &package,
            crate::runtime::app_http::HttpContext {
                limits: Arc::new(crate::runtime::app_http::HttpLimits::default()),
                runtime: runtime.handle().clone(),
                vault: Arc::new(crate::runtime::app_http::FixtureVault(None)),
            },
            Default::default(),
            Default::default(),
            crate::runtime::app_folder_grants::AppFolderGrantsControl::new(
                store.path().with_extension("app-folder-grants.sqlite"),
            ),
        )
        .unwrap();
        let (starting, events) = AppWorkerOwner::start_blocking(
            process,
            &package,
            catalog.clone(),
            delegate.clone(),
            PeerLimits::default(),
            runtime.handle().clone(),
        )
        .unwrap();
        let mut registered = starting
            .await_registered_blocking(Duration::from_secs(2))
            .unwrap();
        let proof = store
            .confirm_app_activation(
                "alice",
                catalog.clone(),
                registered.take_activation_budget().unwrap(),
            )
            .unwrap();
        let (owner, _) = registered.activate_blocking(proof).unwrap();
        let mut result = Self {
            owner: Some(owner),
            data: Some(data),
            observed,
            events,
            store,
            catalog,
            admission,
            broker: Some(delegate),
            runtime,
            _scratch: scratch,
        };
        result.wait_event("worker.fixture.ready_ack");
        result
    }
    pub fn broker(&self) -> Arc<dyn Broker> {
        self.broker.as_ref().unwrap().clone()
    }
    pub fn data(&self) -> PrivateData {
        self.data.as_ref().unwrap().clone()
    }
    pub fn service(&self) -> AppFilesBroker {
        AppFilesBroker::new(
            self.store.clone(),
            "alice".into(),
            self.catalog.clone(),
            self.admission.clone(),
            self.data.as_ref().unwrap().clone(),
        )
    }
    pub fn wait_event(&mut self, name: &str) {
        self.runtime.block_on(async {
            timeout(WAIT, async {
                loop {
                    if self.events.recv().await.expect("fixture peer closed").name == name {
                        break;
                    }
                }
            })
            .await
            .unwrap();
        });
    }
    pub fn shutdown(&mut self) {
        if let Some(owner) = self.owner.take() {
            owner.shutdown_blocking();
        }
        self.broker.take();
        self.data.take();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Delegate(AppFilesBroker);
impl Broker for Delegate {
    fn handle(&self, request: BrokerRequest) -> BrokerFuture {
        let service = self.0.clone();
        Box::pin(async move { service.dispatch(request).await })
    }
}
pub struct TestPeer {
    peer: WorkerPeer,
    worker: Channel<DuplexStream>,
    task: Option<PeerTask>,
}
impl TestPeer {
    pub fn start(service: AppFilesBroker) -> Self {
        Self::start_with(Arc::new(Delegate(service)))
    }
    pub fn start_with(broker: Arc<dyn Broker>) -> Self {
        let (host, worker) = tokio::io::duplex(64 * 1024);
        let (peer, _events, task) = WorkerPeer::start(
            Channel::new(host, "1".into(), Sender::Worker).unwrap(),
            broker,
            PeerLimits::default(),
        )
        .unwrap();
        Self {
            peer,
            worker: Channel::new(worker, "1".into(), Sender::Supervisor).unwrap(),
            task: Some(task),
        }
    }
    /// Keep a supervisor invocation in flight while the worker calls back through the SDK.
    pub async fn begin_invocation(&mut self, actor: Value) {
        let slot = self.peer.reserve(WAIT).unwrap();
        tokio::spawn(slot.request(
            "tools.invoke",
            serde_json::json!({}),
            Some(serde_json::json!({"room_id": "room", "operation_id": "op", "actor": actor})),
        ));
        assert!(matches!(
            timeout(WAIT, self.worker.receive(WAIT)).await.unwrap().unwrap(),
            Message::Request { method, .. } if method == "tools.invoke"
        ));
    }
    pub async fn send(&mut self, id: &str, method: &str, params: Value) {
        let message = Message::Request {
            version: WIRE_VERSION,
            generation: "1".into(),
            id: id.into(),
            method: method.into(),
            params,
            deadline_ms: crate::session::unix_epoch_ms() + 15_000,
            context: None,
        };
        timeout(WAIT, self.worker.send(&message, WAIT))
            .await
            .unwrap()
            .unwrap();
    }
    pub async fn replace(&mut self, id: &str, bytes: &[u8]) {
        self.send(
            id,
            "files.atomic_replace",
            serde_json::json!({"path":"fixture-file","contentsBase64":STANDARD.encode(bytes)}),
        )
        .await;
    }
    pub async fn cancel(&mut self, id: &str) {
        timeout(
            WAIT,
            self.worker.send(
                &Message::Cancel {
                    version: WIRE_VERSION,
                    generation: "1".into(),
                    id: id.into(),
                },
                WAIT,
            ),
        )
        .await
        .unwrap()
        .unwrap();
    }
    pub async fn response(&mut self) -> (String, Result<Value, RemoteError>) {
        match timeout(WAIT, self.worker.receive(WAIT))
            .await
            .unwrap()
            .unwrap()
        {
            Message::Response {
                id,
                outcome: Outcome::Success(result),
                ..
            } => (id, Ok(result.result)),
            Message::Response {
                id,
                outcome: Outcome::Failure(failure),
                ..
            } => (id, Err(failure.error)),
            _ => panic!("broker response required"),
        }
    }
    pub async fn close(mut self) {
        self.peer.close();
        timeout(WAIT, self.task.take().unwrap().join())
            .await
            .unwrap()
            .unwrap();
    }
}
impl Drop for TestPeer {
    fn drop(&mut self) {
        self.peer.close();
    }
}

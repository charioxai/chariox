use super::*;
use crate::durable_state::app_files::TestPublicationFault;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Mutex,
};
use tokio::{sync::oneshot, time::timeout};

#[test]
fn cancelled_queued_file_keeps_admission_until_writer_drains_and_never_publishes() {
    let fixture = Fixture::new(Mode::Ready);
    fixture.runtime.block_on(async {
        let (started, start) = oneshot::channel();
        let started = Mutex::new(Some(started));
        let checks = AtomicUsize::new(0);
        let mut service = fixture.service();
        service.budget_observer = Some(Arc::new(move || {
            // Actual first request: decoder, blocking stage, staged budget,
            // writer enqueue, then writer apply just before real SQLite BEGIN.
            if checks.fetch_add(1, Ordering::SeqCst) == 4 {
                let _ = started.lock().unwrap().take().unwrap().send(());
            }
        }));
        let (queued, queue) = oneshot::channel();
        let queued = Mutex::new(Some(queued));
        let enqueues = AtomicUsize::new(0);
        let fault = Arc::new(TestPublicationFault {
            queued: Some(Arc::new(move || {
                if enqueues.fetch_add(1, Ordering::SeqCst) == 1 {
                    let _ = queued.lock().unwrap().take().unwrap().send(());
                }
            })),
            ..Default::default()
        });
        service.publication_fault = Some(fault.clone());
        let mut peer = TestPeer::start(service);
        let mut blocker = rusqlite::Connection::open(fixture.store.path()).unwrap();
        let held = blocker
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        peer.replace("first", b"first").await;
        timeout(WAIT, start).await.unwrap().unwrap();
        peer.replace("cancelled", b"must not publish").await;
        timeout(WAIT, queue).await.unwrap().unwrap();
        assert_eq!(fixture.admission.available_permits(), 6);
        assert_eq!(fixture.observed.pending_file_replacements().unwrap(), 2);
        peer.cancel("cancelled").await;
        let (id, error) = peer.response().await;
        assert_eq!(id, "cancelled");
        assert_eq!(error.unwrap_err().code, "CANCELLED");
        assert_eq!(
            fixture.admission.available_permits(),
            6,
            "IPC cancellation cannot release the still queued blocking operation"
        );
        assert_eq!(fixture.observed.private_file().unwrap(), None);
        drop(held);
        let (id, result) = peer.response().await;
        assert_eq!(id, "first");
        assert_eq!(result.unwrap(), serde_json::json!({"bytesWritten":5}));
        peer.close().await;
        assert_eq!(fault.publications.load(Ordering::SeqCst), 1);
        assert_eq!(fixture.admission.available_permits(), 8);
        assert_eq!(
            fixture.observed.private_file().unwrap(),
            Some(b"first".to_vec())
        );
        assert_eq!(fixture.observed.pending_file_replacements().unwrap(), 0);
    });
}

// Exercise export staging directory cleanup against a real prepared broker replacement.
// The standalone Excalidraw repository (`charioxai/chariox-app-excalidraw`) exercises its
// production `export_cleanup::remove` helper directly against open prepared replacement
// temp files in `backend/src/export_cleanup.rs` and `test/files-drill.rs`.
mod export_cleanup {
    use std::{io, path::Path};

    pub fn remove(path: &Path) -> io::Result<()> {
        // This directory belongs to one export. A cancelled broker replacement may
        // still pin a temporary file inside it while the durable writer drains.
        // Unlink that entry too: publication requires the prepared inode to remain
        // at its original name, and removing the parent prevents later creation.
        std::fs::remove_dir_all(path.parent().expect("reserved export directory"))
    }
}

#[test]
fn cancelled_export_removes_staging_while_prepared_replacement_drains() {
    let fixture = Fixture::new(Mode::Ready);
    fixture.runtime.block_on(async {
        let (started, start) = oneshot::channel();
        let started = Mutex::new(Some(started));
        let checks = AtomicUsize::new(0);
        let mut service = fixture.service();
        service.budget_observer = Some(Arc::new(move || {
            if checks.fetch_add(1, Ordering::SeqCst) == 4 {
                let _ = started.lock().unwrap().take().unwrap().send(());
            }
        }));
        let (queued, queue) = oneshot::channel();
        let queued = Mutex::new(Some(queued));
        let enqueues = AtomicUsize::new(0);
        let fault = Arc::new(TestPublicationFault {
            queued: Some(Arc::new(move || {
                if enqueues.fetch_add(1, Ordering::SeqCst) == 1 {
                    let _ = queued.lock().unwrap().take().unwrap().send(());
                }
            })),
            ..Default::default()
        });
        service.publication_fault = Some(fault.clone());
        let mut peer = TestPeer::start(service);
        let directory = fixture.observed.export_staging_directory();
        std::fs::create_dir(&directory).unwrap();
        let destination = directory.join("copy.excalidraw");
        let mut blocker = rusqlite::Connection::open(fixture.store.path()).unwrap();
        let held = blocker.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).unwrap();
        peer.replace("first", b"first").await;
        timeout(WAIT, start).await.unwrap().unwrap();
        peer.send("export", "files.atomic_replace", serde_json::json!({
            "path":".export-cancelled/copy.excalidraw", "contentsBase64":STANDARD.encode(b"cancelled export")
        })).await;
        timeout(WAIT, queue).await.unwrap().unwrap();
        let entries = std::fs::read_dir(&directory).unwrap().map(|e| e.unwrap().file_name()).collect::<Vec<_>>();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].to_string_lossy().starts_with(".chariox-replace-"));
        peer.cancel("export").await;
        let (id, result) = peer.response().await;
        assert_eq!(id, "export");
        assert_eq!(result.unwrap_err().code, "CANCELLED");
        // The component's Drop runs before the outstanding mutation releases its temp file.
        export_cleanup::remove(&destination).unwrap();
        assert!(!directory.exists());
        assert_eq!(fixture.admission.available_permits(), 6);
        drop(held);
        assert_eq!(peer.response().await.0, "first");
        peer.close().await;
        assert!(!directory.exists(), "the drained mutation must not recreate staging");
        assert_eq!(fault.publications.load(Ordering::SeqCst), 1);
        assert_eq!(fixture.admission.available_permits(), 8);
        assert_eq!(fixture.observed.pending_file_replacements().unwrap(), 0);
        assert_eq!(fixture.observed.private_file().unwrap(), Some(b"first".to_vec()));
    });
}

struct ExcalidrawBroker {
    service: AppFilesBroker,
    ready: Arc<tokio::sync::Notify>,
    replace_cancelled: Arc<tokio::sync::Notify>,
}

impl chariox_app_runtime::worker_peer::Broker for ExcalidrawBroker {
    fn handle(
        &self,
        request: chariox_app_runtime::worker_peer::BrokerRequest,
    ) -> chariox_app_runtime::worker_peer::BrokerFuture {
        let service = self.service.clone();
        let ready = self.ready.clone();
        let replace_cancelled = self.replace_cancelled.clone();
        Box::pin(async move {
            match request.method.as_str() {
                "worker.ready" => {
                    ready.notify_one();
                    Ok(serde_json::Value::Null)
                }
                "files.atomic_replace" => {
                    let mut cancellation = request.cancellation.clone();
                    tokio::spawn(async move {
                        cancellation.cancelled().await;
                        replace_cancelled.notify_one();
                    });
                    service.dispatch(request).await
                }
                other => panic!("unexpected broker request from Excalidraw export: {other}"),
            }
        })
    }
}

/// Cross-repo regression drill exercising the built production Excalidraw WASM
/// component (`CHARIOX_EXCALIDRAW_COMPONENT`) through `AppWorker` directly against
/// `AppFilesBroker` and `DurableKernelStateStore` while a queued replacement drains.
#[test]
#[ignore = "cross-repo drill: set CHARIOX_EXCALIDRAW_COMPONENT to the built chariox-app-excalidraw app.wasm"]
fn cancelled_excalidraw_component_export_removes_staging_while_real_broker_replacement_drains() {
    use chariox_app_runtime::{
        wire::{Channel, Message, Sender, WIRE_VERSION},
        worker_peer::{PeerLimits, WorkerPeer},
    };
    use chariox_app_wasm_worker::{
        ipc::Ipc,
        limits::Limits,
        wasi::InstallationDirectories,
        worker::{AppWorker, RetryPolicy, WorkerEngine},
    };
    use std::time::Duration;

    let component_path = std::env::var_os("CHARIOX_EXCALIDRAW_COMPONENT")
        .expect("set CHARIOX_EXCALIDRAW_COMPONENT to the built chariox-app-excalidraw app.wasm");
    let component_bytes =
        std::fs::read(&component_path).expect("read CHARIOX_EXCALIDRAW_COMPONENT");

    let fixture = Fixture::new(Mode::Ready);
    fixture.runtime.block_on(async {
        let (started, start) = oneshot::channel();
        let started = Mutex::new(Some(started));
        let checks = AtomicUsize::new(0);
        let mut service = fixture.service();
        service.budget_observer = Some(Arc::new(move || {
            if checks.fetch_add(1, Ordering::SeqCst) == 4 {
                let _ = started.lock().unwrap().take().unwrap().send(());
            }
        }));
        let (queued, queue) = oneshot::channel();
        let queued = Mutex::new(Some(queued));
        let enqueues = AtomicUsize::new(0);
        let fault = Arc::new(TestPublicationFault {
            queued: Some(Arc::new(move || {
                if enqueues.fetch_add(1, Ordering::SeqCst) == 1 {
                    let _ = queued.lock().unwrap().take().unwrap().send(());
                }
            })),
            ..Default::default()
        });
        service.publication_fault = Some(fault.clone());

        let data_dir = fixture
            .observed
            .export_staging_directory()
            .parent()
            .expect("fixture data directory")
            .to_path_buf();
        let installation_root = data_dir
            .parent()
            .expect("fixture installation root")
            .to_path_buf();

        let engine = WorkerEngine::new().unwrap();
        let component = engine
            .compile(&component_bytes, "chariox:app/app@1.0.0")
            .unwrap();
        let directories = InstallationDirectories::open(&installation_root).unwrap();
        let worker = AppWorker::new(engine, component, Limits::default(), RetryPolicy::default())
            .unwrap()
            .with_directories(directories);

        let (kernel_stream, worker_stream) = tokio::net::UnixStream::pair().unwrap();
        let mut transport = Ipc::start(worker_stream, "1".into()).unwrap();
        let worker_task = tokio::spawn(async move {
            worker
                .run(transport.ipc.clone(), &mut transport.incoming)
                .await
        });

        let ready = Arc::new(tokio::sync::Notify::new());
        let replace_cancelled = Arc::new(tokio::sync::Notify::new());
        let broker = Arc::new(ExcalidrawBroker {
            service: service.clone(),
            ready: ready.clone(),
            replace_cancelled: replace_cancelled.clone(),
        });
        let (worker_peer, _events, peer_task) = WorkerPeer::start(
            Channel::new(kernel_stream, "1".into(), Sender::Worker).unwrap(),
            broker,
            PeerLimits::default(),
        )
        .unwrap();
        timeout(Duration::from_secs(15), ready.notified())
            .await
            .expect("Excalidraw worker must register ready");

        let mut peer = TestPeer::start(service);
        let mut blocker = rusqlite::Connection::open(fixture.store.path()).unwrap();
        let held = blocker
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        peer.replace("first", b"first").await;
        timeout(WAIT, start).await.unwrap().unwrap();

        let scene = serde_json::json!({
            "type": "excalidraw",
            "version": 2,
            "elements": [],
            "appState": {},
            "files": {}
        });
        let slot = worker_peer.reserve(Duration::from_secs(15)).unwrap();
        let invoke = Message::Request {
            version: WIRE_VERSION,
            generation: slot.generation().into(),
            id: slot.id().into(),
            method: "tools.invoke".into(),
            params: serde_json::json!({
                "name": "write_file",
                "input": {
                    "name": "copy.excalidraw",
                    "text": scene.to_string(),
                    "offer": true
                }
            }),
            deadline_ms: slot.deadline_ms(),
            context: None,
        };
        let export_call = slot.submit(invoke).unwrap();

        timeout(Duration::from_secs(15), queue)
            .await
            .unwrap()
            .unwrap();

        let staging_dirs: Vec<_> = std::fs::read_dir(&data_dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(".export-"))
            })
            .collect();
        assert_eq!(
            staging_dirs.len(),
            1,
            "Excalidraw export must reserve one private .export-* staging directory"
        );
        let staging_dir = staging_dirs[0].clone();
        let prepared_entries: Vec<_> = std::fs::read_dir(&staging_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(
            prepared_entries.len(),
            1,
            "real broker must have staged one prepared replacement file before cancellation"
        );
        assert!(
            prepared_entries[0]
                .to_string_lossy()
                .starts_with(".chariox-replace-"),
            "expected real broker .chariox-replace-* temp file, got {:?}",
            prepared_entries[0]
        );
        assert_eq!(fixture.admission.available_permits(), 6);

        // Dropping CallResponse cancels tools.invoke over IPC; the production
        // Excalidraw component's Drop runs export_cleanup::remove while the
        // queued broker replacement still holds its permit and temp inode.
        drop(export_call);
        timeout(Duration::from_secs(15), replace_cancelled.notified())
            .await
            .expect("broker must observe worker cancellation of files.atomic_replace");
        timeout(Duration::from_secs(15), async {
            while staging_dir.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("production Excalidraw Drop must remove .export-* staging before drain");
        assert_eq!(
            fixture.admission.available_permits(),
            6,
            "queued broker replacement keeps its permit until the durable writer drains"
        );

        drop(held);
        assert_eq!(peer.response().await.0, "first");
        peer.close().await;
        worker_peer.close();
        timeout(Duration::from_secs(15), peer_task.join())
            .await
            .unwrap()
            .unwrap();
        let _ = timeout(Duration::from_secs(15), worker_task)
            .await
            .unwrap()
            .unwrap();

        assert!(
            !staging_dir.exists(),
            "draining the cancelled broker replacement must not recreate staging"
        );
        assert_eq!(
            fault.publications.load(Ordering::SeqCst),
            1,
            "draining must publish only `first`, never the cancelled export"
        );
        assert_eq!(fixture.admission.available_permits(), 8);
        assert_eq!(fixture.observed.pending_file_replacements().unwrap(), 0);
        assert_eq!(
            fixture.observed.private_file().unwrap(),
            Some(b"first".to_vec())
        );
    });
}

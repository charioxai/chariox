//! Narrow port decoupling `runtime::state` (`room_display`, `slice_runtime_state`) from the
//! top-shell `runtime::slice_command_executor` module.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use crate::error::DaemonError;
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::slice::{SliceDisplayEndpoint, SliceRecord};
use crate::transport::relay_ports::RelayPeerClientPort;

use super::KernelRuntimeState;

pub type SlicePortFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait SliceExecutionPort: Send + Sync {
    fn register_room_selkies_display_endpoint<'a>(
        &'a self,
        relay_peer_client: &'a Arc<dyn RelayPeerClientPort>,
        config_relay_url: Option<String>,
        slice_id: &'a str,
        viewer_public_key: String,
        worker_public_key: String,
    ) -> SlicePortFuture<'a, Result<SliceDisplayEndpoint, DaemonError>>;

    fn delete_agent_slice_if_unused<'a>(
        &'a self,
        runtime_state: &'a KernelRuntimeState,
        config_projection: &'a DaemonConfigProjectionStore,
        relay_peer_client: Arc<dyn RelayPeerClientPort>,
        slice: &'a SliceRecord,
    ) -> SlicePortFuture<'a, Result<(), DaemonError>>;
}

static SLICE_EXECUTION_PORT: OnceLock<Arc<dyn SliceExecutionPort>> = OnceLock::new();

pub fn register_slice_execution_port(port: Arc<dyn SliceExecutionPort>) {
    let _ = SLICE_EXECUTION_PORT.set(port);
}

pub fn slice_execution_port() -> Result<&'static Arc<dyn SliceExecutionPort>, DaemonError> {
    SLICE_EXECUTION_PORT
        .get()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "slice execution port",
            message: "slice command executor is not attached to this kernel instance".to_string(),
        })
}

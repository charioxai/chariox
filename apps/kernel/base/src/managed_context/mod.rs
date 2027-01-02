pub mod cloud_completion;
pub mod credential_free;
pub mod development;
pub mod empty;
pub mod event_connections;
pub mod kernel;
pub mod limits;
pub mod outbound;
pub mod outbound_service;
pub mod owner_authority;
pub mod owner_managed;
pub mod package;
pub mod portable_path;
pub mod scm;
pub mod target_vault;
pub mod transfer;

pub const MANAGED_CONTEXT_SOURCE_PROTOCOL_VERSION: u32 = 1;

use std::any::Any;
use std::future::Future;
use std::pin::Pin;

use crate::error::DaemonError;

pub type VaultExportFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Box<dyn Any + Send>, DaemonError>> + Send + 'a>>;

/// Narrow runtime port used by `managed_context` to query Projects, Event Connections,
/// destination names, and Vault unlock holds without depending on upper `KernelRuntimeState`.
pub trait ManagedContextRuntimePort: Send + Sync {
    fn list_room_list_projects(&self, owner_user_id: &str) -> Vec<crate::session::RuntimeProject>;

    fn event_connection_registry(&self) -> crate::event_connection::EventConnectionRegistry;

    fn project_name_for_export(&self, project_id: &str) -> Option<String>;

    fn copy_destination_name(&self, target_machine_id: &str) -> String;

    fn vault_for_login_export<'a>(
        &'a self,
        session_id: Option<&'a str>,
        launch_id: Option<&'a str>,
    ) -> VaultExportFuture<'a>;
}

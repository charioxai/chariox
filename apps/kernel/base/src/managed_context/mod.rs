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
use crate::managed_context::package::ManagedContextDevelopmentSelection;

pub type VaultExportFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Box<dyn Any + Send>, DaemonError>> + Send + 'a>>;

/// Narrow runtime port used by `managed_context` to query Projects, Event Connections,
/// owner context review, and Vault unlock holds without depending on upper `KernelRuntimeState`.
pub trait ManagedContextRuntimePort: Send + Sync {
    fn list_room_list_projects(&self, owner_user_id: &str) -> Vec<crate::session::RuntimeProject>;

    fn event_connection_registry(&self) -> crate::event_connection::EventConnectionRegistry;

    fn project_name_for_export(&self, project_id: &str) -> Option<String>;

    fn review_credential_free_owner_context<'a>(
        &'a self,
        development: &'a ManagedContextDevelopmentSelection,
        context_id: &'a str,
        target_machine_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), DaemonError>> + Send + 'a>>;

    fn vault_for_login_export<'a>(
        &'a self,
        session_id: Option<&'a str>,
        launch_id: Option<&'a str>,
    ) -> VaultExportFuture<'a>;
}

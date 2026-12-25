//! Slice-to-slice export takes code from the owned mounted snapshot of a running source slice.
use super::*;
use crate::managed_context::{development::*, package::ManagedContextDevelopmentSelection};
use crate::project_environment::environment_error as environment_failure;
impl KernelRuntimeState {
    pub fn validate_source_slice_export(
        &self,
        source_ref: &str,
        development: Option<&ManagedContextDevelopmentSelection>,
    ) -> Result<(), DaemonError> {
        let source = self.resolve_slice(source_ref)?;
        let config = self.owned.config_projection.snapshot();
        let Some((project_id, repositories)) =
            development.and_then(|development| development.single_source_project())
        else {
            return Err(environment_failure(
                "source slice requires a selected Project",
            ));
        };
        let Some((source_project, source_repositories)) = source
            .development
            .as_ref()
            .and_then(|development| development.single_source_project())
        else {
            return Err(environment_failure("source slice has no Project snapshot"));
        };
        if source.owner_kernel_id != config.daemon_id
            || source.backend != crate::slice::SliceBackendKind::LocalDocker
            || source.status != crate::slice::SliceStatus::Running
            || source.development_publication.is_none()
            || project_id != source_project
            || repositories != source_repositories
        {
            return Err(environment_failure(
                "source slice is not this kernel's running selected Project snapshot",
            ));
        }
        Ok(())
    }
    pub fn slice_repository_selections(
        &self,
        slice: &crate::slice::SliceRecord,
    ) -> Result<Vec<DevelopmentRepositorySelection>, DaemonError> {
        let Some((_, repositories)) = slice
            .development
            .as_ref()
            .and_then(|development| development.single_source_project())
        else {
            return Ok(vec![]);
        };
        let Some(source_ref) = &slice.source_slice_ref else {
            return repositories
                .iter()
                .map(crate::managed_context::outbound_service::resolve_repository_selection)
                .collect();
        };
        self.validate_source_slice_export(source_ref, slice.development.as_ref())?;
        let source = self.resolve_slice(source_ref)?;
        let publication = source
            .development_publication
            .as_ref()
            .ok_or_else(|| environment_failure("source publication missing"))?;
        if publication.repository_paths.len() != repositories.len() {
            return Err(environment_failure(
                "source repository mapping is incomplete",
            ));
        }
        repositories
            .iter()
            .zip(&publication.repository_paths)
            .map(|(repository, path)| {
                let root = std::fs::canonicalize(path)
                    .map_err(|_| environment_failure("source repository unavailable"))?;
                if root.as_path() != std::path::Path::new(path)
                    || !root.starts_with(&publication.destination_root)
                {
                    return Err(environment_failure(
                        "source repository escaped the owned publication",
                    ));
                }
                Ok(DevelopmentRepositorySelection {
                    workspace_id: repository.workspace_id.clone(),
                    worktree_id: repository.worktree_id.clone(),
                    worktree_path: root,
                    role: repository.role,
                })
            })
            .collect()
    }
}

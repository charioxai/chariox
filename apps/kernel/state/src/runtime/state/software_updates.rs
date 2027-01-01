// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Route public software facts only to projects with a local feed subscription.
use super::KernelRuntimeOwnedState;
use crate::durable_state::workflow_notifications::{error, software_updates};
use crate::error::DaemonError;
use crate::local::{NotificationSourceKind, WorkflowNotificationSource};
use serde_json::Value;

impl KernelRuntimeOwnedState {
    /// Resolve a project to a source. The existing notification attach operation
    /// selects the recipient and is the only persistent subscription.
    pub fn software_updates_source(
        &self,
        owner: &str,
        project_id: &str,
    ) -> Result<WorkflowNotificationSource, DaemonError> {
        let home = self.config_projection.snapshot().daemon_id;
        let project = self.session_store.get_project(project_id)?;
        if !self.config_projection.is_kernel_owner(&home, owner) || project.owner_user_id() != owner
        {
            return Err(error(
                "Only the project owner can subscribe on this machine",
            ));
        }
        software_updates::register(&self.durable_state_store, &home, &project)
    }

    /// Populate the owner's picker without opening a project folder. Discovery
    /// shares the same project identity as matching, even after a rename.
    pub fn ensure_project_feed_sources(
        &self,
        owner: &str,
        stored: &[WorkflowNotificationSource],
    ) -> Result<(), DaemonError> {
        let home = self.config_projection.snapshot().daemon_id;
        if !self.config_projection.is_kernel_owner(&home, owner) {
            return Ok(());
        }
        for project in self.session_store.list_projects(owner, false) {
            self.register_notification_source_if_changed(
                stored,
                software_updates::project_source(&home, &project),
            )?;
        }
        Ok(())
    }

    /// Run off the request thread after the same public batch reaches every machine.
    /// No local lookup result becomes part of a remote subscription or a fetch.
    pub fn apply_software_updates(&self, owner: &str, facts: &[Value]) -> Result<(), DaemonError> {
        let home = self.config_projection.snapshot().daemon_id;
        if !self.config_projection.is_kernel_owner(&home, owner) {
            return Err(error("Software updates belong to the machine owner"));
        }
        let (sources, subscriptions, _) = self.durable_state_store.notification_inventory(owner)?;
        let followed: std::collections::BTreeSet<_> =
            subscriptions.iter().map(|s| &s.source_id).collect();
        for source in sources {
            if source.kind != NotificationSourceKind::Feed
                || source.kernel_id != home
                || !source.enabled
                || !followed.contains(&source.source_id)
            {
                continue;
            }
            let project = self.session_store.get_project(&source.workflow_id)?;
            if project.owner_user_id() == owner {
                software_updates::apply_batch(&self.durable_state_store, &home, &project, facts)?;
            }
        }
        Ok(())
    }
}

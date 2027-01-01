// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The public feed is identical on every machine. A project and its dependencies are
//! only used here, before the existing notification writer fans out to subscribers.
pub mod archive;
mod inventory;
pub mod progress;
mod ranges;
#[cfg(test)]
mod tests;

use super::{
    error, DaemonError, DurableKernelStateStore, NotificationOperation, NotificationOutcome,
    SourceAdmission, WorkflowNotificationSource,
};
use crate::local::{NotificationSourceKind, NotificationSourceOption};
use crate::session::{unix_epoch_ms, RuntimeProject, RuntimeProjectStatus, WorkflowOutputPayload};
pub use inventory::Inventory;
use semver::Version;
use serde_json::Value;
use sha2::{Digest, Sha256};

const FEED: &str = "Software updates";

fn identity(kernel: &str, project: &RuntimeProject) -> String {
    let ids = (kernel, project.owner_user_id(), project.id());
    format!(
        "feed_{:x}",
        Sha256::digest(serde_json::to_vec(&ids).expect("identities serialize"))
    )
}

/// Only the project's owner can attach a recipient, through the normal source checks.
/// The project ID survives renaming and does not expose a workspace path.
pub fn register(
    store: &DurableKernelStateStore,
    kernel: &str,
    project: &RuntimeProject,
) -> Result<WorkflowNotificationSource, DaemonError> {
    if project.status() != RuntimeProjectStatus::Active {
        return Err(error("Open the project before subscribing"));
    }
    let source = project_source(kernel, project);
    match store.notify(NotificationOperation::Register(SourceAdmission {
        source,
        workflow_json: String::new(),
    }))? {
        NotificationOutcome::Source(s) => Ok(s),
        _ => Err(error("Could not register the project's feed")),
    }
}

pub fn project_source(kernel: &str, project: &RuntimeProject) -> WorkflowNotificationSource {
    let id = identity(kernel, project);
    WorkflowNotificationSource {
        kind: NotificationSourceKind::Feed,
        source_id: id.clone(),
        owner_user_id: project.owner_user_id().into(),
        kernel_id: kernel.into(),
        session_id: id,
        workflow_id: project.id().into(),
        exit_node_id: "software_updates".into(),
        enabled: true,
        available: true,
        name: FEED.into(),
        display_name: format!("{FEED} · {}", project.name()),
        exit_ordinal: 0,
        options: vec![NotificationSourceOption {
            name: "security".into(),
            field: "security".into(),
            label: "Security only".into(),
            kind: chariox_app_package::EventOptionType::Boolean,
        }],
    }
}

struct Update {
    security: bool,
    key: String,
    message: String,
}

// The identifier appears verbatim in notifications. Advisory registries use
// a registry prefix followed by hyphen-separated identifier components.
pub fn advisory_id(id: &str) -> bool {
    if id.len() > 128 {
        return false;
    }
    let Some((prefix, suffix)) = id.split_once('-') else {
        return false;
    };
    !prefix.is_empty()
        && prefix
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        && suffix
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric()))
}

impl Inventory {
    /// Apply one normalized fact from the archive or the immediate warning stream.
    fn publish(
        &self,
        store: &DurableKernelStateStore,
        kernel: &str,
        project: &RuntimeProject,
        fact: &Value,
    ) -> Result<(), DaemonError> {
        if project.status() != RuntimeProjectStatus::Active {
            return Ok(());
        }
        let Some(item) = self.matches(fact) else {
            return Ok(());
        };
        item.send(store, kernel, project)
    }

    fn matches(&self, fact: &Value) -> Option<Update> {
        match fact["kind"].as_str()? {
            "release" => {
                let name = fact["package"].as_str()?;
                let ecosystem = fact["ecosystem"].as_str()?;
                let versions = self.versions(ecosystem, name)?;
                let latest = Version::parse(fact["versions"].get(0)?.as_str()?).ok()?;
                if !latest.pre.is_empty()
                    || (!versions.is_empty()
                        && versions.iter().all(|v| latest.cmp_precedence(v).is_le()))
                {
                    return None;
                }
                let message = if versions.is_empty() {
                    format!("{name} {latest} was released. Check the installed version.")
                } else {
                    format!("{name} {latest} is available.")
                };
                Some(Update {
                    security: false,
                    key: format!("release:{ecosystem}:{name}@{latest}"),
                    message,
                })
            }
            "advisory" => fact["affected"]
                .as_array()?
                .iter()
                .find_map(|entry| self.warning(fact, entry)),
            _ => None,
        }
    }

    fn warning(&self, fact: &Value, entry: &Value) -> Option<Update> {
        let name = entry["package"]["name"].as_str()?;
        let ecosystem = entry["package"]["ecosystem"].as_str()?;
        let versions = self.versions(ecosystem, name)?;
        let id = fact["id"].as_str().filter(|id| advisory_id(id))?;
        let modified = fact["modified"].as_str()?;
        // A warning may span multiple version chunks. A chunk index is not a revision.
        let canonical = std::iter::once(id)
            .chain(
                fact["aliases"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            )
            .min_by_key(|s| (!s.starts_with("CVE-"), *s))?;
        let withdrawn = !fact["withdrawn"].is_null();
        let message = if withdrawn {
            format!("Security warning {id} for {name} was withdrawn.")
        } else if let Some(version) = versions
            .iter()
            .find(|v| ranges::affected(entry, v) == Some(true))
        {
            format!("Security warning {id} affects {name} {version}.")
        } else if versions.is_empty()
            || versions
                .iter()
                .any(|v| ranges::affected(entry, v).is_none())
        {
            format!("Security warning {id} for {name}. Check whether the installed version is affected.")
        } else {
            return None;
        };
        Some(Update {
            security: true,
            key: format!("warning:{canonical}:{ecosystem}:{name}:{modified}:{withdrawn}"),
            message,
        })
    }
}

impl Update {
    fn send(
        self,
        store: &DurableKernelStateStore,
        kernel: &str,
        project: &RuntimeProject,
    ) -> Result<(), DaemonError> {
        let output =
            WorkflowOutputPayload::new(format!("{}: {}", project.name(), self.message), Vec::new())
                .with_data(
                    [("security".into(), Value::Bool(self.security))]
                        .into_iter()
                        .collect(),
                );
        store.notify(NotificationOperation::EmitKernelEvent {
            source_id: identity(kernel, project),
            occurrence_id: format!("update_{:x}", Sha256::digest(self.key.as_bytes())),
            after: None,
            output,
            at: unix_epoch_ms(),
        })?;
        Ok(())
    }
}

/// The caller supplies the kernel's own project, never a path from a public record.
/// Read each workspace once per batch. A failed scan leaves the batch retryable.
pub fn apply_batch(
    store: &DurableKernelStateStore,
    kernel: &str,
    project: &RuntimeProject,
    facts: &[Value],
) -> Result<(), DaemonError> {
    if project.status() != RuntimeProjectStatus::Active {
        return Ok(());
    }
    let id = identity(kernel, project);
    if !store
        .notification_subscriptions(project.owner_user_id())?
        .iter()
        .any(|s| s.source_id == id)
    {
        return Ok(());
    }
    let mut inventory = Inventory::default();
    for workspace in project.workspace_ids() {
        let path = std::path::Path::new(workspace);
        if !path.is_absolute() || !path.is_dir() {
            return Err(error("Project folder unavailable. Retry when it is back."));
        }
        inventory.add_workspace(path)?;
    }
    for fact in facts {
        inventory.publish(store, kernel, project, fact)?;
    }
    Ok(())
}

// The general notification history is a bounded diagnostic window. Keep feed
// identities across an entire archive replay even on a busy machine.
pub(super) fn remember(
    tx: &rusqlite::Transaction<'_>,
    source: &str,
    occurrence: &str,
    now: u64,
) -> rusqlite::Result<bool> {
    const WEEK_MS: i64 = 7 * 24 * 60 * 60 * 1000;
    let now = i64::try_from(now)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
    tx.execute(
        "DELETE FROM notification_feed_delivery WHERE seen_ms < ?1",
        [now.saturating_sub(WEEK_MS)],
    )?;
    let inserted = tx.execute(
        "INSERT OR IGNORE INTO notification_feed_delivery (source_id, occurrence_id, seen_ms)
         VALUES (?1,?2,?3)",
        rusqlite::params![source, occurrence, now],
    )?;
    Ok(inserted > 0)
}

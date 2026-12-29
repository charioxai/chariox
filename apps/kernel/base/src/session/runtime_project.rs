// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use serde::{Deserialize, Serialize};

use super::unix_epoch_ms;

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeProjectKind {
    Default,
    Named,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeProjectStatus {
    Active,
    Archived,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionProjectSelection {
    // Serde discards extra fields on an internally tagged unit variant.
    Default {},
    Existing {
        project_id: String,
    },
    New {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
}

impl Default for SessionProjectSelection {
    fn default() -> Self {
        Self::Default {}
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectCopyOrigin {
    pub kernel_id: String,
    pub project_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeProject {
    id: String,
    owner_user_id: String,
    /// Compatibility shadow for clients and durable snapshots written before
    /// projects supported more than one Workspace. The first workspace in
    /// `workspace_ids` is mirrored here, but it is not the session primary.
    workspace_id: String,
    #[serde(default)]
    workspace_ids: Vec<String>,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    copy_origin: Option<ProjectCopyOrigin>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pinned_at_ms: Option<u64>,
    kind: RuntimeProjectKind,
    status: RuntimeProjectStatus,
    created_at_ms: u64,
    updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archived_at_ms: Option<u64>,
}

impl RuntimeProject {
    pub fn new(
        id: impl Into<String>,
        owner_user_id: impl Into<String>,
        workspace_id: impl Into<String>,
        name: impl Into<String>,
        kind: RuntimeProjectKind,
    ) -> Self {
        let now = unix_epoch_ms();
        let workspace_id = workspace_id.into();
        Self {
            id: id.into(),
            owner_user_id: owner_user_id.into(),
            workspace_ids: if workspace_id.is_empty() {
                vec![]
            } else {
                vec![workspace_id.clone()]
            },
            workspace_id,
            name: name.into(),
            copy_origin: None,
            pinned: false,
            pinned_at_ms: None,
            kind,
            status: RuntimeProjectStatus::Active,
            created_at_ms: now,
            updated_at_ms: now,
            archived_at_ms: None,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn change_owner(&mut self, old: &str, owner: &str) {
        if self.owner_user_id == old {
            self.owner_user_id = owner.into();
        }
    }

    pub fn copy_origin(&self) -> Option<&ProjectCopyOrigin> {
        self.copy_origin.as_ref()
    }

    pub fn set_copy_origin(&mut self, origin: Option<ProjectCopyOrigin>) {
        self.copy_origin = origin;
    }

    pub fn owner_user_id(&self) -> &str {
        &self.owner_user_id
    }

    pub fn workspace_id(&self) -> &str {
        self.workspace_ids
            .first()
            .map(String::as_str)
            .unwrap_or(&self.workspace_id)
    }

    pub fn workspace_ids(&self) -> &[String] {
        if self.workspace_ids.is_empty() && !self.workspace_id.is_empty() {
            std::slice::from_ref(&self.workspace_id)
        } else {
            &self.workspace_ids
        }
    }

    pub fn contains_workspace(&self, workspace_id: &str) -> bool {
        self.workspace_ids()
            .iter()
            .any(|candidate| candidate == workspace_id)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn kind(&self) -> RuntimeProjectKind {
        self.kind
    }

    pub fn status(&self) -> RuntimeProjectStatus {
        self.status
    }

    pub fn pinned(&self) -> bool {
        self.pinned
    }

    pub fn pinned_at_ms(&self) -> Option<u64> {
        self.pinned_at_ms
    }

    pub fn set_pinned(&mut self, pinned: bool) {
        if self.pinned != pinned {
            self.pinned_at_ms = pinned.then(super::unix_epoch_ms);
            self.pinned = pinned;
        }
    }

    pub fn created_at_ms(&self) -> u64 {
        self.created_at_ms
    }

    pub fn updated_at_ms(&self) -> u64 {
        self.updated_at_ms
    }

    pub fn archived_at_ms(&self) -> Option<u64> {
        self.archived_at_ms
    }

    pub fn rename(&mut self, name: String) {
        self.name = name;
        self.updated_at_ms = unix_epoch_ms();
    }

    pub fn replace_workspace_ids(&mut self, workspace_ids: Vec<String>) {
        self.workspace_id = workspace_ids.first().cloned().unwrap_or_default();
        self.workspace_ids = workspace_ids;
        self.updated_at_ms = unix_epoch_ms();
    }

    pub fn normalize_workspace_ids(&mut self) {
        if self.workspace_ids.is_empty() {
            if !self.workspace_id.is_empty() {
                self.workspace_ids.push(self.workspace_id.clone());
            }
        } else {
            self.workspace_id = self.workspace_ids[0].clone();
        }
    }

    pub fn archive(&mut self) {
        let now = unix_epoch_ms();
        self.status = RuntimeProjectStatus::Archived;
        self.updated_at_ms = now;
        self.archived_at_ms = Some(now);
    }

    pub fn restore(&mut self) {
        self.status = RuntimeProjectStatus::Active;
        self.updated_at_ms = unix_epoch_ms();
        self.archived_at_ms = None;
    }
}

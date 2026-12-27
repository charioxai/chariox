// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-10 / MP-11: owning startup admission, before session restoration or runtime admission.
use super::skill_reset::{self, RetiredSkillRoot, RetiredSkillRootKind};
use crate::{config::DaemonConfig, error::DaemonError};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

fn failure() -> DaemonError {
    DaemonError::LocalTransport { operation:"skills.v2.reset", message:"Skills v2 startup cleanup is incomplete; restore owned paths and retry before launching agents".into() }
}
fn absolute(path: &Path) -> Result<PathBuf, DaemonError> {
    if !path.is_absolute() {
        return Err(failure());
    }
    Ok(path.to_path_buf())
}
fn is_publication_package_isolation_root(isolation: &Path) -> bool {
    let Some(package) =
        std::env::var_os("CHARIOX_PUBLICATION_PACKAGE").filter(|value| !value.is_empty())
    else {
        return false;
    };
    let package = PathBuf::from(package);
    if !package.is_absolute() {
        return false;
    }
    if isolation == package || isolation.starts_with(&package) {
        return true;
    }
    match (
        std::fs::canonicalize(isolation),
        std::fs::canonicalize(&package),
    ) {
        (Ok(resolved_isolation), Ok(resolved_package)) => {
            resolved_isolation == resolved_package
                || resolved_isolation.starts_with(&resolved_package)
        }
        _ => false,
    }
}

fn roots(
    config: &DaemonConfig,
    home: &Path,
    global_owner: bool,
) -> Result<(Vec<RetiredSkillRoot>, Vec<PathBuf>), DaemonError> {
    let mut legacy = Vec::new();
    if global_owner {
        legacy.push(RetiredSkillRoot {
            path: home.join("skills"),
            kind: RetiredSkillRootKind::Installed,
        });
        legacy.push(RetiredSkillRoot {
            path: home.join("state/skill-materializations"),
            kind: RetiredSkillRootKind::Materialized,
        });
        legacy.push(RetiredSkillRoot {
            path: home.join("managed-context/kernel-context/user/skills"),
            kind: RetiredSkillRootKind::Installed,
        });
    }
    let private = absolute(&config.private_runtime_state_root())?;
    let private = match std::fs::canonicalize(&private) {
        Ok(resolved) => resolved,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => private,
        Err(_) => return Err(failure()),
    };
    legacy.push(RetiredSkillRoot {
        path: private.join("skill-materializations"),
        kind: RetiredSkillRootKind::Materialized,
    });
    if let Some(isolation) =
        std::env::var_os("CHARIOX_CAPABILITY_ISOLATION_ROOT").filter(|value| !value.is_empty())
    {
        let isolation = absolute(&PathBuf::from(isolation))?;
        if !is_publication_package_isolation_root(&isolation) {
            let isolation = match std::fs::canonicalize(&isolation) {
                Ok(path) => path,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => isolation,
                Err(_) => return Err(failure()),
            };
            legacy.push(RetiredSkillRoot {
                path: isolation.join("user/skills"),
                kind: RetiredSkillRootKind::Installed,
            });
            legacy.push(RetiredSkillRoot {
                path: isolation.join("state/skill-materializations"),
                kind: RetiredSkillRootKind::Materialized,
            });
        }
    }
    let mut seen = BTreeSet::new();
    legacy.retain(|root| {
        seen.insert((
            root.path.clone(),
            matches!(root.kind, RetiredSkillRootKind::Installed),
        ))
    });
    let global_artifacts = home.join("workflow-code");
    let private_artifacts = private.join("workflow-code");
    let mut artifacts = Vec::new();
    if global_owner || private_artifacts != global_artifacts {
        artifacts.extend(with_room_roots(private_artifacts));
    }
    if global_owner {
        artifacts.extend(with_room_roots(global_artifacts));
    }
    Ok((legacy, artifacts))
}
/// Room-scoped kernels keep their workflow artifacts one directory deeper, in `rooms/<session>`.
fn with_room_roots(root: PathBuf) -> Vec<PathBuf> {
    let mut roots = vec![root.clone()];
    if let Ok(rooms) = std::fs::read_dir(root.join("rooms")) {
        roots.extend(
            rooms
                .filter_map(Result::ok)
                .filter(|room| room.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|room| room.path()),
        );
    }
    roots
}

pub fn run(
    connection: &mut Connection,
    durable: &super::DurableKernelStateStore,
    config: &DaemonConfig,
) -> Result<bool, DaemonError> {
    let home = absolute(config.user_config_path.parent().ok_or_else(failure)?)?;
    std::fs::create_dir_all(&home).map_err(|_| failure())?;
    let home = std::fs::canonicalize(home).map_err(|_| failure())?;
    let (_storage, global_lock, inherited_names) =
        crate::skill::storage::SkillCatalogStorage::startup_scope(&home, durable.clone())?;
    let global_owner = global_lock.is_some();
    let completed:Option<String>=connection.query_row("SELECT metadata_value FROM durable_state_metadata WHERE owner_id='skills-v2' AND metadata_key='executable_reference_reset'",[],|row|row.get(0)).optional().map_err(|_|failure())?;
    if let Some(completed) = completed {
        if completed != "complete" {
            return Err(failure());
        }
        // Never reinterpret newly installed v2 sources.
        return Ok(global_owner);
    }
    let (legacy, artifacts) = roots(config, &home, global_owner)?;
    let mut names = crate::workflow_code::owned_workflow_skill_names(&artifacts)?;
    names.extend(inherited_names);
    skill_reset::reset(connection, &legacy, &names).map_err(|_| failure())?;
    let names = skill_reset::retired_skill_names(connection).map_err(|_| failure())?;
    crate::workflow_code::retire_owned_workflow_skill_artifacts(
        &artifacts,
        &names,
        &config.workflow_code_limits(),
    )?;
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| failure())?;
    for key in [
        "authority_reset",
        "filesystem_reset",
        "publication_reference_reset",
        "executable_database_reset",
    ] {
        let status:Option<String>=tx.query_row("SELECT metadata_value FROM durable_state_metadata WHERE owner_id='skills-v2' AND metadata_key=?1",[key],|row|row.get(0)).optional().map_err(|_|failure())?;
        if status.as_deref() != Some("complete") {
            return Err(failure());
        }
    }
    tx.execute("INSERT INTO durable_state_metadata(owner_id,metadata_key,metadata_value,updated_at_ms) VALUES('skills-v2','executable_reference_reset','complete',0) ON CONFLICT(owner_id,metadata_key) DO UPDATE SET metadata_value='complete'",[]).map_err(|_|failure())?;
    tx.commit().map_err(|_| failure())?;
    Ok(global_owner)
}

/// Runtime readiness is a durable startup certificate, not protocol support.
impl super::DurableKernelStateStore {
    pub fn skills_v2_reset_complete(&self) -> Result<bool, DaemonError> {
        let connection = self.lock_connection("skills.v2.reset_status")?;
        let count:i64=connection.query_row(
            "SELECT count(*) FROM durable_state_metadata WHERE owner_id='skills-v2' AND metadata_key IN ('authority_reset','filesystem_reset','publication_reference_reset','executable_reference_reset') AND metadata_value='complete'",
            [],|row|row.get(0)).map_err(|_|DaemonError::LocalTransport {operation:"skills.v2.reset_status",message:"cannot verify the Skills reset checkpoints".into()})?;
        Ok(count == 4)
    }
}

#[cfg(test)]
#[path = "skill_reset_startup_tests.rs"]
mod tests;

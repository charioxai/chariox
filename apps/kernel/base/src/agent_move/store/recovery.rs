//! A second, intact role of a local move can identify the agent even if the
//! other journal is torn. Never use a partial decode or the visible Move status.
use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Affected {
    agents: BTreeSet<String>,
    operations: BTreeSet<String>,
}

impl Affected {
    pub(super) fn contains_agent(&self, agent: &str) -> bool {
        self.agents.contains(agent)
    }

    pub(super) fn contains_operation(&self, operation: &str) -> bool {
        self.operations.contains(operation)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.agents.is_empty()
    }

    fn isolate(
        records: &mut MoveRecords,
        root: &Path,
        mut damaged: BTreeSet<PathBuf>,
    ) -> Result<Self, DaemonError> {
        let mut affected = Self::default();
        if damaged.is_empty() {
            return Ok(affected);
        }
        let mut identify = |identity: &AgentMoveIdentity, role: &str| {
            let path = AgentMoveStore::journal_path(root, &identity.operation_id, role);
            if damaged.remove(&path) {
                affected.agents.insert(identity.home_agent_id.clone());
            }
        };
        for home in records.homes.values() {
            let id = &home.identity;
            if home.original_agent.id() != id.home_agent_id
                || home.original_agent.session_id() != id.home_session_id
            {
                return Err(error("Move home agent differs from the original agent"));
            }
            if id.home_kernel_id == id.source_kernel_id {
                identify(id, "source");
            }
            if id.home_kernel_id == id.target_kernel_id {
                identify(id, "target");
            }
        }
        for source in records.sources.values() {
            let id = &source.identity;
            if id.home_kernel_id == id.source_kernel_id
                && source.session_id == id.home_session_id
                && source.agent_id == id.home_agent_id
            {
                identify(id, "home");
            }
        }
        for target in records.targets.values() {
            let id = &target.capture.identity;
            if id.home_kernel_id == id.target_kernel_id
                && target
                    .backing_agent_id
                    .as_ref()
                    .is_none_or(|agent| agent == &id.home_agent_id)
                && target
                    .backing_session_id
                    .as_ref()
                    .is_none_or(|room| room == &id.home_session_id)
            {
                identify(id, "home");
            }
        }
        if !damaged.is_empty() {
            return Err(error("Cannot identify the agent of a damaged move record"));
        }
        // Keep every generation of the affected agent out of restart recovery.
        // Otherwise an older completed generation could be taken for the latest.
        let agents = &affected.agents;
        let mut keep = |id: &str, agent: &str| {
            if agents.contains(agent) {
                affected.operations.insert(id.to_owned());
                false
            } else {
                true
            }
        };
        records
            .homes
            .retain(|id, home| keep(id, &home.identity.home_agent_id));
        records
            .sources
            .retain(|id, source| keep(id, &source.agent_id));
        records.targets.retain(|id, target| {
            keep(id, &target.capture.identity.home_agent_id)
                && target
                    .backing_agent_id
                    .as_deref()
                    .is_none_or(|agent| keep(id, agent))
        });
        Ok(affected)
    }
}

impl AgentMoveStore {
    pub(super) fn read_records(root: &Path) -> Result<(MoveRecords, Affected), DaemonError> {
        fs::create_dir_all(root).map_err(|_| error("Cannot open the move journal directory"))?;
        if !root
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_dir())
        {
            return Err(error("The move journal directory is not a local directory"));
        }
        let mut records = MoveRecords::default();
        let mut damaged = BTreeSet::new();
        for entry in fs::read_dir(root)
            .map_err(|_| error("Cannot enumerate the move journal; repair kernel state"))?
        {
            let entry = entry
                .map_err(|_| error("Cannot enumerate the move journal; repair kernel state"))?;
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let role = if name.ends_with(".home.json") {
                "home"
            } else if name.ends_with(".source.json") {
                "source"
            } else if name.ends_with(".target.json") {
                "target"
            } else {
                continue;
            };
            if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
                return Err(error(
                    "Move journal is not a regular file; repair kernel state",
                ));
            }
            let bytes = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(_) => {
                    damaged.insert(path);
                    continue;
                }
            };
            match role {
                "home" => {
                    let Ok(operation) = serde_json::from_slice::<HomeMoveOperation>(&bytes) else {
                        damaged.insert(path);
                        continue;
                    };
                    if path != Self::journal_path(root, &operation.identity.operation_id, role) {
                        return Err(error(
                            "Move journal identity differs from its filename; repair kernel state",
                        ));
                    }
                    records
                        .homes
                        .insert(operation.identity.operation_id.clone(), operation);
                }
                "source" => {
                    let Ok(source) = serde_json::from_slice::<MoveSource>(&bytes) else {
                        damaged.insert(path);
                        continue;
                    };
                    if path != Self::journal_path(root, &source.identity.operation_id, role) {
                        return Err(error("Move source journal identity differs from its filename; repair kernel state"));
                    }
                    records
                        .sources
                        .insert(source.identity.operation_id.clone(), source);
                }
                _ => {
                    let Ok(target) = serde_json::from_slice::<MoveTarget>(&bytes) else {
                        damaged.insert(path);
                        continue;
                    };
                    if path != Self::journal_path(root, &target.capture.identity.operation_id, role)
                    {
                        return Err(error("Move target journal identity differs from its filename; repair kernel state"));
                    }
                    records
                        .targets
                        .insert(target.capture.identity.operation_id.clone(), target);
                }
            }
        }
        let affected = Affected::isolate(&mut records, root, damaged)?;
        Ok((records, affected))
    }
}

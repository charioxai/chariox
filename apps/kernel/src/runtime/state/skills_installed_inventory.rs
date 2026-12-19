//! The skills of every installed provider, listed for a Project with no run.
//! A provider is installed when its executable resolves, as provider setup checks.
//! Each listing uses the provider's default account and its own documented tool:
//! Claude's skill folders, Codex skills/list and OpenCode's /skill on the managed
//! account server the model catalog already uses, OpenCode's folders otherwise.
use super::*;
use crate::provider::skill_inventory::{
    capture_launch_skill_environment, inventory_for_binding, NativeSkillInventory,
    NativeSkillInventoryCache, ProviderListing, SkillInventoryBinding,
};
use crate::skill::v2::{NativeSkillEntry, SkillSelection};
use std::sync::Mutex as StdMutex;

const EXECUTION_PREFIX: &str = "installed:";

#[derive(Default)]
struct InstalledInventory {
    version: Option<String>,
    inventory: NativeSkillInventoryCache,
}

#[derive(Default)]
pub(super) struct InstalledSkillInventories {
    listings: StdMutex<BTreeMap<String, Arc<StdMutex<InstalledInventory>>>>,
}

impl InstalledSkillInventories {
    fn listing(&self, execution_id: &str) -> Arc<StdMutex<InstalledInventory>> {
        let mut listings = self
            .listings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !listings.contains_key(execution_id) && listings.len() >= 128 {
            if let Some(key) = listings.keys().next().cloned() {
                listings.remove(&key);
            }
        }
        listings.entry(execution_id.into()).or_default().clone()
    }
}

fn failure(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "skills.v2.installed_inventory",
        message: message.into(),
    }
}

/// `installed:<provider>:<kernel>:<Project>`: what Details and Import need to list
/// the same skills again without a run.
pub(super) fn installed_execution_id(provider: &str, daemon_id: &str, project_id: &str) -> String {
    format!("{EXECUTION_PREFIX}{provider}:{daemon_id}:{project_id}")
}

/// The provider and Project an installed execution id names on this kernel.
pub(super) struct InstalledExecution {
    pub provider: &'static str,
    pub project_id: String,
}

pub(super) fn parse_installed_execution_id(
    execution_id: &str,
    daemon_id: &str,
) -> Option<Result<InstalledExecution, DaemonError>> {
    let rest = execution_id.strip_prefix(EXECUTION_PREFIX)?;
    let parsed = rest.split_once(':').and_then(|(provider, rest)| {
        let provider = crate::provider::PROVIDER_IDS
            .into_iter()
            .find(|known| *known == provider)?;
        let project_id = rest.strip_prefix(daemon_id)?.strip_prefix(':')?;
        (!project_id.is_empty()).then(|| InstalledExecution {
            provider,
            project_id: project_id.into(),
        })
    });
    Some(parsed.ok_or_else(|| {
        failure("this provider skill was listed by another kernel or Project; refresh Skills")
    }))
}

fn installed_executable(provider: &str) -> Result<PathBuf, DaemonError> {
    match provider {
        "claude" => crate::provider::resolve_claude_executable(),
        "codex" => crate::provider::resolve_codex_executable(),
        "opencode" => crate::provider::resolve_opencode_executable(),
        "antigravity" => crate::provider::resolve_antigravity_executable(),
        _ => Err(failure("this provider has no native skills inventory")),
    }
}

impl KernelRuntimeState {
    /// The inventories of every installed provider for the Project, except the family in
    /// `listed_by_run`, whose focused run already lists them. A provider that is not
    /// installed lists nothing; one whose listing fails is logged and left out.
    pub(super) fn installed_native_inventories(
        &self,
        user: &str,
        project_id: &str,
        catalog_revision: u64,
        listed_by_run: Option<&str>,
    ) -> Vec<NativeSkillInventory> {
        let mut inventories = Vec::new();
        for provider in crate::provider::PROVIDER_IDS {
            if listed_by_run == Some(provider) || installed_executable(provider).is_err() {
                continue;
            }
            match self.installed_skill_inventory(user, provider, project_id, catalog_revision) {
                Ok(Some(inventory)) => inventories.push(inventory),
                Ok(None) => {}
                Err(error) => crate::logging::warn_with_fields(
                    "daemon.skills",
                    "installed provider skills could not be listed",
                    serde_json::json!({
                        "provider": provider,
                        "project_id": project_id,
                        "error": error.to_string(),
                    }),
                ),
            }
        }
        inventories
    }

    /// The skills of every installed provider for the Project, except the families in
    /// `listed_by_run`, whose focused run already lists them. A provider that is not
    /// installed lists nothing; one whose listing fails is logged and left out.
    pub(super) fn installed_native_entries(
        &self,
        user: &str,
        project_id: &str,
        catalog_revision: u64,
        listed_by_run: Option<&str>,
    ) -> Vec<NativeSkillEntry> {
        self.installed_native_inventories(user, project_id, catalog_revision, listed_by_run)
            .into_iter()
            .flat_map(|inventory| inventory.entries)
            .collect()
    }

    /// The inventory a Details or Import selection of an installed provider names.
    pub(super) fn installed_skill_inventory_for(
        &self,
        user: &str,
        selection: &SkillSelection,
        catalog_revision: u64,
    ) -> Option<Result<NativeSkillInventory, DaemonError>> {
        let SkillSelection::Native { execution_id, .. } = selection else {
            return None;
        };
        let daemon_id = self.owned.config_projection.snapshot().daemon_id;
        let execution = parse_installed_execution_id(execution_id, &daemon_id)?;
        Some(execution.and_then(|execution| {
            self.installed_skill_inventory(
                user,
                execution.provider,
                &execution.project_id,
                catalog_revision,
            )?
            .ok_or_else(|| failure("sign in to this provider on this kernel to see its skills"))
        }))
    }

    /// `None` when `user` has no account of this provider here: the provider's own
    /// home on this machine holds the host owner's accounts, never anyone else's.
    fn installed_skill_inventory(
        &self,
        user: &str,
        provider: &'static str,
        project_id: &str,
        catalog_revision: u64,
    ) -> Result<Option<NativeSkillInventory>, DaemonError> {
        let executable = installed_executable(provider)?;
        self.ensure_skill_project_visible(Some(project_id), user)?;
        let project = self.owned.session_store.get_project(project_id)?;
        let folder = project
            .workspace_ids()
            .first()
            .map(String::as_str)
            .unwrap_or_else(|| project.workspace_id());
        // A Project with no folder lists only the provider's account skills: they are
        // listed from an empty folder of its own.
        let folder = if folder.is_empty() {
            let empty = std::env::temp_dir().join("chariox-skills-no-project-folder");
            std::fs::create_dir_all(&empty)
                .map_err(|_| failure("the folder for account skills could not be created"))?;
            empty
        } else {
            PathBuf::from(folder)
        };
        let root = std::fs::canonicalize(folder)
            .map_err(|_| failure("the Project folder is unavailable"))?;
        let owner = self.provider_account_authority_owner_user_id(user);
        let registry = &self.owned.provider_account_profiles;
        let default_profile = registry
            .list(&owner, Some(provider))?
            .into_iter()
            .find(|profile| profile.is_default);
        // With no account set up, the host owner's provider runs on its own default home.
        let (account_profile, account_environment) = match default_profile {
            Some(profile) => {
                let environment =
                    registry.resolve_environment(&owner, provider, &profile.profile_id)?;
                (profile.profile_id, environment)
            }
            None if self.skills_host_owner(user) => ("default".to_string(), BTreeMap::new()),
            None => return Ok(None),
        };
        let environment = capture_launch_skill_environment(&account_environment, &[]);
        let config = self.owned.config_projection.snapshot();
        let daemon_id = config.daemon_id.clone();
        let cache_root = config.private_runtime_state_root();
        let execution_id = installed_execution_id(provider, &daemon_id, project_id);
        let listing = self
            .owned
            .installed_skill_inventories
            .listing(&execution_id);
        let mut listing = listing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        // Row 1362: check OpenCode's cached installed-skills snapshot and verify on-disk skill
        // roots/digests BEFORE spawning `opencode serve`, so repeat Skills opens and reloads with
        // no active OpenCode agent never cold-spawn the Bun daemon.
        if provider == "opencode" {
            if let Some(cached) = crate::provider::get_cached_opencode_skills(
                &cache_root,
                &owner,
                &account_profile,
                &execution_id,
                &root,
                &account_environment,
            ) {
                let binding = SkillInventoryBinding {
                    provider: provider.into(),
                    provider_version: cached.provider_version.clone(),
                    account_profile: account_profile.clone(),
                    execution_id: execution_id.clone(),
                    cwd: root.clone(),
                    environment: environment.clone(),
                    project_id: Some(project_id.into()),
                    catalog_revision,
                    source_revision: 0,
                    started_at_ms: u64::MAX,
                };
                if let Ok(on_disk) = crate::provider::skill_inventory::filesystem_skill_candidates(
                    &binding,
                    &root,
                    &[],
                ) {
                    if on_disk_skill_entries(&on_disk) == cached.on_disk_entries
                        && !crate::provider::opencode_listing_is_stale(&cached.candidates, &on_disk)
                    {
                        if let Ok(inventory) = NativeSkillInventory::from_candidates(
                            &binding,
                            cached.candidates.clone(),
                        ) {
                            if inventory.physical_digests() == &cached.physical_digests {
                                listing.version = Some(cached.provider_version);
                                return Ok(Some(inventory));
                            }
                        }
                    }
                }
            }
        }

        let opencode_cache_generation = (provider == "opencode")
            .then(|| crate::provider::opencode_cache_profile_generation(&owner, &account_profile));
        let endpoint = match provider {
            "codex" => Some(crate::provider::ensure_codex_account_endpoint(
                &owner,
                &account_profile,
                account_environment.clone(),
            )?),
            "opencode" => Some(crate::provider::ensure_opencode_account_endpoint(
                &owner,
                &account_profile,
                account_environment.clone(),
            )?),
            _ => None,
        };
        if listing.version.is_none() || provider == "opencode" {
            listing.version = Some(match (provider, endpoint.as_deref()) {
                ("codex", Some(endpoint)) => {
                    crate::provider::CodexClient::new(&execution_id, endpoint)?
                        .native_skill_server_version()?
                }
                ("opencode", Some(endpoint)) => {
                    crate::provider::OpenCodeClient::new(&execution_id, endpoint)?
                        .native_skill_server_version()?
                }
                _ => crate::provider::probe_claude_skill_version(&executable, &environment)?,
            });
        }
        let provider_version = listing.version.clone().expect("resolved above");
        let binding = SkillInventoryBinding {
            provider: provider.into(),
            provider_version: provider_version.clone(),
            account_profile: account_profile.clone(),
            execution_id: execution_id.clone(),
            cwd: root.clone(),
            environment,
            project_id: Some(project_id.into()),
            catalog_revision,
            source_revision: 0,
            // No process yet: a provider started now loads every skill on disk.
            started_at_ms: u64::MAX,
        };
        // For OpenCode we only reach this path after a cache miss (or change on disk/config),
        // so bypass the 2s inner cache and query the server freshly.
        let force_refresh = provider == "opencode";
        let inventory = inventory_for_binding(
            &binding,
            &mut listing.inventory,
            ProviderListing {
                client_id: &execution_id,
                endpoint: endpoint.as_deref(),
                opencode_agent: "build",
            },
            &root,
            &[],
            force_refresh,
        )?;
        if provider == "opencode" {
            if let Some(candidates) = listing.inventory.last_candidates() {
                if let Ok(on_disk) = crate::provider::skill_inventory::filesystem_skill_candidates(
                    &binding,
                    &root,
                    &[],
                ) {
                    crate::provider::store_cached_opencode_skills(
                        &cache_root,
                        &owner,
                        &account_profile,
                        &execution_id,
                        &root,
                        &account_environment,
                        opencode_cache_generation.unwrap_or(0),
                        crate::provider::CachedOpenCodeSkills {
                            provider_version,
                            candidates: candidates.to_vec(),
                            physical_digests: inventory.physical_digests().clone(),
                            on_disk_entries: on_disk_skill_entries(&on_disk),
                        },
                    );
                }
            }
        }
        Ok(Some(inventory))
    }
}

fn on_disk_skill_entries(
    candidates: &[crate::provider::skill_inventory::NativeSkillCandidate],
) -> Vec<(String, PathBuf)> {
    let mut entries: Vec<(String, PathBuf)> = candidates
        .iter()
        .map(|candidate| (candidate.invocation_name(), candidate.skill_file.clone()))
        .collect();
    entries.sort();
    entries
}

#[cfg(test)]
#[path = "skills_installed_inventory_tests.rs"]
mod tests;

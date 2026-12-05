use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::state::valid_identifier;
use crate::managed_context::development::{
    DevelopmentRepositoryRole, DevelopmentSourceRepositoryBinding,
};
use crate::managed_context::package::{
    ManagedContextDevelopmentSelection, ManagedContextEventConnectionSelection,
    ManagedContextGitCredentialSelection, ManagedContextKernelSelection, ManagedContextPlanBinding,
    ManagedContextProviderAccount, ManagedContextProviderAccountSelection,
    ManagedContextSourceProject, MAX_MANAGED_CONTEXT_PROJECTS,
};

const MAX_CONTEXT_PLAN_BYTES: usize = 72 * 1024;
const MAX_REFERENCE_BYTES: usize = 4 * 1024;
const MAX_PROVIDER_ACCOUNTS: usize = 16;
const MAX_GIT_CREDENTIALS: usize = 16;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedKernelContextPlan {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    destination: Option<crate::managed_context::owner_managed::OwnerManagedDestination>,
    schema_version: u32,
    context_id: String,
    plan_digest: String,
    source: Option<ManagedKernelContextSource>,
    kernel_context: ManagedKernelContextSelection,
    development_setup: ManagedKernelDevelopmentSetup,
    provider_accounts: ManagedKernelProviderAccounts,
    git_credentials: ManagedKernelGitCredentials,
    /// Only owner-managed copies select event connections. The field is left out
    /// of the plan and its digest while none are selected, so a plan Cloud
    /// issues keeps the digest it was issued with.
    #[serde(
        default,
        skip_serializing_if = "ManagedContextEventConnectionSelection::is_none"
    )]
    event_connections: ManagedContextEventConnectionSelection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ManagedKernelContextSource {
    source_target_id: String,
    relay_realm_id: String,
    machine_id: String,
    kernel_id: String,
    key_thumbprint: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ManagedKernelContextSelection {
    Empty,
    SourceKernel,
    SourceKernelWithoutCredentials,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum ManagedKernelDevelopmentSetup {
    Empty,
    SourceProjects {
        projects: Vec<ManagedKernelSourceProject>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ManagedKernelSourceProject {
    project_id: String,
    repositories: Vec<ManagedKernelRepositorySelection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ManagedKernelRepositorySelection {
    role: ManagedKernelRepositoryRole,
    workspace_id: String,
    worktree_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ManagedKernelRepositoryRole {
    Primary,
    Supporting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum ManagedKernelProviderAccounts {
    None,
    Selected {
        accounts: Vec<ManagedKernelProviderAccount>,
    },
    /// Row 582: every login of the owner on the source kernel, resolved when it exports.
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ManagedKernelProviderAccount {
    provider: String,
    account_profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum ManagedKernelGitCredentials {
    None,
    Selected { credential_ids: Vec<String> },
}

impl ManagedKernelContextPlan {
    pub(crate) fn for_owner_managed(
        config: &crate::config::DaemonConfig,
        selection: &crate::managed_context::owner_managed::OwnerManagedTransfer,
    ) -> Result<Self, &'static str> {
        let profile = config
            .cloud_relay
            .as_ref()
            .ok_or("source kernel has no Cloud profile")?;
        let mut value = serde_json::json!({
            "schemaVersion": 1,
            "contextId": format!("owner-context-{:032x}", rand::random::<u128>()),
            "planDigest": format!("sha256:{}", "0".repeat(64)),
            "source": {
                "sourceTargetId": config.daemon_id,
                "relayRealmId": profile.realm_id,
                "machineId": profile.machine_id.as_deref().ok_or("source kernel has no machine")?,
                "kernelId": config.daemon_id,
                "keyThumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key),
            },
            "kernelContext": selection.context_selection.kernel_context,
            "developmentSetup": selection.context_selection.development_setup,
            "providerAccounts": {"kind":"none"},
            "gitCredentials": {"kind":"none"},
            "eventConnections": selection.context_selection.event_connections,
            "destination": {"kind":"owner_managed_machine", "machineId": selection.target.machine_id, "kernelId": selection.target.kernel_id}
        });
        let mut plan: Self =
            serde_json::from_value(value.take()).map_err(|_| "invalid owner context selection")?;
        plan.plan_digest = plan.compute_digest()?;
        plan.validate()?;
        crate::managed_context::owner_managed::validate_credential_free_plan(
            &plan.package_binding(),
        )
        .map_err(|_| "owner-managed context cannot include credentials")?;
        Ok(plan)
    }

    pub(crate) fn context_id(&self) -> &str {
        &self.context_id
    }

    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        let encoded =
            serde_json::to_vec(self).map_err(|_| "managed context plan is not serializable")?;
        if self.schema_version != 1
            || !valid_identifier(&self.context_id)
            || !valid_digest(&self.plan_digest)
            || encoded.len() > MAX_CONTEXT_PLAN_BYTES
        {
            return Err("managed context plan identity is invalid");
        }
        if let Some(source) = &self.source {
            if !valid_identifier(&source.source_target_id)
                || !valid_identifier(&source.relay_realm_id)
                || !valid_identifier(&source.machine_id)
                || !valid_identifier(&source.kernel_id)
                || !valid_thumbprint(&source.key_thumbprint)
            {
                return Err("managed context plan source is invalid");
            }
        }
        if self.destination.is_some() {
            crate::managed_context::package::validate_plan_binding(&self.package_binding())
                .map_err(|_| "owner-managed context binding is invalid")?;
        } else if self.kernel_context
            == ManagedKernelContextSelection::SourceKernelWithoutCredentials
        {
            return Err("credential-free context requires an owner-managed destination");
        }
        self.validate_development()?;
        self.validate_provider_accounts()?;
        self.validate_git_credentials()?;
        self.validate_event_connections()?;
        let source_required = self.kernel_context != ManagedKernelContextSelection::Empty
            || matches!(
                self.development_setup,
                ManagedKernelDevelopmentSetup::SourceProjects { .. }
            )
            || matches!(
                self.provider_accounts,
                ManagedKernelProviderAccounts::Selected { .. } | ManagedKernelProviderAccounts::All
            )
            || matches!(
                self.git_credentials,
                ManagedKernelGitCredentials::Selected { .. }
            )
            || !self.event_connections.is_none();
        if (source_required || self.destination.is_some()) != self.source.is_some() {
            return Err("managed context plan source selection is inconsistent");
        }
        if self.compute_digest()? != self.plan_digest {
            return Err("managed context plan digest is invalid");
        }
        Ok(())
    }

    pub(crate) fn source_binding(&self) -> Option<ManagedKernelContextSourceBinding<'_>> {
        self.source
            .as_ref()
            .map(|source| ManagedKernelContextSourceBinding {
                relay_realm_id: &source.relay_realm_id,
                machine_id: &source.machine_id,
                kernel_id: &source.kernel_id,
                key_thumbprint: &source.key_thumbprint,
            })
    }

    pub(crate) fn source_project_ids(&self) -> Vec<&str> {
        match &self.development_setup {
            ManagedKernelDevelopmentSetup::SourceProjects { projects } => projects
                .iter()
                .map(|project| project.project_id.as_str())
                .collect(),
            ManagedKernelDevelopmentSetup::Empty => Vec::new(),
        }
    }

    pub(crate) fn package_binding(&self) -> ManagedContextPlanBinding {
        ManagedContextPlanBinding {
            destination: self.destination.clone(),
            context_id: self.context_id.clone(),
            plan_digest: self.plan_digest.clone(),
            kernel_context: match self.kernel_context {
                ManagedKernelContextSelection::Empty => ManagedContextKernelSelection::Empty,
                ManagedKernelContextSelection::SourceKernelWithoutCredentials => {
                    ManagedContextKernelSelection::SourceKernelWithoutCredentials
                }
                ManagedKernelContextSelection::SourceKernel => {
                    ManagedContextKernelSelection::SourceKernel
                }
            },
            development: match &self.development_setup {
                ManagedKernelDevelopmentSetup::Empty => ManagedContextDevelopmentSelection::Empty,
                ManagedKernelDevelopmentSetup::SourceProjects { projects } => {
                    ManagedContextDevelopmentSelection::SourceProjects {
                        projects: projects
                            .iter()
                            .map(|project| ManagedContextSourceProject {
                                project_id: project.project_id.clone(),
                                repositories: project
                                    .repositories
                                    .iter()
                                    .map(|repository| DevelopmentSourceRepositoryBinding {
                                        role: match repository.role {
                                            ManagedKernelRepositoryRole::Primary => {
                                                DevelopmentRepositoryRole::Primary
                                            }
                                            ManagedKernelRepositoryRole::Supporting => {
                                                DevelopmentRepositoryRole::Supporting
                                            }
                                        },
                                        workspace_id: repository.workspace_id.clone(),
                                        worktree_id: repository.worktree_id.clone(),
                                    })
                                    .collect(),
                            })
                            .collect(),
                    }
                }
            },
            provider_accounts: match &self.provider_accounts {
                ManagedKernelProviderAccounts::None => ManagedContextProviderAccountSelection::None,
                ManagedKernelProviderAccounts::All => ManagedContextProviderAccountSelection::All,
                ManagedKernelProviderAccounts::Selected { accounts } => {
                    ManagedContextProviderAccountSelection::Selected {
                        accounts: accounts
                            .iter()
                            .map(|account| ManagedContextProviderAccount {
                                provider: account.provider.clone(),
                                account_profile: account.account_profile.clone(),
                            })
                            .collect(),
                    }
                }
            },
            git_credentials: match &self.git_credentials {
                ManagedKernelGitCredentials::None => ManagedContextGitCredentialSelection::None,
                ManagedKernelGitCredentials::Selected { credential_ids } => {
                    ManagedContextGitCredentialSelection::Selected {
                        credential_ids: credential_ids.clone(),
                    }
                }
            },
            event_connections: self.event_connections.clone(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.source.is_none()
            && self.kernel_context == ManagedKernelContextSelection::Empty
            && matches!(self.development_setup, ManagedKernelDevelopmentSetup::Empty)
            && matches!(self.provider_accounts, ManagedKernelProviderAccounts::None)
            && matches!(self.git_credentials, ManagedKernelGitCredentials::None)
            && self.event_connections.is_none()
    }

    fn validate_development(&self) -> Result<(), &'static str> {
        let ManagedKernelDevelopmentSetup::SourceProjects { projects } = &self.development_setup
        else {
            return Ok(());
        };
        if projects.is_empty() || projects.len() > MAX_MANAGED_CONTEXT_PROJECTS {
            return Err("managed context development selection is invalid");
        }
        let mut project_ids = HashSet::new();
        for project in projects {
            if !valid_identifier(&project.project_id)
                || project.repositories.is_empty()
                || !project_ids.insert(project.project_id.as_str())
            {
                return Err("managed context development selection is invalid");
            }
            let mut primary_count = 0;
            let mut identities = HashSet::new();
            for repository in &project.repositories {
                if repository.role == ManagedKernelRepositoryRole::Primary {
                    primary_count += 1;
                }
                if !valid_reference(&repository.workspace_id)
                    || repository
                        .worktree_id
                        .as_deref()
                        .is_some_and(|value| !valid_reference(value))
                    || !identities.insert((
                        repository.workspace_id.as_str(),
                        repository.worktree_id.as_deref(),
                    ))
                {
                    return Err("managed context repository selection is invalid");
                }
            }
            if primary_count != 1 {
                return Err("managed context repository selection must have one primary");
            }
        }
        Ok(())
    }

    fn validate_provider_accounts(&self) -> Result<(), &'static str> {
        let ManagedKernelProviderAccounts::Selected { accounts } = &self.provider_accounts else {
            // `None` and `All` name no accounts; `All` still needs a source (see `validate`).
            return Ok(());
        };
        if accounts.is_empty() || accounts.len() > MAX_PROVIDER_ACCOUNTS {
            return Err("managed context provider account selection is invalid");
        }
        let mut previous: Option<(&str, &str)> = None;
        for account in accounts {
            if !valid_identifier(&account.provider) || !valid_identifier(&account.account_profile) {
                return Err("managed context provider account selection is invalid");
            }
            let current = (account.provider.as_str(), account.account_profile.as_str());
            if previous.is_some_and(|value| value >= current) {
                return Err("managed context provider account selection is not canonical");
            }
            previous = Some(current);
        }
        Ok(())
    }

    fn validate_git_credentials(&self) -> Result<(), &'static str> {
        let ManagedKernelGitCredentials::Selected { credential_ids } = &self.git_credentials else {
            return Ok(());
        };
        if credential_ids.is_empty() || credential_ids.len() > MAX_GIT_CREDENTIALS {
            return Err("managed context Git credential selection is invalid");
        }
        let mut previous: Option<&str> = None;
        for credential_id in credential_ids {
            if !valid_identifier(credential_id)
                || previous.is_some_and(|value| value >= credential_id.as_str())
            {
                return Err("managed context Git credential selection is not canonical");
            }
            previous = Some(credential_id);
        }
        Ok(())
    }

    fn validate_event_connections(&self) -> Result<(), &'static str> {
        crate::managed_context::package::validate_plan_event_connections(
            self.destination.is_some(),
            &self.event_connections,
        )
        .map_err(|_| "managed context event connection selection is invalid")
    }

    fn compute_digest(&self) -> Result<String, &'static str> {
        let mut value = serde_json::json!({
            "schemaVersion": self.schema_version,
            "source": self.source,
            "kernelContext": self.kernel_context,
            "developmentSetup": self.development_setup,
            "providerAccounts": self.provider_accounts,
            "gitCredentials": self.git_credentials,
        });
        if !self.event_connections.is_none() {
            value["eventConnections"] = serde_json::to_value(&self.event_connections)
                .map_err(|_| "invalid event connections")?;
        }
        if let Some(destination) = &self.destination {
            value["destination"] =
                serde_json::to_value(destination).map_err(|_| "invalid destination")?;
        }
        let encoded = serde_json::to_vec(&canonical_json_value(&value))
            .map_err(|_| "managed context plan is not serializable")?;
        Ok(format!("sha256:{:x}", Sha256::digest(encoded)))
    }

    #[cfg(test)]
    pub(crate) fn source_project_for_tests(
        context_id: &str,
        relay_realm_id: &str,
        source_kernel_id: &str,
        source_key_thumbprint: &str,
        project_id: &str,
    ) -> Self {
        let mut plan = Self {
            destination: None,
            schema_version: 1,
            context_id: context_id.to_string(),
            plan_digest: format!("sha256:{}", "0".repeat(64)),
            source: Some(ManagedKernelContextSource {
                source_target_id: "source-target-test".to_string(),
                relay_realm_id: relay_realm_id.to_string(),
                machine_id: "source-machine-test".to_string(),
                kernel_id: source_kernel_id.to_string(),
                key_thumbprint: source_key_thumbprint.to_string(),
            }),
            kernel_context: ManagedKernelContextSelection::SourceKernel,
            development_setup: ManagedKernelDevelopmentSetup::SourceProjects {
                projects: vec![ManagedKernelSourceProject {
                    project_id: project_id.to_string(),
                    repositories: vec![ManagedKernelRepositorySelection {
                        role: ManagedKernelRepositoryRole::Primary,
                        workspace_id: "workspace-primary".to_string(),
                        worktree_id: None,
                    }],
                }],
            },
            provider_accounts: ManagedKernelProviderAccounts::None,
            git_credentials: ManagedKernelGitCredentials::None,
            event_connections: ManagedContextEventConnectionSelection::None,
        };
        plan.plan_digest = plan.compute_digest().expect("test plan digest");
        plan
    }

    #[cfg(test)]
    pub(crate) fn source_project_with_repositories_for_tests(
        context_id: &str,
        relay_realm_id: &str,
        source_machine_id: &str,
        source_kernel_id: &str,
        source_key_thumbprint: &str,
        project_id: &str,
        repositories: Vec<(DevelopmentRepositoryRole, String, Option<String>)>,
    ) -> Self {
        let mut plan = Self {
            destination: None,
            schema_version: 1,
            context_id: context_id.to_string(),
            plan_digest: format!("sha256:{}", "0".repeat(64)),
            source: Some(ManagedKernelContextSource {
                source_target_id: "source-target-test".to_string(),
                relay_realm_id: relay_realm_id.to_string(),
                machine_id: source_machine_id.to_string(),
                kernel_id: source_kernel_id.to_string(),
                key_thumbprint: source_key_thumbprint.to_string(),
            }),
            kernel_context: ManagedKernelContextSelection::Empty,
            development_setup: ManagedKernelDevelopmentSetup::SourceProjects {
                projects: vec![ManagedKernelSourceProject {
                    project_id: project_id.to_string(),
                    repositories: repositories
                        .into_iter()
                        .map(
                            |(role, workspace_id, worktree_id)| ManagedKernelRepositorySelection {
                                role: match role {
                                    DevelopmentRepositoryRole::Primary => {
                                        ManagedKernelRepositoryRole::Primary
                                    }
                                    DevelopmentRepositoryRole::Supporting => {
                                        ManagedKernelRepositoryRole::Supporting
                                    }
                                },
                                workspace_id,
                                worktree_id,
                            },
                        )
                        .collect(),
                }],
            },
            provider_accounts: ManagedKernelProviderAccounts::None,
            git_credentials: ManagedKernelGitCredentials::None,
            event_connections: ManagedContextEventConnectionSelection::None,
        };
        plan.plan_digest = plan.compute_digest().expect("test plan digest");
        plan
    }

    /// An otherwise empty plan that selects `accounts` (provider, profile) from a source kernel.
    #[cfg(test)]
    pub(crate) fn provider_accounts_for_tests(
        context_id: &str,
        source_kernel_id: &str,
        source_key_thumbprint: &str,
        accounts: &[(&str, &str)],
    ) -> Self {
        let mut plan = Self::empty_for_tests(context_id);
        plan.source = Some(ManagedKernelContextSource {
            source_target_id: "source-target-test".to_string(),
            relay_realm_id: "realm".to_string(),
            machine_id: source_kernel_id.to_string(),
            kernel_id: source_kernel_id.to_string(),
            key_thumbprint: source_key_thumbprint.to_string(),
        });
        plan.provider_accounts = ManagedKernelProviderAccounts::Selected {
            accounts: accounts
                .iter()
                .map(|(provider, account_profile)| ManagedKernelProviderAccount {
                    provider: provider.to_string(),
                    account_profile: account_profile.to_string(),
                })
                .collect(),
        };
        plan.plan_digest = plan.compute_digest().expect("test plan digest");
        plan
    }

    /// A copy of the source kernel itself, selecting no login.
    #[cfg(test)]
    pub(crate) fn source_kernel_for_tests(
        context_id: &str,
        source_kernel_id: &str,
        source_key_thumbprint: &str,
    ) -> Self {
        let mut plan = Self::provider_accounts_for_tests(
            context_id,
            source_kernel_id,
            source_key_thumbprint,
            &[],
        );
        plan.provider_accounts = ManagedKernelProviderAccounts::None;
        plan.kernel_context = ManagedKernelContextSelection::SourceKernel;
        plan.plan_digest = plan.compute_digest().expect("test plan digest");
        plan
    }

    /// A fresh machine (`kernel_context: Empty`) installing all provider logins from a source kernel.
    #[cfg(test)]
    pub(crate) fn all_providers_for_tests(
        context_id: &str,
        source_kernel_id: &str,
        source_key_thumbprint: &str,
    ) -> Self {
        let mut plan = Self::provider_accounts_for_tests(
            context_id,
            source_kernel_id,
            source_key_thumbprint,
            &[],
        );
        plan.provider_accounts = ManagedKernelProviderAccounts::All;
        plan.kernel_context = ManagedKernelContextSelection::Empty;
        plan.plan_digest = plan.compute_digest().expect("test plan digest");
        plan
    }

    #[cfg(test)]
    pub(crate) fn empty_for_tests(context_id: &str) -> Self {
        let mut plan = Self {
            destination: None,
            schema_version: 1,
            context_id: context_id.to_string(),
            plan_digest: format!("sha256:{}", "0".repeat(64)),
            source: None,
            kernel_context: ManagedKernelContextSelection::Empty,
            development_setup: ManagedKernelDevelopmentSetup::Empty,
            provider_accounts: ManagedKernelProviderAccounts::None,
            git_credentials: ManagedKernelGitCredentials::None,
            event_connections: ManagedContextEventConnectionSelection::None,
        };
        plan.plan_digest = plan.compute_digest().expect("test plan digest");
        plan
    }
}

pub(crate) struct ManagedKernelContextSourceBinding<'a> {
    pub(crate) relay_realm_id: &'a str,
    pub(crate) machine_id: &'a str,
    pub(crate) kernel_id: &'a str,
    pub(crate) key_thumbprint: &'a str,
}

impl fmt::Debug for ManagedKernelContextPlan {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ManagedKernelContextPlan")
            .field("schema_version", &self.schema_version)
            .field("context_id", &self.context_id)
            .field("plan_digest", &self.plan_digest)
            .field("has_source", &self.source.is_some())
            .field("kernel_context", &self.kernel_context)
            .field(
                "development_kind",
                &if self.source_project_ids().is_empty() {
                    "empty"
                } else {
                    "source_projects"
                },
            )
            .finish_non_exhaustive()
    }
}

fn canonical_json_value(value: &Value) -> Value {
    match value {
        Value::Array(values) => Value::Array(values.iter().map(canonical_json_value).collect()),
        Value::Object(values) => {
            let mut keys = values.keys().collect::<Vec<_>>();
            keys.sort();
            let mut canonical = serde_json::Map::new();
            for key in keys {
                canonical.insert(key.clone(), canonical_json_value(&values[key]));
            }
            Value::Object(canonical)
        }
        value => value.clone(),
    }
}

fn valid_reference(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.len() <= MAX_REFERENCE_BYTES
        && !value
            .bytes()
            .any(|byte| matches!(byte, b'\0' | b'\r' | b'\n'))
}

fn valid_thumbprint(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn valid_digest(value: &str) -> bool {
    value.len() == 71 && value.starts_with("sha256:") && valid_thumbprint(&value[7..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_plan_digest_matches_the_cloud_canonical_contract() {
        let plan = ManagedKernelContextPlan::source_project_for_tests(
            "managed_ctx_test",
            "realm-1",
            "source-kernel",
            &"a".repeat(64),
            "project-chariox",
        );
        assert_eq!(
            plan.plan_digest,
            "sha256:3f09aafde3e001417083cd68a611ff8a3d0b881fdcc71d33ab5585993167462a"
        );
        plan.validate().expect("valid Cloud-compatible plan");
    }

    #[test]
    fn context_plan_rejects_tampered_digest_and_ambiguous_sources() {
        let mut plan = ManagedKernelContextPlan::empty_for_tests("managed_ctx_empty");
        assert!(plan.is_empty());
        plan.plan_digest = format!("sha256:{}", "f".repeat(64));
        assert_eq!(
            plan.validate(),
            Err("managed context plan digest is invalid")
        );

        let mut source_plan = ManagedKernelContextPlan::source_project_for_tests(
            "managed_ctx_source",
            "realm-1",
            "source-kernel",
            &"a".repeat(64),
            "project-chariox",
        );
        assert!(!source_plan.is_empty());
        source_plan.source = None;
        assert_eq!(
            source_plan.validate(),
            Err("managed context plan source selection is inconsistent")
        );
    }

    #[test]
    fn context_plan_carries_several_source_projects() {
        let mut plan: ManagedKernelContextPlan = serde_json::from_value(serde_json::json!({
            "schemaVersion": 1,
            "contextId": "managed_ctx_projects",
            "planDigest": format!("sha256:{}", "0".repeat(64)),
            "source": {
                "sourceTargetId": "source-target-test",
                "relayRealmId": "realm-1",
                "machineId": "source-machine-test",
                "kernelId": "source-kernel",
                "keyThumbprint": "a".repeat(64),
            },
            "kernelContext": "empty",
            "developmentSetup": {
                "kind": "source_projects",
                "projects": [
                    {
                        "projectId": "project-cloud",
                        "repositories": [
                            { "role": "primary", "workspaceId": "/repo/cloud", "worktreeId": null },
                        ],
                    },
                    {
                        "projectId": "project-oss",
                        "repositories": [
                            { "role": "primary", "workspaceId": "/repo/oss", "worktreeId": "feature" },
                            { "role": "supporting", "workspaceId": "/repo/docs", "worktreeId": null },
                        ],
                    },
                ],
            },
            "providerAccounts": { "kind": "none" },
            "gitCredentials": { "kind": "none" },
        }))
        .expect("parse a plan with several Projects");
        plan.plan_digest = plan.compute_digest().expect("digest");
        plan.validate()
            .expect("a plan with several Projects is valid");
        assert_eq!(
            plan.source_project_ids(),
            vec!["project-cloud", "project-oss"]
        );
        let ManagedContextDevelopmentSelection::SourceProjects { projects } =
            plan.package_binding().development
        else {
            panic!("the binding carries the Projects");
        };
        assert_eq!(projects.len(), 2);
        assert_eq!(projects[1].repositories.len(), 2);
    }

    fn plan_with_projects(projects: serde_json::Value) -> ManagedKernelContextPlan {
        let mut plan: ManagedKernelContextPlan = serde_json::from_value(serde_json::json!({
            "schemaVersion": 1,
            "contextId": "managed_ctx_projects",
            "planDigest": format!("sha256:{}", "0".repeat(64)),
            "source": {
                "sourceTargetId": "source-target-test",
                "relayRealmId": "realm-1",
                "machineId": "source-machine-test",
                "kernelId": "source-kernel",
                "keyThumbprint": "a".repeat(64),
            },
            "kernelContext": "empty",
            "developmentSetup": { "kind": "source_projects", "projects": projects },
            "providerAccounts": { "kind": "none" },
            "gitCredentials": { "kind": "none" },
        }))
        .expect("parse a plan");
        plan.plan_digest = plan.compute_digest().expect("digest");
        plan
    }

    fn project(id: &str, roles: &[&str]) -> serde_json::Value {
        serde_json::json!({
            "projectId": id,
            "repositories": roles.iter().enumerate().map(|(index, role)| serde_json::json!({
                "role": role,
                "workspaceId": format!("/repo/{id}/{index}"),
                "worktreeId": null,
            })).collect::<Vec<_>>(),
        })
    }

    #[test]
    fn context_plan_rejects_invalid_project_lists() {
        let invalid = Err("managed context development selection is invalid");
        let no_primary = Err("managed context repository selection must have one primary");
        assert_eq!(
            plan_with_projects(serde_json::json!([])).validate(),
            invalid
        );
        assert_eq!(
            plan_with_projects(serde_json::json!([
                project("a", &["primary"]),
                project("a", &["primary"])
            ]))
            .validate(),
            invalid
        );
        let seventeen: Vec<_> = (0..17)
            .map(|index| project(&format!("p{index}"), &["primary"]))
            .collect();
        assert_eq!(
            plan_with_projects(serde_json::json!(seventeen)).validate(),
            invalid
        );
        let sixteen: Vec<_> = (0..16)
            .map(|index| project(&format!("p{index}"), &["primary"]))
            .collect();
        plan_with_projects(serde_json::json!(sixteen))
            .validate()
            .expect("sixteen Projects are the limit");
        assert_eq!(
            plan_with_projects(serde_json::json!([
                project("a", &["primary"]),
                project("b", &["supporting"])
            ]))
            .validate(),
            no_primary
        );
        assert_eq!(
            plan_with_projects(serde_json::json!([project("a", &["primary", "primary"])]))
                .validate(),
            no_primary
        );
    }

    #[test]
    fn context_plan_parses_the_complete_cloud_wire_shape() {
        let plan: ManagedKernelContextPlan = serde_json::from_value(serde_json::json!({
            "schemaVersion": 1,
            "contextId": "managed_ctx_complete",
            "planDigest": "sha256:8e070806811bea4b3bd3bcccb27f2e26eb09789e1eef7ab13c7a8226d213c7e8",
            "source": {
                "sourceTargetId": "source-target-test",
                "relayRealmId": "realm-1",
                "machineId": "source-machine-test",
                "kernelId": "source-kernel",
                "keyThumbprint": "a".repeat(64),
            },
            "kernelContext": "source_kernel",
            "developmentSetup": {
                "kind": "source_projects",
                "projects": [{
                    "projectId": "project-chariox",
                    "repositories": [
                        {
                            "role": "primary",
                            "workspaceId": "/repo/cloud",
                            "worktreeId": "feature-cloud",
                        },
                        {
                            "role": "supporting",
                            "workspaceId": "/repo/oss",
                            "worktreeId": null,
                        },
                    ],
                }],
            },
            "providerAccounts": {
                "kind": "selected",
                "accounts": [
                    { "provider": "a", "accountProfile": "a-z" },
                    { "provider": "a", "accountProfile": "b:c" },
                    { "provider": "a:b", "accountProfile": "c" },
                ],
            },
            "gitCredentials": {
                "kind": "selected",
                "credentialIds": ["github", "work"],
            },
        }))
        .expect("parse Cloud context plan");
        plan.validate().expect("validate Cloud context plan");
        let binding = plan.package_binding();
        assert_eq!(binding.context_id, "managed_ctx_complete");
        assert!(matches!(
            binding.kernel_context,
            ManagedContextKernelSelection::SourceKernel
        ));
        assert!(matches!(
            binding.development,
            ManagedContextDevelopmentSelection::SourceProjects { ref projects }
                if projects.len() == 1
                    && projects[0].project_id == "project-chariox"
                    && projects[0].repositories.len() == 2
                    && projects[0].repositories[0].workspace_id == "/repo/cloud"
                    && projects[0].repositories[0].worktree_id.as_deref() == Some("feature-cloud")
                    && projects[0].repositories[1].role == DevelopmentRepositoryRole::Supporting
        ));
        assert!(matches!(
            binding.provider_accounts,
            ManagedContextProviderAccountSelection::Selected { ref accounts }
                if accounts.len() == 3
        ));
        assert!(matches!(
            binding.git_credentials,
            ManagedContextGitCredentialSelection::Selected { ref credential_ids }
                if credential_ids == &["github".to_string(), "work".to_string()]
        ));
        let encoded = serde_json::to_string(&plan).expect("serialize context plan");
        assert!(encoded.contains("\"credentialIds\""));
        assert!(!encoded.contains("credential_ids"));
    }
    /// A wire plan with a correct digest, so `validate` fails only for what the test changes.
    fn plan_with_providers(
        providers: serde_json::Value,
        source: serde_json::Value,
    ) -> ManagedKernelContextPlan {
        let mut plan: ManagedKernelContextPlan = serde_json::from_value(serde_json::json!({
            "schemaVersion": 1,
            "contextId": "managed_ctx_all",
            "planDigest": format!("sha256:{}", "0".repeat(64)),
            "source": source,
            "kernelContext": "empty",
            "developmentSetup": { "kind": "empty" },
            "providerAccounts": providers,
            "gitCredentials": { "kind": "none" },
        }))
        .expect("parse");
        plan.plan_digest = plan.compute_digest().expect("digest");
        plan
    }

    fn a_source() -> serde_json::Value {
        serde_json::json!({
            "sourceTargetId": "source-target-test", "relayRealmId": "realm-1",
            "machineId": "source-machine-test", "kernelId": "source-kernel",
            "keyThumbprint": "a".repeat(64),
        })
    }

    #[test]
    fn an_all_providers_plan_needs_a_source_and_has_its_own_digest() {
        let all = plan_with_providers(serde_json::json!({"kind": "all"}), a_source());
        all.validate().expect("an all plan with a source is valid");
        assert!(!all.is_empty());
        assert!(matches!(
            all.package_binding().provider_accounts,
            ManagedContextProviderAccountSelection::All
        ));
        assert_ne!(
            all.plan_digest,
            plan_with_providers(serde_json::json!({"kind": "none"}), a_source()).plan_digest
        );
        assert!(
            plan_with_providers(serde_json::json!({"kind": "all"}), serde_json::Value::Null)
                .validate()
                .is_err(),
            "the source holds the logins, so `all` without one is inconsistent"
        );
    }

    #[test]
    fn an_empty_selected_list_is_refused_for_the_selection_and_all_does_not_loosen_it() {
        let selected = |accounts: serde_json::Value| {
            plan_with_providers(
                serde_json::json!({"kind": "selected", "accounts": accounts}),
                a_source(),
            )
        };
        assert_eq!(
            selected(serde_json::json!([])).validate(),
            Err("managed context provider account selection is invalid"),
            "refused for the selection, not for the digest or the source"
        );
        selected(serde_json::json!([{"provider": "claude", "accountProfile": "default"}]))
            .validate()
            .expect("the same plan with one account is valid");
    }
}

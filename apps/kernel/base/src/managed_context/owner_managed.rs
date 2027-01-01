//! MP-05 / MP-08 / MP-11: owner admission for the shared managed-context pipeline.
use serde::{Deserialize, Serialize};

use super::outbound_service::{ManagedContextTransferTarget, ManagedContextTransferTicket};
use super::package::{
    ManagedContextEventConnectionSelection, ManagedContextGitCredentialSelection,
    ManagedContextKernelSelection, ManagedContextPlanBinding,
    ManagedContextProviderAccountSelection,
};
use crate::config::DaemonConfig;
use crate::error::DaemonError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum OwnerManagedDestination {
    OwnerManagedMachine {
        machine_id: String,
        kernel_id: String,
    },
}

impl OwnerManagedDestination {
    pub fn machine_id(&self) -> &str {
        match self {
            Self::OwnerManagedMachine { machine_id, .. } => machine_id,
        }
    }
    pub fn kernel_id(&self) -> &str {
        match self {
            Self::OwnerManagedMachine { kernel_id, .. } => kernel_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnerManagedTransfer {
    pub target: ManagedContextTransferTarget,
    pub context_selection: OwnerManagedContextSelection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnerManagedContextSelection {
    pub kernel_context: OwnerManagedKernelSelection,
    pub development_setup: OwnerManagedDevelopmentSelection,
    /// Event connection records carry no credential, so unlike provider
    /// accounts and Git credentials they may move between a user's kernels.
    #[serde(
        default,
        skip_serializing_if = "ManagedContextEventConnectionSelection::is_none"
    )]
    pub event_connections: ManagedContextEventConnectionSelection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnerManagedKernelSelection {
    Empty,
    SourceKernelWithoutCredentials,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum OwnerManagedDevelopmentSelection {
    Empty,
    SourceProjects {
        projects: Vec<OwnerManagedSourceProject>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnerManagedSourceProject {
    pub project_id: String,
    pub repositories: Vec<OwnerManagedRepositorySelection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnerManagedRepositorySelection {
    pub role: super::development::DevelopmentRepositoryRole,
    pub workspace_id: String,
    pub worktree_id: Option<String>,
}

pub fn prepare_ticket(
    config: &DaemonConfig,
    runtime: &dyn crate::managed_context::ManagedContextRuntimePort,
    selection: OwnerManagedTransfer,
) -> Result<ManagedContextTransferTicket, DaemonError> {
    let profile = config
        .cloud_relay
        .as_ref()
        .ok_or_else(|| admission_error("source kernel is offline or stale"))?;
    if profile.kernel_id.as_deref() != Some(config.daemon_id.as_str())
        || profile.machine_id.as_deref() != Some(config.host_machine_id.as_str())
        || profile.kernel_public_key_thumbprint.as_deref()
            != Some(
                crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key)
                    .as_str(),
            )
        || profile
            .kernel_credential
            .as_deref()
            .is_none_or(str::is_empty)
        || !valid_identity(&profile.user_id)
        || !valid_identity(&profile.account_id)
        || !valid_identity(&profile.realm_id)
    {
        return Err(admission_error(
            "source kernel has no enrolled owner identity",
        ));
    }
    if selection.target.relay_realm_id != profile.realm_id
        || selection.target.kernel_id == config.daemon_id
    {
        return Err(admission_error("owner-managed source and destination must be distinct kernels in the same account realm"));
    }
    if let OwnerManagedDevelopmentSelection::SourceProjects { projects } =
        &selection.context_selection.development_setup
    {
        for OwnerManagedSourceProject {
            project_id,
            repositories,
        } in projects
        {
            // MP-08/MP-11: runtime Projects retain the authenticated user ID.
            // `local` is accepted explicitly for Projects created before enrollment
            // by this OS owner's local kernel, never as a credential-storage alias.
            let project = runtime
                .list_room_list_projects(&profile.user_id)
                .into_iter()
                .chain(runtime.list_room_list_projects("local"))
                .find(|project| project.id() == project_id)
                .ok_or_else(|| {
                    admission_error("selected source Project is unavailable to this owner")
                })?;
            if ![profile.user_id.as_str(), "local"].contains(&project.owner_user_id())
                || project.archived_at_ms().is_some()
                || repositories
                    .iter()
                    .any(|repository| !project.workspace_ids().contains(&repository.workspace_id))
            {
                return Err(admission_error(
                    "selected source Workspace does not belong to the active Project",
                ));
            }
            for repository in repositories {
                super::outbound_service::resolve_repository_selection(
                    &super::development::DevelopmentSourceRepositoryBinding {
                        role: repository.role,
                        workspace_id: repository.workspace_id.clone(),
                        worktree_id: repository.worktree_id.clone(),
                    },
                )?;
            }
        }
    }
    let context_plan =
        crate::managed_bootstrap::ManagedKernelContextPlan::for_owner_managed(config, &selection)
            .map_err(admission_error)?;
    Ok(ManagedContextTransferTicket {
        environment_id: String::new(),
        context_plan,
        target: selection.target,
    })
}

fn valid_identity(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && !value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
}

pub fn validate_destination_binding(
    environment: &str,
    destination: Option<&OwnerManagedDestination>,
    kernel: &str,
) -> Result<(), DaemonError> {
    match destination {
        None if !environment.trim().is_empty() => Ok(()),
        Some(destination)
            if environment.is_empty()
                && valid_identity(destination.machine_id())
                && valid_identity(destination.kernel_id())
                && destination.kernel_id() == kernel =>
        {
            Ok(())
        }
        // MP-08/MP-11: a malformed binding is invalid input, not an authorization refusal.
        _ => Err(DaemonError::ManagedContext {
            code: "invalid_request",
            operation: "owner-managed context transfer",
            message: "context transfer requires exactly one destination binding".to_string(),
            retryable: false,
        }),
    }
}

pub fn validate_credential_free_plan(plan: &ManagedContextPlanBinding) -> Result<(), DaemonError> {
    if !matches!(
        plan.kernel_context,
        ManagedContextKernelSelection::Empty
            | ManagedContextKernelSelection::SourceKernelWithoutCredentials
    ) || plan.provider_accounts != ManagedContextProviderAccountSelection::None
        || plan.git_credentials != ManagedContextGitCredentialSelection::None
    {
        return Err(admission_error(
            "owner-managed context must exclude all credentials",
        ));
    }
    Ok(())
}

pub fn admission_error(message: impl Into<String>) -> DaemonError {
    let message = message.into();
    // MP-08/MP-11: report the failed gate without logging input, paths or pins.
    let reason = match message.as_str() {
        "target owner HOME is unavailable"
        | "target owner HOME must be a real absolute directory" => "target_home_unavailable",
        "target owner HOME must not contain links" => "target_home_link",
        "owner context root is unavailable" => "target_context_root_unavailable",
        "owner context root must be a real directory" => "target_context_root_link",
        "owner context root must be private and owned by this kernel user" => {
            "target_context_root_not_private"
        }
        "target kernel has no enrolled owner" | "Target kernel has no enrolled owner" => {
            "target_enrollment_missing"
        }
        "target kernel has no enrollment credential"
        | "Kernel enrollment credential is required" => "enrollment_credential_missing",
        "owner-managed destination enrollment, account, user or key does not match" => {
            "destination_enrollment_mismatch"
        }
        "Authenticated source is offline or not the same user" => {
            "source_missing_from_owner_directory"
        }
        "Cloud owner authorization does not match authenticated encrypted peers"
        | "Cloud owner authorization pins changed" => "cloud_peer_binding_changed",
        "Cloud owner authorization selection changed" => "cloud_selection_changed",
        "owner-managed context must exclude all credentials" => "credential_selection_forbidden",
        "credential-free context contains credential-bearing or unclassifiable material" => {
            "credential_free_refused"
        }
        "Copy exceeds the 1 GiB scan-byte limit"
        | "Copy history exceeds the 1 GiB scan-byte limit"
        | "Copy history object exceeds the 16 MiB per-file limit" => "scan_size_limit",
        "Copy history scan exceeded the 120 second time limit"
        | "Copy history scan failed or exceeded its 120 second time limit" => "history_scan_failed",
        _ => "other",
    };
    let code = match reason {
        "credential_free_refused" => "credential_free_refused",
        "scan_size_limit" => "managed_context_scan_limit_exceeded",
        "history_scan_failed" => "managed_context_history_scan_failed",
        _ => "owner_managed_context_unauthorized",
    };
    crate::logging::warn_with_fields(
        "daemon.managed_context.owner",
        "MP-08 owner admission refused",
        serde_json::json!({"reason": reason}),
    );
    DaemonError::ManagedContext {
        code,
        operation: "owner-managed context transfer",
        message,
        retryable: false,
    }
}

// MP-08/MP-11: expose only allowlisted refusal reasons, never raw Cloud errors.
pub fn cloud_admission_error(error: DaemonError) -> DaemonError {
    let reason = match crate::runtime::cloud_api_client::cloud_error_code(&error) {
        Some("authorization_expired") => "authorization_expired",
        Some("owner_context_ticket_revoked") => "owner_context_ticket_revoked",
        Some("owner_context_ticket_already_used") => "owner_context_ticket_already_used",
        Some("authorization_denied") => "authorization_denied",
        Some("session_invalid") => "session_invalid",
        Some("dependency_unavailable") => "dependency_unavailable",
        Some("invalid_request") => "invalid_request",
        _ => "other",
    };
    crate::logging::warn_with_fields(
        "daemon.managed_context.owner",
        "MP-08 owner Cloud admission refused",
        serde_json::json!({"reason": reason}),
    );
    let (code, message, retryable) =
        match crate::runtime::cloud_api_client::cloud_error_code(&error) {
            Some("authorization_expired") => (
                "owner_context_authorization_expired",
                "This copy approval expired. Start a new copy to request approval.",
                false,
            ),
            Some("owner_context_ticket_revoked") => (
                "owner_context_authorization_revoked",
                "This copy approval was revoked by the owner. Ask for a new approval.",
                false,
            ),
            Some("owner_context_ticket_already_used") => (
                "owner_context_authorization_already_used",
                "This copy approval was already used. Start a new copy to request approval.",
                false,
            ),
            Some("authorization_denied") => (
                "owner_context_authorization_denied",
                "Copy authorization was denied. Check that both kernels belong to your user and account, then request a new approval.",
                false,
            ),
            Some("session_invalid") => (
                "owner_context_session_invalid",
                "Your copy session is no longer authorized. Sign in again, then request a new approval.",
                false,
            ),
            Some("invalid_request") => (
                "owner_context_invalid_request",
                "The copy request is invalid. Refresh the source and target selections, then start a new copy.",
                false,
            ),
            Some("dependency_unavailable") => (
                "owner_context_authorization_unavailable",
                "Copy authorization is temporarily unavailable. Check Cloud availability, then try again.",
                true,
            ),
            Some("source_offline" | "source_stale") => (
                "owner_context_source_offline",
                "Source kernel is offline or stale. Reconnect it before copying.",
                true,
            ),
            Some("source_user_mismatch") => (
                "owner_context_foreign_user",
                "This source kernel belongs to another user. Select a source owned by your user, then request a new approval.",
                false,
            ),
            Some("source_account_mismatch") => (
                "owner_context_foreign_account",
                "This source kernel belongs to another account. Select a source in your account, then request a new approval.",
                false,
            ),
            Some("target_offline" | "target_stale") => (
                "owner_context_target_offline",
                "Target kernel is offline or stale. Reconnect it before copying.",
                true,
            ),
            _ => (
                "owner_managed_context_unauthorized",
                "Cloud refused owner-managed source/target authorization",
                crate::runtime::cloud_api_client::cloud_error_is_retryable(&error),
            ),
        };
    DaemonError::ManagedContext {
        code,
        operation: "reauthorize owner-managed transfer",
        message: message.into(),
        retryable,
    }
}

// MP-11: an owner's workspace root must not redirect publication through links.
pub fn target_context_parent() -> Result<std::path::PathBuf, DaemonError> {
    use std::fs;
    use std::path::{Component, PathBuf};
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| admission_error("target owner HOME is unavailable"))?;
    let mut ancestor = PathBuf::new();
    for component in home.components() {
        if matches!(component, Component::ParentDir | Component::CurDir) {
            return Err(admission_error(
                "target owner HOME must be a real absolute directory",
            ));
        }
        ancestor.push(component);
        let metadata = fs::symlink_metadata(&ancestor)
            .map_err(|_| admission_error("target owner HOME is unavailable"))?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(admission_error("target owner HOME must not contain links"));
        }
    }
    let parent = home.join("chariox-contexts");
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(&parent) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(admission_error("owner context root is unavailable")),
    }
    let metadata = fs::symlink_metadata(&parent)
        .map_err(|_| admission_error("owner context root is unavailable"))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(admission_error(
            "owner context root must be a real directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != unsafe { libc::geteuid() }
            || metadata.permissions().mode() & 0o077 != 0
        {
            return Err(admission_error(
                "owner context root must be private and owned by this kernel user",
            ));
        }
    }
    Ok(parent)
}

pub async fn authorize_import_ticket(
    config: &DaemonConfig,
    source: &chariox_relay::protocol::RelayCallerIdentity,
    source_kernel_id: &str,
    plan: &ManagedContextPlanBinding,
    destination: &OwnerManagedDestination,
) -> Result<(), DaemonError> {
    validate_credential_free_plan(plan)?;
    let profile = config
        .cloud_relay
        .as_ref()
        .ok_or_else(|| admission_error("target kernel has no enrolled owner"))?;
    let key = crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
    if destination.machine_id() != config.host_machine_id
        || destination.kernel_id() != config.daemon_id
        || profile.machine_id.as_deref() != Some(destination.machine_id())
        || profile.kernel_id.as_deref() != Some(destination.kernel_id())
        || profile.kernel_public_key_thumbprint.as_deref() != Some(key.as_str())
        || source.user_id.as_deref() != Some(profile.user_id.as_str())
        || source.realm_id != profile.realm_id
        || !valid_identity(&profile.account_id)
        || !valid_identity(&profile.user_id)
        || !valid_identity(&profile.realm_id)
    {
        crate::logging::warn_with_fields(
            "daemon.managed_context.owner",
            "MP-08 owner destination enrollment mismatch",
            serde_json::json!({
                "destination_machine_matches": destination.machine_id() == config.host_machine_id,
                "destination_kernel_matches": destination.kernel_id() == config.daemon_id,
                "profile_machine_matches": profile.machine_id.as_deref() == Some(destination.machine_id()),
                "profile_kernel_matches": profile.kernel_id.as_deref() == Some(destination.kernel_id()),
                "profile_key_matches": profile.kernel_public_key_thumbprint.as_deref() == Some(key.as_str()),
                "source_owner_matches": source.user_id.as_deref() == Some(profile.user_id.as_str()),
                "realm_matches": source.realm_id == profile.realm_id,
            }),
        );
        return Err(admission_error(
            "owner-managed destination enrollment, account, user or key does not match",
        ));
    }
    let credential = profile
        .kernel_credential
        .as_deref()
        .filter(|credential| !credential.is_empty())
        .ok_or_else(|| admission_error("target kernel has no enrollment credential"))?;
    let _ = credential;
    super::owner_authority::authorize_import(config, source, source_kernel_id, plan).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn mp11_owner_target_rejects_empty_enrollment_before_cloud() {
        let mut config = DaemonConfig::for_tests();
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            account_id: "account".into(),
            user_id: "owner".into(),
            realm_id: "realm".into(),
            machine_id: Some(config.host_machine_id.clone()),
            kernel_id: Some(config.daemon_id.clone()),
            kernel_public_key_thumbprint: Some(
                crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key),
            ),
            kernel_credential: Some(String::new()),
            ..Default::default()
        });
        let destination = OwnerManagedDestination::OwnerManagedMachine {
            machine_id: config.host_machine_id.clone(),
            kernel_id: config.daemon_id.clone(),
        };
        let plan = ManagedContextPlanBinding {
            context_id: "context".into(),
            plan_digest: "digest".into(),
            destination: Some(destination.clone()),
            kernel_context: ManagedContextKernelSelection::Empty,
            development: super::super::package::ManagedContextDevelopmentSelection::Empty,
            provider_accounts: ManagedContextProviderAccountSelection::None,
            git_credentials: ManagedContextGitCredentialSelection::None,
            event_connections: Default::default(),
        };
        let source = chariox_relay::protocol::RelayCallerIdentity {
            realm_id: "realm".into(),
            subject: "source".into(),
            subject_kind: chariox_relay::auth::RelaySubjectKind::Kernel,
            expires_at_ms: u64::MAX,
            token_id: None,
            user_id: Some("owner".into()),
            public_key_thumbprint: Some("synthetic-source-pin".into()),
        };
        let error = authorize_import_ticket(&config, &source, "source", &plan, &destination)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("no enrollment credential"));
        let mut foreign = source;
        foreign.user_id = Some("different-owner".into());
        let err = authorize_import_ticket(&config, &foreign, "source", &plan, &destination)
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("account, user or key does not match"),
            "{err}"
        );
    }
    #[test]
    fn mp08_mp11_owner_destination_rejects_ambiguous_and_foreign_bindings() {
        let destination = OwnerManagedDestination::OwnerManagedMachine {
            machine_id: "machine".into(),
            kernel_id: "kernel".into(),
        };
        assert!(validate_destination_binding("", Some(&destination), "kernel").is_ok());
        assert!(validate_destination_binding("environment", None, "kernel").is_ok());
        for (environment, destination, kernel) in [
            ("", None, "kernel"),
            ("environment", Some(&destination), "kernel"),
            ("", Some(&destination), "foreign-kernel"),
        ] {
            assert!(validate_destination_binding(environment, destination, kernel).is_err());
        }
        let plan = ManagedContextPlanBinding {
            context_id: "context".into(),
            plan_digest: "digest".into(),
            destination: Some(destination),
            kernel_context: ManagedContextKernelSelection::SourceKernel,
            development: super::super::package::ManagedContextDevelopmentSelection::Empty,
            provider_accounts: ManagedContextProviderAccountSelection::None,
            git_credentials: ManagedContextGitCredentialSelection::None,
            event_connections: Default::default(),
        };
        assert!(validate_credential_free_plan(&plan).is_err());
    }
    #[test]
    fn owner_managed_copy_allows_event_connections_and_still_refuses_credentials() {
        let destination = OwnerManagedDestination::OwnerManagedMachine {
            machine_id: "machine".into(),
            kernel_id: "kernel".into(),
        };
        let plan = ManagedContextPlanBinding {
            context_id: "context".into(),
            plan_digest: "digest".into(),
            destination: Some(destination),
            kernel_context: ManagedContextKernelSelection::Empty,
            development: super::super::package::ManagedContextDevelopmentSelection::Empty,
            provider_accounts: ManagedContextProviderAccountSelection::None,
            git_credentials: ManagedContextGitCredentialSelection::None,
            event_connections: ManagedContextEventConnectionSelection::Selected {
                connection_ids: vec!["connection-a".into()],
            },
        };
        validate_credential_free_plan(&plan).expect("event connections carry no credential");
        let mut with_accounts = plan.clone();
        with_accounts.provider_accounts = ManagedContextProviderAccountSelection::Selected {
            accounts: vec![super::super::package::ManagedContextProviderAccount {
                provider: "codex".into(),
                account_profile: "default".into(),
            }],
        };
        let mut with_git = plan;
        with_git.git_credentials = ManagedContextGitCredentialSelection::Selected {
            credential_ids: vec!["github".into()],
        };
        for refused in [with_accounts, with_git] {
            let error = validate_credential_free_plan(&refused).unwrap_err();
            assert!(matches!(
                error,
                DaemonError::ManagedContext {
                    code: "owner_managed_context_unauthorized",
                    ..
                }
            ));
        }
    }

    #[test]
    fn admission_error_emits_distinct_codes_for_credential_free_and_scan_stops() {
        for (message, expected_code) in [
            (
                "credential-free context contains credential-bearing or unclassifiable material",
                "credential_free_refused",
            ),
            (
                "Copy exceeds the 1 GiB scan-byte limit",
                "managed_context_scan_limit_exceeded",
            ),
            (
                "Copy history scan exceeded the 120 second time limit",
                "managed_context_history_scan_failed",
            ),
            (
                "owner-managed context must exclude all credentials",
                "owner_managed_context_unauthorized",
            ),
        ] {
            let error = admission_error(message);
            assert!(
                matches!(
                    error,
                    DaemonError::ManagedContext {
                        code,
                        retryable: false,
                        ..
                    } if code == expected_code
                ),
                "unexpected error for {message}: {error:?}"
            );
        }
    }

    #[test]
    fn owner_managed_plan_binds_the_event_connection_selection_in_its_digest() {
        let mut config = DaemonConfig::for_tests();
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            account_id: "account".into(),
            user_id: "owner".into(),
            realm_id: "realm".into(),
            machine_id: Some(config.host_machine_id.clone()),
            kernel_id: Some(config.daemon_id.clone()),
            ..Default::default()
        });
        let selection = |event_connections| OwnerManagedTransfer {
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm".into(),
                machine_id: "target-machine".into(),
                kernel_id: "target-kernel".into(),
                relay_public_key: config.relay_public_key.clone(),
                key_thumbprint: crate::runtime::terminal_pairings::public_key_thumbprint(
                    &config.relay_public_key,
                ),
            },
            context_selection: OwnerManagedContextSelection {
                event_connections,
                kernel_context: OwnerManagedKernelSelection::Empty,
                development_setup: OwnerManagedDevelopmentSelection::Empty,
            },
        };
        let selected = ManagedContextEventConnectionSelection::Selected {
            connection_ids: vec!["connection-a".into()],
        };
        let plan = crate::managed_bootstrap::ManagedKernelContextPlan::for_owner_managed(
            &config,
            &selection(selected.clone()),
        )
        .expect("owner plan with an event connection");
        assert_eq!(plan.package_binding().event_connections, selected);
        // A plan without the item serializes exactly as before the item existed.
        let none = crate::managed_bootstrap::ManagedKernelContextPlan::for_owner_managed(
            &config,
            &selection(ManagedContextEventConnectionSelection::None),
        )
        .expect("owner plan without event connections");
        assert!(serde_json::to_value(&none)
            .unwrap()
            .get("eventConnections")
            .is_none());
        assert_eq!(
            serde_json::to_value(&plan).unwrap()["eventConnections"],
            serde_json::json!({"kind": "selected", "connectionIds": ["connection-a"]})
        );
        // Changing the selection changes the digest that Cloud and the target bind.
        let mut other = plan.clone();
        let mut value = serde_json::to_value(&other).unwrap();
        value["eventConnections"]["connectionIds"] = serde_json::json!(["connection-b"]);
        other = serde_json::from_value(value).unwrap();
        assert!(other.validate().is_err());
    }

    #[test]
    fn mp08_mp11_cloud_refusals_preserve_safe_reasons_and_retryability() {
        for (cloud_code, expected, retryable) in [
            ("owner_context_ticket_revoked", "This copy approval was revoked by the owner. Ask for a new approval.", false),
            ("authorization_expired", "This copy approval expired. Start a new copy to request approval.", false),
            ("owner_context_ticket_already_used", "This copy approval was already used. Start a new copy to request approval.", false),
            ("source_stale", "Source kernel is offline or stale. Reconnect it before copying.", true),
            (
                "source_user_mismatch",
                "This source kernel belongs to another user. Select a source owned by your user, then request a new approval.",
                false,
            ),
            (
                "source_account_mismatch",
                "This source kernel belongs to another account. Select a source in your account, then request a new approval.",
                false,
            ),
            (
                "dependency_unavailable",
                "Copy authorization is temporarily unavailable. Check Cloud availability, then try again.",
                true,
            ),
        ] {
            let error = cloud_admission_error(DaemonError::LocalTransport {
                operation: "cloud relay request",
                message: format!("cloud_api_code={cloud_code}: synthetic-private-value"),
            });
            assert!(!error.to_string().contains("synthetic-private-value"));
            let DaemonError::ManagedContext {
                message,
                retryable: actual,
                ..
            } = error
            else {
                panic!("wrong error type")
            };
            assert_eq!(message, expected);
            assert_eq!(actual, retryable);
        }
    }

    #[cfg(unix)]
    #[test]
    fn mp11_owner_context_root_rejects_workspace_and_home_links() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-owner-boundary-{:032x}",
            rand::random::<u128>()
        ));
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::create_dir_all(root.join("outside")).unwrap();
        std::env::set_var("HOME", root.join("home"));
        let parent = target_context_parent().unwrap();
        std::fs::remove_dir(&parent).unwrap();
        std::os::unix::fs::symlink(root.join("outside"), &parent).unwrap();
        assert!(target_context_parent().is_err());
        std::os::unix::fs::symlink(root.join("home"), root.join("linked-home")).unwrap();
        std::env::set_var("HOME", root.join("linked-home"));
        assert!(target_context_parent().is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}

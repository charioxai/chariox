#[cfg(any(test, feature = "test-support"))]
use crate::account_profile::{ProviderAccountMaterialization, ProviderAccountProfile};
use crate::error::DaemonError;
use crate::transport::relay_peer::RemoteProviderAccountSyncContext;

use super::RemoteLeaseRuntime;

mod provisioning;
use provisioning::RemoteProviderAccountProvisioning;

impl RemoteLeaseRuntime<'_> {
    pub fn resolve_leased_profile_account(
        &self,
        leased_agent: &crate::execution_lease::LeasedAgent,
        provider: &str,
        account_profile: &str,
    ) -> Result<String, DaemonError> {
        if crate::provider::canonical_provider_family(provider).is_none() {
            return Ok(account_profile.to_string());
        }
        let lease = self
            .app
            .execution_leases
            .get(&leased_agent.lease_id)
            .ok_or_else(|| DaemonError::ExecutionLeaseNotFound {
                lease_id: leased_agent.lease_id.clone(),
            })?;
        // Replicas are registered under the lease owner, not the worker's local
        // user or another lease's owner; an installed copy under the account
        // authority. Resolve aliases before changing a run.
        let registry = self.app.provider_account_profile_registry();
        // Row 577: the worker's own tracked copy of the home's account is the account for this lease.
        if let Some(copy) = self.transferred_copy_for_lease(lease, provider, account_profile)? {
            return Ok(copy);
        }
        let account_owner = crate::account_profile::provider_account_authority_owner_for_lease(
            self.app.config(),
            &registry,
            &lease.owner_user_id,
            provider,
            account_profile,
        )?;
        let missing = || {
            DaemonError::LocalTransport {
            operation: crate::transport::relay_peer::REMOTE_PROVIDER_ACCOUNT_MISSING_OPERATION,
            message: format!("the selected {provider} account is unavailable on the worker; connect or select an available account before changing the profile"),
        }
        };
        let profile = registry
            .get(&account_owner, provider, account_profile)
            .map_err(|_| missing())?;
        // Row 577 + Row 713: leased Claude and Codex worker agents run from the worker's copy.
        // Without it, the metadata replica the home registered here under its own id holds no
        // login and is not the account: answering "missing" lets the home copy the account again.
        // The worker's own accounts keep their existing answers.
        if crate::provider::lease_account_uses_tracked_copy(
            provider,
            self.app
                .config()
                .managed_slice_relay_owner_public_key
                .is_some(),
        ) && profile.auth_state
            != crate::account_profile::ProviderAccountAuthState::Authenticated
            && registry.is_materialized_replica(&account_owner, provider, &profile.profile_id)?
        {
            return Err(missing());
        }
        Ok(profile.profile_id)
    }

    /// The worker's profile id for the copy the lease's home kernel made of its account
    /// `home_profile`: the home names the account by its own id, the worker holds the copy
    /// under its own, and the two are tied by where the copy came from, never by a label.
    pub fn transferred_copy_for_lease(
        &self,
        lease: &crate::execution_lease::ExecutionLease,
        provider: &str,
        home_profile: &str,
    ) -> Result<Option<String>, DaemonError> {
        if crate::provider::canonical_provider_family(provider).is_none() {
            return Ok(None);
        }
        let authority = crate::account_profile::provider_account_authority_owner_user_id(
            self.app.config(),
            &lease.owner_user_id,
        );
        Ok(self
            .app
            .provider_account_profile_registry()
            .transferred_profile(&authority, provider, &lease.home_kernel_id, home_profile)?
            .map(|copy| copy.profile_id))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn ensure_remote_provider_account(
        &mut self,
        context: RemoteProviderAccountSyncContext,
        materialization: ProviderAccountMaterialization,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        self.prepare_remote_provider_account(context, &materialization.profile.owner_user_id)?
            .run(materialization)
    }

    pub fn prepare_remote_provider_account(
        &self,
        context: RemoteProviderAccountSyncContext,
        owner_user_id: &str,
    ) -> Result<RemoteProviderAccountProvisioning, DaemonError> {
        let lease = self.validate_remote_provider_account_context(&context, owner_user_id)?;
        Ok(RemoteProviderAccountProvisioning {
            registry: self.app.provider_account_profile_registry(),
            durable_state: self.app.durable_state_store(),
            config: self.app.config().clone(),
            lease,
            context,
        })
    }

    pub fn validate_remote_provider_account_context(
        &self,
        context: &RemoteProviderAccountSyncContext,
        owner_user_id: &str,
    ) -> Result<crate::execution_lease::ExecutionLease, DaemonError> {
        let lease = self.lease_for_provider_account_context(context)?;
        if lease.owner_user_id != owner_user_id {
            return Err(Self::provider_account_owner_mismatch());
        }
        Ok(lease)
    }

    /// The account a worker returns for a lease is either the lease owner's
    /// replica or a login installed under the account authority.
    pub fn validate_remote_provider_account_result(
        &self,
        context: &RemoteProviderAccountSyncContext,
        account_owner_user_id: &str,
    ) -> Result<(), DaemonError> {
        let lease = self.lease_for_provider_account_context(context)?;
        let authority = crate::account_profile::provider_account_authority_owner_user_id(
            self.app.config(),
            &lease.owner_user_id,
        );
        if account_owner_user_id != lease.owner_user_id && account_owner_user_id != authority {
            return Err(Self::provider_account_owner_mismatch());
        }
        Ok(())
    }

    fn provider_account_owner_mismatch() -> DaemonError {
        DaemonError::LocalTransport {
            operation: crate::transport::relay_peer::ENSURE_REMOTE_PROVIDER_ACCOUNT_OPERATION,
            message: "provider-account materialization owner does not match the execution lease"
                .to_string(),
        }
    }

    fn lease_for_provider_account_context(
        &self,
        context: &RemoteProviderAccountSyncContext,
    ) -> Result<crate::execution_lease::ExecutionLease, DaemonError> {
        let lease = self
            .app
            .execution_leases
            .get(&context.execution_lease_id)
            .cloned()
            .ok_or_else(|| DaemonError::ExecutionLeaseNotFound {
                lease_id: context.execution_lease_id.clone(),
            })?;
        if lease.home_kernel_id != context.home_kernel_id
            || lease.home_session_id != context.home_session_id
            || lease.home_agent_id != context.home_agent_id
        {
            return Err(DaemonError::LocalTransport {
                operation: crate::transport::relay_peer::ENSURE_REMOTE_PROVIDER_ACCOUNT_OPERATION,
                message:
                    "provider-account materialization context does not match the execution lease"
                        .to_string(),
            });
        }
        Ok(lease)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_profile::ProviderAccountAuthState;
    use provisioning::remote_provider_account_requires_auth_validation;

    #[cfg(unix)]
    fn install_opencode_auth_fixture(root: &std::path::Path) -> impl Drop {
        use std::os::unix::fs::PermissionsExt;

        struct Cleanup {
            root: std::path::PathBuf,
            previous_bin: Option<std::ffi::OsString>,
            previous_isolation: Option<std::ffi::OsString>,
        }

        impl Drop for Cleanup {
            fn drop(&mut self) {
                match self.previous_bin.take() {
                    Some(value) => std::env::set_var("CHARIOX_OPENCODE_BIN", value),
                    None => std::env::remove_var("CHARIOX_OPENCODE_BIN"),
                }
                match self.previous_isolation.take() {
                    Some(value) => {
                        std::env::set_var(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV, value)
                    }
                    None => std::env::remove_var(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV),
                }
                let _ = std::fs::remove_dir_all(&self.root);
            }
        }

        let executable = root.join("opencode");
        std::fs::write(
            &executable,
            r#"#!/bin/sh
set -eu
if [ "$#" -ge 2 ] && [ "$1" = "auth" ]; then
  if [ -f "$(dirname "$0")/require-quiescent-auth-probe" ] && [ "${OPENCODE_DISABLE_MODELS_FETCH-}" != "1" ]; then
    mkdir -p "$XDG_STATE_HOME/opencode"
    : > "$XDG_STATE_HOME/opencode/abandoned-model-refresh"
  fi
  exec "$(dirname "$0")/opencode-2-stand-in" "$@"
fi
if [ "$#" -eq 2 ] && [ "$1" = "models" ] && [ "$2" = "--refresh" ]; then
  if [ -f "$(dirname "$0")/require-quiescent-auth-probe" ]; then
    [ ! -f "$XDG_STATE_HOME/opencode/abandoned-model-refresh" ] || exit 3
    [ "${OPENCODE_DISABLE_MODELS_FETCH-}" != "1" ] || exit 4
    : > "$(dirname "$0")/explicit-refresh-observed"
  fi
  printf '%s\n' 'openai/gpt-6.1-sol' 'opencode-go/claude-haiku-5-5' 'opencode/claude-haiku-5-5'
  exit 0
fi
if [ "$#" -ge 1 ] && [ "$1" = "--version" ]; then
  printf '%s\n' 'opencode v2.6.7'
  exit 0
fi
exit 2
"#,
        )
        .expect("OpenCode fixture should write");
        crate::test_support::opencode_2::write_program(root);
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))
            .expect("OpenCode fixture should be executable");
        let previous_bin = std::env::var_os("CHARIOX_OPENCODE_BIN");
        let previous_isolation = std::env::var_os(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV);
        std::env::set_var("CHARIOX_OPENCODE_BIN", executable);
        std::env::remove_var(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV);
        Cleanup {
            root: root.to_path_buf(),
            previous_bin,
            previous_isolation,
        }
    }

    fn remote_account_fixture(
        root: &std::path::Path,
    ) -> (crate::DaemonApp, RemoteProviderAccountSyncContext) {
        std::fs::create_dir_all(root).unwrap();
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
        let mut app = crate::DaemonApp::bootstrap(config).unwrap();
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "home-session",
                "home-agent",
                false,
                "owner-a",
            )
            .unwrap();
        let context = RemoteProviderAccountSyncContext {
            home_kernel_id: "home-kernel".to_string(),
            home_session_id: "home-session".to_string(),
            home_agent_id: "home-agent".to_string(),
            execution_lease_id: lease.id,
        };
        (app, context)
    }

    #[test]
    fn materialization_requires_matching_lease_owner_and_creates_profile_root() {
        let root = std::env::temp_dir().join(format!(
            "chariox-remote-account-materialization-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        // `owner-a` is this kernel's Cloud user: the lease of the owner itself, the only lease a
        // copied Claude account reaches. Another Cloud user's lease is refused
        // (`a_lease_of_another_cloud_user_is_refused_a_claude_account...`).
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: "owner-a".to_string(),
            ..Default::default()
        });
        config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
        let mut app = crate::DaemonApp::bootstrap(config).unwrap();
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "home-session",
                "home-agent",
                false,
                "owner-a",
            )
            .unwrap();
        let context = RemoteProviderAccountSyncContext {
            home_kernel_id: "home-kernel".to_string(),
            home_session_id: "home-session".to_string(),
            home_agent_id: "home-agent".to_string(),
            execution_lease_id: lease.id.clone(),
        };
        let materialization = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-a".to_string(),
                provider: "opencode".to_string(),
                profile_id: "work".to_string(),
                label: "Work".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: Vec::new(),
            generated_at_ms: 1,
        };

        let profile = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context.clone(), materialization.clone())
            .unwrap();
        assert_eq!(profile.profile_id, "work");
        let environment = app
            .provider_account_profile_registry()
            .resolve_environment("owner-a", "opencode", "work")
            .unwrap();
        assert!(std::path::Path::new(&environment["XDG_DATA_HOME"]).is_dir());

        let claude_with_refresh_credential = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-a".to_string(),
                provider: "claude".to_string(),
                profile_id: "work".to_string(),
                label: "Work".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: vec![crate::account_profile::ProviderAccountMaterializationFile {
                relative_path: ".credentials.json".to_string(),
                contents_base64: "bmV2ZXItbG9nLXRoaXM=".to_string(),
            }],
            generated_at_ms: 1,
        };
        let error = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context.clone(), claude_with_refresh_credential)
            .expect_err("remote Claude refresh credentials must be rejected");
        let refusal = error.to_string();
        // A native-only login is refused; the one step is on the owner's own computer.
        assert!(refusal.contains("/provider setup-token claude"));
        assert!(refusal.contains("your own computer"));
        assert!(!refusal.contains("on that machine run"));
        assert!(!error.to_string().contains("bmV2ZXItbG9nLXRoaXM"));

        // Row 713: Codex follows the same worker-lease credential hardening as Claude.
        let codex_metadata = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-a".to_string(),
                provider: "codex".to_string(),
                profile_id: "codex-work".to_string(),
                label: "Codex Work".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: Vec::new(),
            generated_at_ms: 1,
        };
        let codex_profile = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context.clone(), codex_metadata)
            .unwrap();
        assert_eq!(codex_profile.profile_id, "codex-work");

        let codex_with_auth_credential = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-a".to_string(),
                provider: "codex".to_string(),
                profile_id: "codex-work".to_string(),
                label: "Codex Work".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: vec![crate::account_profile::ProviderAccountMaterializationFile {
                relative_path: "auth.json".to_string(),
                contents_base64: "bmV2ZXItbG9nLWNvZGV4".to_string(),
            }],
            generated_at_ms: 1,
        };
        let codex_err = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context.clone(), codex_with_auth_credential)
            .expect_err("remote Codex auth.json credentials must be rejected on a worker");
        let codex_refusal = codex_err.to_string();
        assert!(
            codex_refusal
                .contains("Codex provider credentials cannot be materialized on a remote worker"),
            "{codex_refusal}"
        );
        assert!(!codex_refusal.contains("bmV2ZXItbG9nLWNvZGV4"));

        let wrong_owner = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-b".to_string(),
                provider: "claude".to_string(),
                profile_id: "work".to_string(),
                label: "Work".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: Vec::new(),
            generated_at_ms: 1,
        };
        let mismatch = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context.clone(), wrong_owner)
            .expect_err("a Claude materialization of another owner must be refused");
        assert!(
            mismatch
                .to_string()
                .contains("owner does not match the execution lease"),
            "{mismatch}"
        );
        assert!(app
            .provider_account_profile_registry()
            .list("owner-b", Some("claude"))
            .unwrap()
            .is_empty());

        // The owner rule does not depend on Claude's refusal: a provider that still
        // materializes on a worker (OpenCode without credentials) is refused for the same
        // reason, and only the owner mismatch can be that reason.
        let opencode_of_another_owner = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-b".to_string(),
                provider: "opencode".to_string(),
                profile_id: "work".to_string(),
                label: "Work".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: Vec::new(),
            generated_at_ms: 1,
        };
        let opencode_mismatch = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context, opencode_of_another_owner)
            .expect_err("another owner's OpenCode account must be refused on this lease");
        assert!(
            opencode_mismatch
                .to_string()
                .contains("owner does not match the execution lease"),
            "{opencode_mismatch}"
        );
        assert!(app
            .provider_account_profile_registry()
            .list("owner-b", Some("opencode"))
            .unwrap()
            .is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    // A Claude account reaches a worker only as the copy the account authority installed, so a
    // lease of any Cloud user other than this kernel's own is refused it, with or without a native
    // login in the materialization, and no replica of it is made.
    #[test]
    fn a_lease_of_another_cloud_user_is_refused_a_claude_account_with_or_without_a_native_login() {
        let root = std::env::temp_dir().join(format!(
            "chariox-remote-account-foreign-lease-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: "owner-a".to_string(),
            ..Default::default()
        });
        let mut app = crate::DaemonApp::bootstrap(config).unwrap();
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "home-session",
                "home-agent",
                false,
                "owner-b",
            )
            .unwrap();
        let context = RemoteProviderAccountSyncContext {
            home_kernel_id: "home-kernel".to_string(),
            home_session_id: "home-session".to_string(),
            home_agent_id: "home-agent".to_string(),
            execution_lease_id: lease.id,
        };
        for files in [
            Vec::new(),
            vec![crate::account_profile::ProviderAccountMaterializationFile {
                relative_path: ".credentials.json".to_string(),
                contents_base64: "bmV2ZXItbG9nLXRoaXM=".to_string(),
            }],
        ] {
            let with_native_login = !files.is_empty();
            let materialization = ProviderAccountMaterialization {
                profile: crate::account_profile::ProviderAccountReplicaMetadata {
                    provider_account_id: None,
                    owner_user_id: "owner-b".to_string(),
                    provider: "claude".to_string(),
                    profile_id: "work".to_string(),
                    label: "Work".to_string(),
                    origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                    is_default: false,
                },
                files,
                generated_at_ms: 1,
            };
            let error = RemoteLeaseRuntime::new(&mut app)
                .ensure_remote_provider_account(context.clone(), materialization)
                .expect_err("another Cloud user's lease must not get a Claude account");
            let refusal = error.to_string();
            assert!(
                refusal.contains("cannot be materialized on a remote worker"),
                "native login={with_native_login}: {refusal}"
            );
            assert!(refusal.contains("/provider setup-token claude"));
            assert!(refusal.contains("your own computer"));
            assert!(!refusal.contains("bmV2ZXItbG9nLXRoaXM"));
            assert!(app
                .provider_account_profile_registry()
                .list("owner-b", Some("claude"))
                .unwrap()
                .is_empty());
        }
        // Row 713: another Cloud user's lease is refused a Codex account with or without auth.json.
        for files in [
            Vec::new(),
            vec![crate::account_profile::ProviderAccountMaterializationFile {
                relative_path: "auth.json".to_string(),
                contents_base64: "bmV2ZXItbG9nLWNvZGV4".to_string(),
            }],
        ] {
            let materialization = ProviderAccountMaterialization {
                profile: crate::account_profile::ProviderAccountReplicaMetadata {
                    provider_account_id: None,
                    owner_user_id: "owner-b".to_string(),
                    provider: "codex".to_string(),
                    profile_id: "work".to_string(),
                    label: "Work".to_string(),
                    origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                    is_default: false,
                },
                files,
                generated_at_ms: 1,
            };
            let error = RemoteLeaseRuntime::new(&mut app)
                .ensure_remote_provider_account(context.clone(), materialization)
                .expect_err("another Cloud user's lease must not get a Codex account");
            let refusal = error.to_string();
            assert!(
                refusal.contains(
                    "Codex provider credentials cannot be materialized on a remote worker"
                ),
                "{refusal}"
            );
            assert!(!refusal.contains("bmV2ZXItbG9nLWNvZGV4"));
            assert!(app
                .provider_account_profile_registry()
                .list("owner-b", Some("codex"))
                .unwrap()
                .is_empty());
        }
        let _ = std::fs::remove_dir_all(root);
    }

    // Row 718: an ordinary worker with no configured Cloud user (`cloud_relay == None`) can still
    // receive incoming leases over `ordinary_lease_caller`, so it must keep refusing foreign or
    // unknown Cloud-user leases for Claude and Codex (with or without native credentials) while
    // allowing `local` leases to reuse local transferred copies or metadata-only Codex replicas.
    #[test]
    fn an_unenrolled_worker_refuses_foreign_cloud_leases_and_allows_local_leases() {
        let root = crate::test_support::TestTempDir::new("row718-unenrolled-worker");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        config.cloud_relay = None;
        config.user_config.state.path =
            Some(root.path().join("kernel/state.db").display().to_string());
        let mut app = crate::DaemonApp::bootstrap(config).unwrap();
        assert!(app.config().cloud_relay.is_none());

        // Install authenticated local transferred copies for both Claude and Codex under `local`
        // to prove foreign Cloud leases cannot reach or shadow them while `local` leases reuse them.
        let registry = app.provider_account_profile_registry();
        let install_local_copy = |provider: &str, label: &str, hash_char: &str| {
            let copy = registry
                .create_managed(crate::session::DEFAULT_LOCAL_USER_ID, provider, label)
                .unwrap();
            let receipt = crate::account_profile::ManagedContextProviderAccountReceipt {
                context_id: format!("context-local-{provider}"),
                package_sha256: hash_char.repeat(64),
                materialization_sha256: hash_char.repeat(64),
                provider: provider.to_string(),
                profile_id: copy.profile_id.clone(),
            };
            registry
                .record_transfer_origin(
                    crate::session::DEFAULT_LOCAL_USER_ID,
                    &receipt,
                    "home-kernel",
                    "work",
                )
                .unwrap();
            crate::test_support::authenticate_provider_account(
                &registry,
                crate::session::DEFAULT_LOCAL_USER_ID,
                provider,
                &copy.profile_id,
            )
            .unwrap();
            copy.profile_id
        };
        let local_claude_copy_id = install_local_copy("claude", "Local Claude Copy", "a");
        let local_codex_copy_id = install_local_copy("codex", "Local Codex Copy", "b");
        let local_claude_before: Vec<String> = registry
            .list(crate::session::DEFAULT_LOCAL_USER_ID, Some("claude"))
            .unwrap()
            .into_iter()
            .map(|profile| profile.profile_id)
            .collect();
        let local_codex_before: Vec<String> = registry
            .list(crate::session::DEFAULT_LOCAL_USER_ID, Some("codex"))
            .unwrap()
            .into_iter()
            .map(|profile| profile.profile_id)
            .collect();

        // 1. A foreign/unknown Cloud user's lease on an unenrolled worker is refused for both
        //    Claude and Codex, with or without native credential files, and leaves no replica.
        let foreign_lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "home-session",
                "home-agent-foreign",
                false,
                "owner-b",
            )
            .unwrap();
        let foreign_context = RemoteProviderAccountSyncContext {
            home_kernel_id: "home-kernel".to_string(),
            home_session_id: "home-session".to_string(),
            home_agent_id: "home-agent-foreign".to_string(),
            execution_lease_id: foreign_lease.id,
        };
        for (provider, secret_path, canary, expected_message) in [
            (
                "claude",
                ".credentials.json",
                "bmV2ZXItbG9nLWNsYXVkZQ==",
                "Claude provider credentials cannot be materialized on a remote worker",
            ),
            (
                "codex",
                "auth.json",
                "bmV2ZXItbG9nLWNvZGV4",
                "Codex provider credentials cannot be materialized on a remote worker",
            ),
        ] {
            for profile_id in ["work", "other"] {
                for files in [
                    Vec::new(),
                    vec![crate::account_profile::ProviderAccountMaterializationFile {
                        relative_path: secret_path.to_string(),
                        contents_base64: canary.to_string(),
                    }],
                ] {
                    let materialization = ProviderAccountMaterialization {
                        profile: crate::account_profile::ProviderAccountReplicaMetadata {
                            provider_account_id: None,
                            owner_user_id: "owner-b".to_string(),
                            provider: provider.to_string(),
                            profile_id: profile_id.to_string(),
                            label: "Foreign Work".to_string(),
                            origin:
                                crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                            is_default: false,
                        },
                        files,
                        generated_at_ms: 1,
                    };
                    let error = RemoteLeaseRuntime::new(&mut app)
                        .ensure_remote_provider_account(foreign_context.clone(), materialization)
                        .expect_err("unenrolled worker must refuse foreign Cloud-user lease");
                    let refusal = error.to_string();
                    assert!(
                        refusal.contains(expected_message),
                        "{provider}/{profile_id}: {refusal}"
                    );
                    assert!(
                        !refusal.contains(canary),
                        "{provider}/{profile_id}: {refusal}"
                    );
                    assert!(app
                        .provider_account_profile_registry()
                        .list("owner-b", Some(provider))
                        .unwrap()
                        .is_empty());
                }
            }
        }
        assert_eq!(
            app.provider_account_profile_registry()
                .list(crate::session::DEFAULT_LOCAL_USER_ID, Some("claude"))
                .unwrap()
                .into_iter()
                .map(|profile| profile.profile_id)
                .collect::<Vec<_>>(),
            local_claude_before
        );
        assert_eq!(
            app.provider_account_profile_registry()
                .list(crate::session::DEFAULT_LOCAL_USER_ID, Some("codex"))
                .unwrap()
                .into_iter()
                .map(|profile| profile.profile_id)
                .collect::<Vec<_>>(),
            local_codex_before
        );

        // 2. A `local` lease on the same unenrolled worker is allowed: it reuses transferred copies
        //    under `local`, reports missing-copy (not foreign-lease) for uncopied Claude profiles,
        //    allows metadata-only Codex replicas, and still refuses raw native credentials.
        let local_lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "home-session",
                "home-agent-local",
                false,
                crate::session::DEFAULT_LOCAL_USER_ID,
            )
            .unwrap();
        let local_context = RemoteProviderAccountSyncContext {
            home_kernel_id: "home-kernel".to_string(),
            home_session_id: "home-session".to_string(),
            home_agent_id: "home-agent-local".to_string(),
            execution_lease_id: local_lease.id,
        };
        let local_materialization =
            |provider: &str, profile_id: &str, files| ProviderAccountMaterialization {
                profile: crate::account_profile::ProviderAccountReplicaMetadata {
                    provider_account_id: None,
                    owner_user_id: crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
                    provider: provider.to_string(),
                    profile_id: profile_id.to_string(),
                    label: "Local Work".to_string(),
                    origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                    is_default: false,
                },
                files,
                generated_at_ms: 1,
            };

        let reused_claude = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(
                local_context.clone(),
                local_materialization("claude", "work", Vec::new()),
            )
            .expect("local lease must reuse transferred Claude copy on unenrolled worker");
        assert_eq!(reused_claude.profile_id, local_claude_copy_id);

        let missing_claude = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(
                local_context.clone(),
                local_materialization("claude", "uncopied", Vec::new()),
            )
            .expect_err("uncopied local Claude profile must report missing transferred copy");
        assert!(
            matches!(
                &missing_claude,
                DaemonError::LocalTransport { operation, .. }
                    if *operation
                        == crate::transport::relay_peer::REMOTE_PROVIDER_ACCOUNT_MISSING_OPERATION
            ),
            "expected missing transferred-copy error, got: {missing_claude}"
        );

        let native_claude_err = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(
                local_context.clone(),
                local_materialization(
                    "claude",
                    "uncopied",
                    vec![crate::account_profile::ProviderAccountMaterializationFile {
                        relative_path: ".credentials.json".to_string(),
                        contents_base64: "bmV2ZXItbG9nLWxvY2FsLWNsYXVkZQ==".to_string(),
                    }],
                ),
            )
            .expect_err("local lease must still refuse native Claude .credentials.json");
        assert!(
            native_claude_err
                .to_string()
                .contains("Claude provider credentials cannot be materialized on a remote worker"),
            "{native_claude_err}"
        );

        let reused_codex = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(
                local_context.clone(),
                local_materialization("codex", "work", Vec::new()),
            )
            .expect("local lease must reuse transferred Codex copy on unenrolled worker");
        assert_eq!(reused_codex.profile_id, local_codex_copy_id);

        let metadata_codex = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(
                local_context.clone(),
                local_materialization("codex", "uncopied", Vec::new()),
            )
            .expect("local lease must allow metadata-only Codex placement on unenrolled worker");
        assert_eq!(
            metadata_codex.owner_user_id,
            crate::session::DEFAULT_LOCAL_USER_ID
        );
        assert_eq!(metadata_codex.profile_id, "uncopied");

        let native_codex_err = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(
                local_context,
                local_materialization(
                    "codex",
                    "uncopied-auth",
                    vec![crate::account_profile::ProviderAccountMaterializationFile {
                        relative_path: "auth.json".to_string(),
                        contents_base64: "bmV2ZXItbG9nLWxvY2FsLWNvZGV4".to_string(),
                    }],
                ),
            )
            .expect_err("local lease must still refuse raw Codex auth.json");
        assert!(
            native_codex_err
                .to_string()
                .contains("Codex provider credentials cannot be materialized on a remote worker"),
            "{native_codex_err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn credentialless_opencode_placement_can_later_receive_a_login() {
        credentialless_opencode_placement_then_login(vec![], "remote-opencode-credentialless");
    }

    // An auth store the native tool wrote without any service is the same signed-out profile.
    #[cfg(unix)]
    #[test]
    fn empty_auth_store_opencode_placement_can_later_receive_a_login() {
        use base64::Engine as _;
        credentialless_opencode_placement_then_login(
            vec![crate::account_profile::ProviderAccountMaterializationFile {
                relative_path: "data/opencode/credentials.json".into(),
                contents_base64: base64::engine::general_purpose::STANDARD.encode(b"[]"),
            }],
            "remote-opencode-empty-store",
        );
    }

    #[cfg(unix)]
    fn credentialless_opencode_placement_then_login(
        signed_out_files: Vec<crate::account_profile::ProviderAccountMaterializationFile>,
        fixture: &str,
    ) {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let root = crate::test_support::TestWorktree::new(fixture);
        let _native = install_opencode_auth_fixture(root.path());
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        config.user_config.state.path =
            Some(root.path().join("kernel/state.db").display().to_string());
        let mut app = crate::DaemonApp::bootstrap(config).unwrap();
        let mut worker = RemoteLeaseRuntime::new(&mut app);
        let lease = worker
            .create_execution_lease("home-kernel", "room", "agent", false, "owner-a")
            .unwrap();
        let context = RemoteProviderAccountSyncContext {
            home_kernel_id: "home-kernel".into(),
            home_session_id: "room".into(),
            home_agent_id: "agent".into(),
            execution_lease_id: lease.id,
        };
        let mut materialization = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-a".into(),
                provider: "opencode".into(),
                profile_id: "work".into(),
                label: "Work".into(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: true,
            },
            files: signed_out_files,
            generated_at_ms: 1,
        };
        for _ in 0..2 {
            let profile = worker
                .ensure_remote_provider_account(context.clone(), materialization.clone())
                .unwrap();
            assert_eq!(profile.auth_state, ProviderAccountAuthState::NotConfigured);
        }

        use base64::Engine as _;
        materialization.files = vec![crate::account_profile::ProviderAccountMaterializationFile {
            relative_path: "data/opencode/credentials.json".into(),
            contents_base64: base64::engine::general_purpose::STANDARD
                .encode(br#"[{"active":true,"id":"cred_opencode","integrationID":"opencode","value":{"type":"key","key":"synthetic-home"}}]"#),
        }];
        let profile = worker
            .ensure_remote_provider_account(context, materialization)
            .unwrap();
        assert_eq!(profile.auth_state, ProviderAccountAuthState::Authenticated);
        assert_eq!(profile.profile_id, "work");
    }

    #[cfg(unix)]
    #[test]
    fn repeated_ensure_preserves_the_worker_owned_provider_profile() {
        let _env = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-remote-account-handoff-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let _native_auth = install_opencode_auth_fixture(&root);
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
        let mut app = crate::DaemonApp::bootstrap(config).unwrap();
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "home-session",
                "home-agent",
                false,
                "owner-a",
            )
            .unwrap();
        let context = RemoteProviderAccountSyncContext {
            home_kernel_id: "home-kernel".to_string(),
            home_session_id: "home-session".to_string(),
            home_agent_id: "home-agent".to_string(),
            execution_lease_id: lease.id,
        };
        let materialization = |synthetic_key: &str| ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-a".to_string(),
                provider: "opencode".to_string(),
                profile_id: "work".to_string(),
                label: "Work".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: vec![crate::account_profile::ProviderAccountMaterializationFile {
                relative_path: "data/opencode/credentials.json".to_string(),
                contents_base64: base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    serde_json::to_vec(&serde_json::json!([{
                    "id": "cred_opencode",
                    "integrationID": "opencode",
                    "value": {"type": "key", "key": synthetic_key}
                    }]))
                    .unwrap(),
                ),
            }],
            generated_at_ms: 1,
        };

        RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context.clone(), materialization("synthetic-initial"))
            .unwrap();
        let environment = app
            .provider_account_profile_registry()
            .resolve_environment("owner-a", "opencode", "work")
            .unwrap();
        let provider_config_dir =
            std::path::Path::new(&environment["XDG_CONFIG_HOME"]).join("opencode");
        std::fs::create_dir_all(&provider_config_dir).unwrap();
        let settings_path = provider_config_dir.join("opencode.json");
        let provider_state_path = provider_config_dir.join("provider-owned-state.json");
        std::fs::write(&settings_path, br#"{"model":"worker-model"}"#).unwrap();
        std::fs::write(&provider_state_path, b"worker-state").unwrap();
        let auth_path =
            std::path::Path::new(&environment["XDG_DATA_HOME"]).join("opencode/credentials.json");
        let worker_auth = serde_json::to_vec(&serde_json::json!([{
        "id": "cred_opencode",
        "integrationID": "opencode",
        "value": {"type": "key", "key": "synthetic-worker"}
        }]))
        .unwrap();
        std::fs::write(&auth_path, &worker_auth).unwrap();

        RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context, materialization("synthetic-refresh"))
            .unwrap();

        assert_eq!(std::fs::read(&auth_path).unwrap(), worker_auth);
        assert_eq!(
            std::fs::read(&settings_path).unwrap(),
            br#"{"model":"worker-model"}"#
        );
        assert_eq!(
            std::fs::read(&provider_state_path).unwrap(),
            b"worker-state"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn a_lease_uses_the_login_the_transfer_installed_instead_of_making_a_second_copy() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-remote-account-transferred-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let _cleanup = install_opencode_auth_fixture(&root);
        let (mut app, context) = remote_account_fixture(&root);
        let registry = app.provider_account_profile_registry();
        let materialization = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-a".to_string(),
                provider: "opencode".to_string(),
                profile_id: "home-work".to_string(),
                label: "Work".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: vec![crate::account_profile::ProviderAccountMaterializationFile {
                relative_path: "data/opencode/credentials.json".to_string(),
                contents_base64: base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    serde_json::to_vec(&serde_json::json!([{
                    "id": "cred_opencode",
                    "integrationID": "opencode",
                    "value": {"type": "key", "key": "synthetic-home"}
                    }]))
                    .unwrap(),
                ),
            }],
            generated_at_ms: 1,
        };
        // The transfer installed this account here under the worker's own id.
        let mut installed = materialization.clone();
        installed.profile.profile_id = "worker-work".to_string();
        let receipt = registry
            .materialize_managed_context_replica(
                "owner-a",
                "context-a",
                &"a".repeat(64),
                &installed,
            )
            .unwrap();
        registry
            .record_transfer_origin("owner-a", &receipt, "home-kernel", "home-work")
            .unwrap();
        let before = registry.list("owner-a", Some("opencode")).unwrap().len();

        let profile = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context.clone(), materialization.clone())
            .unwrap();

        assert_eq!(
            profile.profile_id, "worker-work",
            "the lease runs on the login that is already here"
        );
        assert_eq!(
            registry.list("owner-a", Some("opencode")).unwrap().len(),
            before,
            "no second copy of the login"
        );

        // A copy from another account of the same kernel is not this one.
        let mut other = materialization;
        other.profile.profile_id = "home-other".to_string();
        let replica = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context, other)
            .unwrap();
        assert_eq!(replica.profile_id, "home-other");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn leased_claude_account_setup_without_transferred_copy_leaves_no_duplicate_home_profile_entry()
    {
        let root = crate::test_support::TestTempDir::new("row636-claude-no-duplicate");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: "owner-a".to_string(),
            ..Default::default()
        });
        config.user_config.state.path =
            Some(root.path().join("kernel/state.db").display().to_string());
        let mut app = crate::DaemonApp::bootstrap(config).unwrap();
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "home-session",
                "home-agent",
                false,
                "owner-a",
            )
            .unwrap();
        let context = RemoteProviderAccountSyncContext {
            home_kernel_id: "home-kernel".to_string(),
            home_session_id: "home-session".to_string(),
            home_agent_id: "home-agent".to_string(),
            execution_lease_id: lease.id.clone(),
        };
        let materialization = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-a".to_string(),
                provider: "claude".to_string(),
                profile_id: "home-claude-id".to_string(),
                label: "Home Claude".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: Vec::new(),
            generated_at_ms: 1,
        };

        let missing = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context.clone(), materialization.clone())
            .expect_err("Claude setup without a transferred copy must not create an empty replica under the home profile id");
        assert!(
            missing.to_string().contains("transferred copy"),
            "expected missing transferred-copy refusal, got: {missing}"
        );
        let registry = app.provider_account_profile_registry();
        assert!(
            registry
                .list("owner-a", Some("claude"))
                .unwrap()
                .iter()
                .all(|profile| profile.profile_id != "home-claude-id"),
            "must not leave a duplicate worker entry under the home profile id"
        );
        assert!(
            registry
                .list(crate::session::DEFAULT_LOCAL_USER_ID, Some("claude"))
                .unwrap()
                .iter()
                .all(|profile| profile.profile_id != "home-claude-id"),
            "must not leave a duplicate account-authority entry under the home profile id"
        );

        // Once the worker holds a transferred copy, leased setup reuses only that copy.
        let copied = registry
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                "Copied Claude",
            )
            .unwrap();
        let receipt = crate::account_profile::ManagedContextProviderAccountReceipt {
            context_id: "context-claude".to_string(),
            package_sha256: "c".repeat(64),
            materialization_sha256: "c".repeat(64),
            provider: "claude".to_string(),
            profile_id: copied.profile_id.clone(),
        };
        registry
            .record_transfer_origin(
                crate::session::DEFAULT_LOCAL_USER_ID,
                &receipt,
                "home-kernel",
                "home-claude-id",
            )
            .unwrap();
        crate::test_support::authenticate_provider_account(
            &registry,
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            &copied.profile_id,
        )
        .unwrap();

        let reused = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context, materialization)
            .expect("leased Claude setup must reuse the worker's transferred copy");
        assert_eq!(reused.profile_id, copied.profile_id);
        assert!(
            registry
                .list("owner-a", Some("claude"))
                .unwrap()
                .iter()
                .all(|profile| profile.profile_id != "home-claude-id"),
            "reusing the transferred copy must never create a home-profile-id entry"
        );
    }

    #[cfg(unix)]
    #[test]
    fn ensure_remote_provider_account_never_creates_duplicate_when_transferred_copy_validation_fails(
    ) {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = crate::test_support::TestTempDir::new("row636-transferred-validation-fail");
        let _cleanup = install_opencode_auth_fixture(root.path());
        let (mut app, context) = remote_account_fixture(root.path());
        let registry = app.provider_account_profile_registry();

        // Install a transferred OpenCode copy whose sign-in is malformed (fails validation).
        let broken_transfer = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-a".to_string(),
                provider: "opencode".to_string(),
                profile_id: "worker-opencode-copy".to_string(),
                label: "Work".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: vec![crate::account_profile::ProviderAccountMaterializationFile {
                relative_path: "data/opencode/credentials.json".to_string(),
                contents_base64: base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    br#"[{"active":true,"id":"cred_opencode","integrationID":"opencode","value":{"type":"key","key":""}}]"#,
                ),
            }],
            generated_at_ms: 1,
        };
        let receipt = registry
            .materialize_managed_context_replica(
                "owner-a",
                "context-opencode",
                &"b".repeat(64),
                &broken_transfer,
            )
            .unwrap();
        registry
            .record_transfer_origin("owner-a", &receipt, "home-kernel", "home-opencode-id")
            .unwrap();
        let before_ids: Vec<String> = registry
            .list("owner-a", Some("opencode"))
            .unwrap()
            .into_iter()
            .map(|profile| profile.profile_id)
            .collect();

        // Even with valid home materialization files, EnsureRemoteProviderAccount must fail on
        // the existing transferred copy rather than falling through to create a duplicate under
        // `home-opencode-id`.
        let valid_home = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-a".to_string(),
                provider: "opencode".to_string(),
                profile_id: "home-opencode-id".to_string(),
                label: "Work".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: vec![crate::account_profile::ProviderAccountMaterializationFile {
                relative_path: "data/opencode/credentials.json".to_string(),
                contents_base64: base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    serde_json::to_vec(&serde_json::json!([{
                    "id": "cred_opencode",
                    "integrationID": "opencode",
                    "value": {"type": "key", "key": "synthetic-home"}
                    }]))
                    .unwrap(),
                ),
            }],
            generated_at_ms: 1,
        };
        let error = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context, valid_home)
            .expect_err("failed validation of an existing transferred copy must not fall through");
        let _ = error;
        let after_ids: Vec<String> = registry
            .list("owner-a", Some("opencode"))
            .unwrap()
            .into_iter()
            .map(|profile| profile.profile_id)
            .collect();
        assert_eq!(
            after_ids, before_ids,
            "failed validation of a transferred copy must not create a duplicate under the home profile id"
        );
    }

    // A transfer or an account copy installs under the account authority
    // (`local` for the configured Cloud user), whoever owns the lease.
    #[cfg(unix)]
    #[test]
    fn a_lease_of_the_cloud_user_uses_the_login_installed_under_the_account_authority() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-remote-account-authority-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let _cleanup = install_opencode_auth_fixture(&root);
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        // The kernel's state folder is private to agents, so the test's opencode lives beside it.
        config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: "cloud-owner".into(),
            ..Default::default()
        });
        let mut app = crate::DaemonApp::bootstrap(config).unwrap();
        let registry = app.provider_account_profile_registry();
        let materialization = |owner: &str| ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: owner.to_string(),
                provider: "opencode".to_string(),
                profile_id: "home-work".to_string(),
                label: "Work".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: vec![crate::account_profile::ProviderAccountMaterializationFile {
                relative_path: "data/opencode/credentials.json".to_string(),
                contents_base64: base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    serde_json::to_vec(&serde_json::json!([{
                    "id": "cred_opencode",
                    "integrationID": "opencode",
                    "value": {"type": "key", "key": "synthetic-home"}
                    }]))
                    .unwrap(),
                ),
            }],
            generated_at_ms: 1,
        };
        let mut installed = materialization("local");
        installed.profile.profile_id = "worker-work".to_string();
        let receipt = registry
            .materialize_managed_context_replica("local", "context-a", &"a".repeat(64), &installed)
            .unwrap();
        registry
            .record_transfer_origin("local", &receipt, "home-kernel", "home-work")
            .unwrap();
        for (lease_owner, runs_on_installed) in [
            ("local", true),
            ("cloud-owner", true),
            ("collaborator", false),
        ] {
            let lease = RemoteLeaseRuntime::new(&mut app)
                .create_execution_lease(
                    "home-kernel",
                    "home-session",
                    "home-agent",
                    false,
                    lease_owner,
                )
                .unwrap();
            let context = RemoteProviderAccountSyncContext {
                home_kernel_id: "home-kernel".to_string(),
                home_session_id: "home-session".to_string(),
                home_agent_id: "home-agent".to_string(),
                execution_lease_id: lease.id.clone(),
            };
            let profile = RemoteLeaseRuntime::new(&mut app)
                .ensure_remote_provider_account(context.clone(), materialization(lease_owner))
                .unwrap();
            if runs_on_installed {
                assert_eq!(profile.profile_id, "worker-work", "{lease_owner}");
                assert_eq!(profile.owner_user_id, "local", "{lease_owner}");
                RemoteLeaseRuntime::new(&mut app)
                    .validate_remote_provider_account_result(&context, &profile.owner_user_id)
                    .unwrap();
            } else {
                assert_eq!(profile.profile_id, "home-work", "{lease_owner}");
                assert_eq!(profile.owner_user_id, lease_owner);
            }
            // The leased agent runs on the account the lease resolved.
            let leased = RemoteLeaseRuntime::new(&mut app)
                .create_leased_agent_from_base_directory(
                    &root,
                    &lease.id,
                    "opencode",
                    &profile.profile_id,
                    Some("model".into()),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
            assert_eq!(
                app.provider_account_owner_for_execution(
                    &leased.backing_session_id,
                    Some(&leased.backing_agent_id),
                )
                .unwrap(),
                profile.owner_user_id,
                "{lease_owner}"
            );
            assert_eq!(
                RemoteLeaseRuntime::new(&mut app)
                    .resolve_leased_profile_account(&leased, "opencode", &profile.profile_id)
                    .unwrap(),
                profile.profile_id,
                "{lease_owner}"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn remote_auth_validation_policy_preserves_codex_and_claude_handoffs() {
        // Managed slices still materialize and validate Codex auth.json; worker kernels
        // receive Codex credentials through tracked CopyProviderAccountToKernel instead.
        assert!(remote_provider_account_requires_auth_validation(
            "codex",
            ProviderAccountAuthState::Unknown,
            true,
        ));
        assert!(!remote_provider_account_requires_auth_validation(
            "codex",
            ProviderAccountAuthState::Unknown,
            false,
        ));
        assert!(!remote_provider_account_requires_auth_validation(
            "codex",
            ProviderAccountAuthState::Authenticated,
            true,
        ));
        assert!(!remote_provider_account_requires_auth_validation(
            "claude",
            ProviderAccountAuthState::Unknown,
            false,
        ));
        assert!(!remote_provider_account_requires_auth_validation(
            "claude",
            ProviderAccountAuthState::Unknown,
            true,
        ));
        assert!(remote_provider_account_requires_auth_validation(
            "opencode",
            ProviderAccountAuthState::Unknown,
            false,
        ));
    }

    #[cfg(unix)]
    #[test]
    fn managed_slice_codex_replica_with_auth_json_requires_authentication_while_worker_metadata_replica_validates(
    ) {
        use base64::Engine as _;

        let root = std::env::temp_dir().join(format!(
            "chariox-codex-slice-vs-worker-validation-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let (app, _context) = remote_account_fixture(&root);
        let registry = app.provider_account_profile_registry();

        // 1. Managed-slice Codex replica carrying auth.json must NOT validate while Unknown.
        let slice_mat = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-1".to_string(),
                provider: "codex".to_string(),
                profile_id: "slice-codex-1".to_string(),
                label: "Slice Codex".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: vec![crate::account_profile::ProviderAccountMaterializationFile {
                relative_path: "auth.json".to_string(),
                contents_base64: base64::engine::general_purpose::STANDARD
                    .encode(br#"{"tokens":{"access_token":"slice-token"}}"#),
            }],
            generated_at_ms: 1,
        };
        let (slice_profile, _) = registry
            .materialize_replica_with_rollback_state("owner-1", &slice_mat)
            .unwrap();
        assert_eq!(slice_profile.auth_state, ProviderAccountAuthState::Unknown);
        let err = registry
            .mark_materialized_replica_validated("owner-1", "codex", &slice_profile.profile_id)
            .expect_err(
                "managed-slice Codex replica with auth.json must fail validation while Unknown",
            );
        assert!(
            err.to_string()
                .contains("provider-native authentication has not succeeded"),
            "unexpected error: {err}"
        );

        // Once observed as Authenticated, the managed-slice replica validates cleanly.
        registry
            .update_observation(
                "owner-1",
                "codex",
                &slice_profile.profile_id,
                ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        registry
            .mark_materialized_replica_validated("owner-1", "codex", &slice_profile.profile_id)
            .expect("authenticated managed-slice Codex replica should validate");

        // 2. Worker metadata-only Codex replica (no auth.json) validates while Unknown.
        let worker_mat = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-1".to_string(),
                provider: "codex".to_string(),
                profile_id: "worker-codex-1".to_string(),
                label: "Worker Codex".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: Vec::new(),
            generated_at_ms: 1,
        };
        let (worker_profile, _) = registry
            .materialize_replica_with_rollback_state("owner-1", &worker_mat)
            .unwrap();
        registry
            .mark_materialized_replica_validated("owner-1", "codex", &worker_profile.profile_id)
            .expect("worker metadata-only Codex replica without auth.json should validate");

        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn failed_default_materialization_restores_the_exact_previous_default() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-remote-opencode-default-rollback-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let _cleanup = install_opencode_auth_fixture(&root);
        let (mut app, context) = remote_account_fixture(&root);
        let registry = app.provider_account_profile_registry();
        let profile_a = registry
            .create_managed("owner-a", "opencode", "A")
            .expect("create A");
        let profile_b = registry
            .create_managed("owner-a", "opencode", "B")
            .expect("create B");
        registry
            .set_default("owner-a", "opencode", &profile_b.profile_id)
            .expect("select B");
        let failed_c = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-a".to_string(),
                provider: "opencode".to_string(),
                profile_id: "failed-c".to_string(),
                label: "C".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::Linked,
                is_default: true,
            },
            files: vec![crate::account_profile::ProviderAccountMaterializationFile {
                relative_path: "data/opencode/credentials.json".to_string(),
                contents_base64: "W3siYWN0aXZlIjp0cnVlLCJpZCI6ImNyZWRfb3BlbmNvZGUiLCJpbnRlZ3JhdGlvbklEIjoib3BlbmNvZGUiLCJ2YWx1ZSI6eyJ0eXBlIjoia2V5Iiwia2V5IjoiIn19XQ==".to_string(),
            }],
            generated_at_ms: 1,
        };

        RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context, failed_c)
            .expect_err("invalid default C must fail closed");

        let profiles = app
            .provider_account_profile_registry()
            .list("owner-a", Some("opencode"))
            .expect("list profiles after rollback");
        assert!(
            !profiles
                .iter()
                .find(|profile| profile.profile_id == profile_a.profile_id)
                .expect("A survives")
                .is_default
        );
        assert!(
            profiles
                .iter()
                .find(|profile| profile.profile_id == profile_b.profile_id)
                .expect("B survives")
                .is_default
        );
        assert!(profiles
            .iter()
            .all(|profile| profile.profile_id != "failed-c"));
    }

    // MP-08 / MP-10 / MP-11: a short auth probe must not strand native
    // background refresh ownership ahead of the explicit worker catalog warmup.
    #[cfg(unix)]
    #[test]
    fn opencode_auth_probe_does_not_strand_the_next_explicit_catalog_refresh() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-remote-opencode-quiescent-probe-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let _cleanup = install_opencode_auth_fixture(&root);
        std::fs::write(root.join("require-quiescent-auth-probe"), "").unwrap();
        let (mut app, context) = remote_account_fixture(&root);
        let materialization = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-a".into(),
                provider: "opencode".into(),
                profile_id: "quiescent-probe".into(),
                label: "OpenCode Zen".into(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::Linked,
                is_default: false,
            },
            files: vec![crate::account_profile::ProviderAccountMaterializationFile {
                relative_path: "data/opencode/credentials.json".into(),
                contents_base64: "W3siYWN0aXZlIjp0cnVlLCJpZCI6ImNyZWRfb3BlbmNvZGUiLCJpbnRlZ3JhdGlvbklEIjoib3BlbmNvZGUiLCJ2YWx1ZSI6eyJ0eXBlIjoia2V5Iiwia2V5IjoiemVuLXNlY3JldCJ9fV0="
                    .into(),
            }],
            generated_at_ms: 1,
        };
        let profile = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context, materialization)
            .expect("the auth probe must leave explicit native catalog refresh runnable");
        assert_eq!(profile.auth_state, ProviderAccountAuthState::Authenticated);
        assert!(profile.last_validated_at_ms.is_some());
        assert!(root.join("explicit-refresh-observed").exists());
    }

    #[cfg(unix)]
    #[test]
    fn opencode_materialization_requires_native_authentication_before_acknowledgement() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-remote-opencode-auth-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let _cleanup = install_opencode_auth_fixture(&root);
        let (mut app, context) = remote_account_fixture(&root);
        let materialization =
            |profile_id: &str, contents_base64: &str| ProviderAccountMaterialization {
                profile: crate::account_profile::ProviderAccountReplicaMetadata {
                    provider_account_id: None,
                    owner_user_id: "owner-a".to_string(),
                    provider: "opencode".to_string(),
                    profile_id: profile_id.to_string(),
                    label: "OpenCode Zen".to_string(),
                    origin: crate::account_profile::ProviderAccountProfileOrigin::Linked,
                    is_default: false,
                },
                files: vec![crate::account_profile::ProviderAccountMaterializationFile {
                    relative_path: "data/opencode/credentials.json".to_string(),
                    contents_base64: contents_base64.to_string(),
                }],
                generated_at_ms: 1,
            };

        let profile = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(
                context.clone(),
                materialization(
                    "opencode-valid",
                    "W3siYWN0aXZlIjp0cnVlLCJpZCI6ImNyZWRfb3BlbmNvZGUiLCJpbnRlZ3JhdGlvbklEIjoib3BlbmNvZGUiLCJ2YWx1ZSI6eyJ0eXBlIjoia2V5Iiwia2V5IjoiemVuLXNlY3JldCJ9fV0=",
                ),
            )
            .expect("OpenCode itself should take transferred credentials");
        assert_eq!(
            profile.auth_state,
            crate::account_profile::ProviderAccountAuthState::Authenticated
        );
        assert!(profile.last_validated_at_ms.is_some());

        let error = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(
                context.clone(),
                materialization(
                    "opencode-invalid",
                    "W3siYWN0aXZlIjp0cnVlLCJpZCI6ImNyZWRfb3BlbmNvZGUiLCJpbnRlZ3JhdGlvbklEIjoib3BlbmNvZGUiLCJ2YWx1ZSI6eyJ0eXBlIjoia2V5Iiwia2V5IjoiIn19XQ==",
                ),
            )
            .expect_err("malformed transferred credentials must fail closed");
        let message = error.to_string();
        // Local provisioning retains the reason; the relay projection redacts account names.
        assert!(matches!(
            &error,
            DaemonError::ProviderProfileRefused {
                reason: crate::error::ProviderProfileRefusal::Unauthenticated,
                ..
            }
        ));
        assert!(message.contains("not authenticated"), "{message}");
        assert!(message.contains("Provider Accounts"), "{message}");
        assert!(message.contains("OpenCode Zen"), "{message}");
        assert!(
            !message.contains("W3siYWN0aXZlIjp0cnVlLCJpZCI6ImNyZWRfb3BlbmNv"),
            "{message}"
        );
        let corrected = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(
                context.clone(),
                materialization(
                    "opencode-invalid",
                    "W3siYWN0aXZlIjp0cnVlLCJpZCI6ImNyZWRfb3BlbmNvZGUiLCJpbnRlZ3JhdGlvbklEIjoib3BlbmNvZGUiLCJ2YWx1ZSI6eyJ0eXBlIjoia2V5Iiwia2V5IjoiemVuLXNlY3JldCJ9fV0=",
                ),
            )
            .expect("corrected materialization should replace the failed fresh replica");
        assert_eq!(
            corrected.auth_state,
            crate::account_profile::ProviderAccountAuthState::Authenticated
        );

        let environment = app
            .provider_account_profile_registry()
            .resolve_environment("owner-a", "opencode", "opencode-invalid")
            .expect("corrected profile should resolve on the worker");
        let auth_path = std::path::Path::new(&environment["XDG_DATA_HOME"])
            .join("opencode")
            .join("credentials.json");
        let worker_owned_auth = br#"[{"active":true,"id":"cred_opencode","integrationID":"opencode","value":{"type":"key","key":"worker-secret"}}]"#;
        std::fs::write(&auth_path, worker_owned_auth)
            .expect("test should simulate provider-owned credential rotation");

        let repeated = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(
                context,
                materialization(
                    "opencode-invalid",
                    "W3siYWN0aXZlIjp0cnVlLCJpZCI6ImNyZWRfb3BlbmNvZGUiLCJpbnRlZ3JhdGlvbklEIjoib3BlbmNvZGUiLCJ2YWx1ZSI6eyJ0eXBlIjoia2V5Iiwia2V5IjoiaG9tZS1yZWZyZXNoIn19XQ==",
                ),
            )
            .expect("repeated ensure should preserve the authenticated worker profile");
        assert_eq!(
            repeated.auth_state,
            crate::account_profile::ProviderAccountAuthState::Authenticated
        );
        assert_eq!(
            std::fs::read(&auth_path).expect("worker auth should remain readable"),
            worker_owned_auth,
        );
    }

    #[cfg(unix)]
    #[test]
    fn old_format_failed_opencode_replica_retries_without_erasing_worker_files() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-old-format-opencode-retry-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let _cleanup = install_opencode_auth_fixture(&root);
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
        let registry_path = config.account_profile_registry_path();
        let old = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-a".to_string(),
                provider: "opencode".to_string(),
                profile_id: "old-worker".to_string(),
                label: "Old worker".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: Vec::new(),
            generated_at_ms: 1,
        };
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(&registry_path)
            .expect("old registry should open");
        registry
            .materialize_replica_with_rollback_state("owner-a", &old)
            .expect("old worker account should materialize");
        registry
            .update_observation(
                "owner-a",
                "opencode",
                "old-worker",
                ProviderAccountAuthState::NotConfigured,
                None,
                None,
                None,
                None,
            )
            .expect("old native validation failure should persist");
        let parent = root.join("kernel/provider-accounts/owner-a/opencode");
        std::fs::write(parent.join("old-worker/worker-note"), b"worker-owned")
            .expect("worker data should be present");
        let mut fixed = old.clone();
        fixed.profile.profile_id = "fixed-worker".to_string();
        fixed.profile.label = "Fixed worker".to_string();
        registry
            .materialize_replica_with_rollback_state("owner-a", &fixed)
            .expect("second old account should materialize");
        registry
            .update_observation(
                "owner-a",
                "opencode",
                "fixed-worker",
                ProviderAccountAuthState::NotConfigured,
                None,
                None,
                None,
                None,
            )
            .expect("stale old failure should persist");
        let worker_auth = parent.join("fixed-worker/data/opencode/credentials.json");
        std::fs::create_dir_all(worker_auth.parent().unwrap())
            .expect("worker credential directory should be writable");
        let worker_owned_auth = br#"[{"active":true,"id":"cred_opencode","integrationID":"opencode","value":{"type":"key","key":"worker-secret"}}]"#;
        std::fs::write(&worker_auth, worker_owned_auth)
            .expect("worker should be able to repair credentials locally");
        let mut transient = fixed.clone();
        transient.profile.profile_id = "transient-worker".to_string();
        registry
            .materialize_replica_with_rollback_state("owner-a", &transient)
            .expect("third old account should materialize");
        registry
            .update_observation(
                "owner-a",
                "opencode",
                "transient-worker",
                ProviderAccountAuthState::NotConfigured,
                None,
                None,
                None,
                None,
            )
            .expect("transient old failure should persist");
        let transient_auth = parent.join("transient-worker/data/opencode/credentials.json");
        std::fs::create_dir_all(transient_auth.parent().unwrap()).unwrap();
        std::fs::write(&transient_auth, worker_owned_auth).unwrap();
        drop(registry);
        let mut old_document: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&registry_path).unwrap()).unwrap();
        for profile in old_document["profiles"].as_array_mut().unwrap() {
            let old_profile = profile.as_object_mut().unwrap();
            for field in [
                "pending_native_validation",
                "legacy_unpinned_replica",
                "replica_root_identity",
                "replica_previous_default_profile_id",
            ] {
                old_profile.remove(field);
            }
        }
        std::fs::write(&registry_path, serde_json::to_vec(&old_document).unwrap()).unwrap();

        let mut app = crate::DaemonApp::bootstrap(config).expect("old worker should reopen");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "home-session",
                "home-agent",
                false,
                "owner-a",
            )
            .unwrap();
        let context = RemoteProviderAccountSyncContext {
            home_kernel_id: "home-kernel".to_string(),
            home_session_id: "home-session".to_string(),
            home_agent_id: "home-agent".to_string(),
            execution_lease_id: lease.id,
        };
        let corrected = ProviderAccountMaterialization {
            files: vec![crate::account_profile::ProviderAccountMaterializationFile {
                relative_path: "data/opencode/credentials.json".to_string(),
                contents_base64: "W3siYWN0aXZlIjp0cnVlLCJpZCI6ImNyZWRfb3BlbmNvZGUiLCJpbnRlZ3JhdGlvbklEIjoib3BlbmNvZGUiLCJ2YWx1ZSI6eyJ0eXBlIjoia2V5Iiwia2V5IjoiemVuLXNlY3JldCJ9fV0="
                    .to_string(),
            }],
            ..old
        };
        let profile = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context.clone(), corrected)
            .expect("corrected transfer should validate after retaining failed old data");
        assert_eq!(profile.auth_state, ProviderAccountAuthState::Authenticated);
        let retained = std::fs::read_dir(&parent)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(".old-worker.legacy-retained-"))
            })
            .expect("old worker account should be retained separately");
        assert_eq!(
            std::fs::read(retained.join("worker-note")).unwrap(),
            b"worker-owned"
        );
        assert!(parent
            .join("old-worker/data/opencode/credentials.json")
            .is_file());
        let repaired = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context.clone(), fixed)
            .expect("worker-repaired credentials must win over another home transfer");
        assert_eq!(repaired.auth_state, ProviderAccountAuthState::Authenticated);
        assert_eq!(std::fs::read(&worker_auth).unwrap(), worker_owned_auth);

        std::fs::write(root.join("opencode"), b"#!/bin/sh\nexit 2\n").unwrap();
        assert!(RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context, transient)
            .is_err());
        assert!(app
            .provider_account_profile_registry()
            .get("owner-a", "opencode", "transient-worker")
            .is_ok());
        assert_eq!(std::fs::read(&transient_auth).unwrap(), worker_owned_auth);
    }

    #[cfg(unix)]
    #[test]
    fn old_format_opencode_replica_without_provider_parent_can_retry() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-old-format-opencode-missing-parent-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let _cleanup = install_opencode_auth_fixture(&root);
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
        let registry_path = config.account_profile_registry_path();
        let old = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-a".to_string(),
                provider: "opencode".to_string(),
                profile_id: "old-worker".to_string(),
                label: "Old worker".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: Vec::new(),
            generated_at_ms: 1,
        };
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(&registry_path)
            .expect("old registry should open");
        registry
            .materialize_replica_with_rollback_state("owner-a", &old)
            .expect("old worker profile should materialize");
        registry
            .update_observation(
                "owner-a",
                "opencode",
                "old-worker",
                ProviderAccountAuthState::NotConfigured,
                None,
                None,
                None,
                None,
            )
            .expect("old unauthenticated observation should persist");
        drop(registry);
        let mut document: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&registry_path).unwrap()).unwrap();
        let profile = &mut document["profiles"][0];
        for field in [
            "pending_native_validation",
            "legacy_unpinned_replica",
            "replica_root_identity",
            "replica_previous_default_profile_id",
        ] {
            profile.as_object_mut().unwrap().remove(field);
        }
        std::fs::write(&registry_path, serde_json::to_vec(&document).unwrap()).unwrap();
        let provider_parent = root.join("kernel/provider-accounts/owner-a/opencode");
        std::fs::remove_dir_all(&provider_parent).expect("simulate absent old provider parent");

        let mut app = crate::DaemonApp::bootstrap(config).expect("old worker should reopen");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "home-session",
                "home-agent",
                false,
                "owner-a",
            )
            .unwrap();
        let context = RemoteProviderAccountSyncContext {
            home_kernel_id: "home-kernel".to_string(),
            home_session_id: "home-session".to_string(),
            home_agent_id: "home-agent".to_string(),
            execution_lease_id: lease.id,
        };
        let corrected = ProviderAccountMaterialization {
            files: vec![crate::account_profile::ProviderAccountMaterializationFile {
                relative_path: "data/opencode/credentials.json".to_string(),
                contents_base64: "W3siYWN0aXZlIjp0cnVlLCJpZCI6ImNyZWRfb3BlbmNvZGUiLCJpbnRlZ3JhdGlvbklEIjoib3BlbmNvZGUiLCJ2YWx1ZSI6eyJ0eXBlIjoia2V5Iiwia2V5IjoiemVuLXNlY3JldCJ9fV0="
                    .to_string(),
            }],
            ..old
        };
        let profile = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context, corrected)
            .expect("successful unauthenticated probe should allow corrected materialization");
        assert_eq!(profile.auth_state, ProviderAccountAuthState::Authenticated);
        assert!(provider_parent
            .join("old-worker/data/opencode/credentials.json")
            .is_file());
    }

    #[cfg(unix)]
    #[test]
    fn old_format_authenticated_opencode_revalidates_replaced_root() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-old-format-opencode-replaced-root-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let _cleanup = install_opencode_auth_fixture(&root);
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
        let registry_path = config.account_profile_registry_path();
        let old = ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-a".to_string(),
                provider: "opencode".to_string(),
                profile_id: "old-worker".to_string(),
                label: "Old worker".to_string(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: vec![crate::account_profile::ProviderAccountMaterializationFile {
                relative_path: "data/opencode/credentials.json".to_string(),
                contents_base64: "W3siYWN0aXZlIjp0cnVlLCJpZCI6ImNyZWRfb3BlbmNvZGUiLCJpbnRlZ3JhdGlvbklEIjoib3BlbmNvZGUiLCJ2YWx1ZSI6eyJ0eXBlIjoia2V5Iiwia2V5Ijoiem9tYmllLXRva2VuIn19XQ=="
                    .to_string(),
            }],
            generated_at_ms: 1,
        };
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(&registry_path)
            .expect("old registry should open");
        registry
            .materialize_replica_with_rollback_state("owner-a", &old)
            .expect("old worker profile should materialize");
        registry
            .update_observation(
                "owner-a",
                "opencode",
                "old-worker",
                ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .expect("old auth state should persist");
        registry
            .mark_materialized_replica_validated("owner-a", "opencode", "old-worker")
            .expect("old validation should commit");
        drop(registry);
        let mut document: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&registry_path).unwrap()).unwrap();
        let profile = &mut document["profiles"][0];
        for field in [
            "pending_native_validation",
            "legacy_unpinned_replica",
            "replica_root_identity",
            "replica_previous_default_profile_id",
        ] {
            profile.as_object_mut().unwrap().remove(field);
        }
        std::fs::write(&registry_path, serde_json::to_vec(&document).unwrap()).unwrap();
        let managed_root = root.join("kernel/provider-accounts/owner-a/opencode/old-worker");
        std::fs::rename(&managed_root, root.join("retired-worker-root"))
            .expect("retire original worker root");
        std::fs::create_dir_all(&managed_root).expect("replace root without credentials");

        let mut app = crate::DaemonApp::bootstrap(config).expect("old worker should reopen");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "home-session",
                "home-agent",
                false,
                "owner-a",
            )
            .unwrap();
        let context = RemoteProviderAccountSyncContext {
            home_kernel_id: "home-kernel".to_string(),
            home_session_id: "home-session".to_string(),
            home_agent_id: "home-agent".to_string(),
            execution_lease_id: lease.id,
        };
        let corrected = ProviderAccountMaterialization {
            files: vec![crate::account_profile::ProviderAccountMaterializationFile {
                relative_path: "data/opencode/credentials.json".to_string(),
                contents_base64: "W3siYWN0aXZlIjp0cnVlLCJpZCI6ImNyZWRfb3BlbmNvZGUiLCJpbnRlZ3JhdGlvbklEIjoib3BlbmNvZGUiLCJ2YWx1ZSI6eyJ0eXBlIjoia2V5Iiwia2V5IjoiemVuLXNlY3JldCJ9fV0="
                    .to_string(),
            }],
            ..old
        };
        let profile = RemoteLeaseRuntime::new(&mut app)
            .ensure_remote_provider_account(context, corrected)
            .expect("stale auth state must not bless a replacement directory");
        assert_eq!(profile.auth_state, ProviderAccountAuthState::Authenticated);
        assert_eq!(
            std::fs::read(managed_root.join("data/opencode/credentials.json")).unwrap(),
            br#"[{"active":true,"id":"cred_opencode","integrationID":"opencode","value":{"type":"key","key":"zen-secret"}}]"#
        );
    }
}

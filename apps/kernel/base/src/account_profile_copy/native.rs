// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Native Codex, OpenCode, and Antigravity credentials are checked in an isolated staging profile before publication.
use super::*;

struct CopyStage(PathBuf);

impl Drop for CopyStage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn failed<T>(_: T) -> DaemonError {
    failure("provider_account_copy_verification_failed")
}

/// A receiver without the provider's CLI, or unable to start provider confinement
/// (for example nested Bubblewrap), cannot check the login; report that clearly
/// rather than "The official provider could not check the account".
pub fn cli_missing_or_failed(error: DaemonError) -> DaemonError {
    if matches!(error, DaemonError::ProviderExecutableNotFound { .. }) {
        failure("provider_account_copy_cli_missing")
    } else if crate::provider::state_confinement::is_nested_confinement_error(&error) {
        failure("provider_account_copy_nested_confinement")
    } else if crate::provider::state_confinement::is_confinement_error(&error) {
        failure("provider_account_copy_confinement_unavailable")
    } else {
        failed(error)
    }
}

/// A private profile next to the destination, removed when the check ends.
fn staging_profile(
    root: &Path,
    provider: &str,
) -> Result<(CopyStage, ProviderAccountLocator), DaemonError> {
    let parent = root
        .parent()
        .ok_or_else(|| failure("provider_account_copy_install_failed"))?;
    let stage = parent.join(format!(".account-copy-{:016x}", rand::random::<u64>()));
    crate::private_directory::create(&stage).map_err(failed)?;
    let stage = CopyStage(stage);
    let locator = ProviderAccountLocator::managed(provider, &stage.0).map_err(failed)?;
    create_private_roots(&locator).map_err(failed)?;
    Ok((stage, locator))
}

fn write_staged_files(
    locator: &ProviderAccountLocator,
    files: &NativeCopyFiles,
) -> Result<(), DaemonError> {
    for (relative_path, contents) in files {
        let destination = materialization_destination(locator, relative_path)?;
        atomic_write_private(&destination, contents)?;
    }
    Ok(())
}

fn read_staged_files(
    provider: &str,
    locator: &ProviderAccountLocator,
) -> Result<NativeCopyFiles, DaemonError> {
    let paths = native_login_relative_paths(provider)
        .ok_or_else(|| crate::provider_account_copy::unsupported_provider_copy(provider))?;
    let mut verified = NativeCopyFiles::new();
    for relative_path in paths {
        let source = materialization_destination(locator, relative_path).map_err(failed)?;
        let Some(bytes) =
            read_bounded_regular_file_no_follow(&source, MAX_COPY_CREDENTIAL_BYTES, relative_path)
                .map_err(failed)?
        else {
            continue;
        };
        if *relative_path == paths[0] && bytes.is_empty() {
            return Err(failure("provider_account_copy_rejected"));
        }
        verified.insert((*relative_path).to_string(), zeroize::Zeroizing::new(bytes));
    }
    if !verified.contains_key(paths[0]) {
        return Err(failure("provider_account_copy_rejected"));
    }
    Ok(verified)
}

pub fn verify_codex_copy(
    root: &Path,
    credential: &ProviderAccountCopyCredential,
) -> Result<NativeCopyFiles, DaemonError> {
    let files = decode_native_copy_files("codex", credential)?;
    let (_stage, locator) = staging_profile(root, "codex")?;
    let ProviderAccountLocator::Codex { codex_home } = &locator else {
        unreachable!()
    };
    enforce_codex_file_credentials(codex_home).map_err(failed)?;
    write_staged_files(&locator, &files).map_err(failed)?;
    let executable = crate::provider::resolve_codex_executable().map_err(cli_missing_or_failed)?;
    let mut command = crate::provider::managed_isolated_utility_command(
        executable.display().to_string(),
        vec!["login".into(), "status".into()],
        locator.environment(),
        None,
        "codex:account-copy",
    )
    .map_err(cli_missing_or_failed)?;
    for name in provider_auth_env_vars("codex") {
        command.env_remove(name);
    }
    let output = crate::runtime::bounded_process::capture::capture(
        command,
        std::time::Duration::from_secs(60),
    )
    .map_err(failed)?;
    if !output.status.success() {
        return Err(failure(if output.status.code() == Some(1) {
            "provider_account_copy_rejected"
        } else {
            "provider_account_copy_verification_failed"
        }));
    }
    let verified = read_staged_files("codex", &locator)?;
    if std::str::from_utf8(&verified["auth.json"]).is_err() {
        return Err(failure("provider_account_copy_verification_failed"));
    }
    Ok(verified)
}

pub fn verify_opencode_copy(
    root: &Path,
    credential: &ProviderAccountCopyCredential,
) -> Result<NativeCopyFiles, DaemonError> {
    use crate::local::provider_requests::OpenCodeCopyCheck;
    let files = decode_native_copy_files("opencode", credential)?;
    let (_stage, locator) = staging_profile(root, "opencode")?;
    write_staged_files(&locator, &files).map_err(failed)?;
    crate::local::provider_requests::check_copied_opencode_login(&locator.environment()).map_err(
        |check| match check {
            OpenCodeCopyCheck::CliMissing => failure("provider_account_copy_cli_missing"),
            OpenCodeCopyCheck::NestedConfinement => {
                failure("provider_account_copy_nested_confinement")
            }
            OpenCodeCopyCheck::ConfinementUnavailable => {
                failure("provider_account_copy_confinement_unavailable")
            }
            OpenCodeCopyCheck::Rejected => failure("provider_account_copy_rejected"),
            OpenCodeCopyCheck::Inconclusive => failure("provider_account_copy_verification_failed"),
        },
    )?;
    Ok(files)
}

pub fn verify_antigravity_copy(
    root: &Path,
    credential: &ProviderAccountCopyCredential,
) -> Result<NativeCopyFiles, DaemonError> {
    let files = decode_native_copy_files("antigravity", credential)?;
    let (_stage, locator) = staging_profile(root, "antigravity")?;
    write_staged_files(&locator, &files).map_err(failed)?;
    let stage_env = locator.environment();
    let status =
        crate::provider::antigravity_auth_status("__account_copy_stage__", "__stage__", &stage_env);
    crate::provider::invalidate_antigravity_account_catalog("__account_copy_stage__", "__stage__");
    let status = status.map_err(cli_missing_or_failed)?;
    match status.auth_state.as_str() {
        "authenticated" => read_staged_files("antigravity", &locator),
        "not_configured" | "expired" => Err(failure("provider_account_copy_rejected")),
        _ => Err(failure("provider_account_copy_verification_failed")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code_of(error: DaemonError) -> &'static str {
        match error {
            DaemonError::ProviderAccountCopy { code, .. } => code,
            other => panic!("expected ProviderAccountCopy error, got {other:?}"),
        }
    }

    #[test]
    fn row_2418_confinement_failures_surface_distinct_public_codes_instead_of_verification_failed()
    {
        let nested = DaemonError::LocalTransport {
            operation: "kernel_state_confinement",
            message: "provider confinement could not start: the kernel is already inside Bubblewrap (nested confinement) and cannot create its own mount namespace.".into(),
        };
        let mapped_nested = cli_missing_or_failed(nested);
        assert_eq!(
            code_of(mapped_nested),
            "provider_account_copy_nested_confinement"
        );

        let unavailable = DaemonError::LocalTransport {
            operation: "kernel_state_confinement",
            message:
                "provider confinement could not start: Linux denied Bubblewrap a mount namespace."
                    .into(),
        };
        let mapped_unavailable = cli_missing_or_failed(unavailable);
        assert_eq!(
            code_of(mapped_unavailable),
            "provider_account_copy_confinement_unavailable"
        );

        let missing = DaemonError::ProviderExecutableNotFound {
            adapter_key: "antigravity".into(),
            executable: "agy".into(),
        };
        assert_eq!(
            code_of(cli_missing_or_failed(missing)),
            "provider_account_copy_cli_missing"
        );

        let other = DaemonError::LocalTransport {
            operation: "other",
            message: "network timeout".into(),
        };
        assert_eq!(
            code_of(cli_missing_or_failed(other)),
            "provider_account_copy_verification_failed"
        );
    }
}

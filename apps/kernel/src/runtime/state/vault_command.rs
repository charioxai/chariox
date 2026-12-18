//! MP-08 / MP-09 / MP-10 / MP-11 VAUDIT S2: Vault capture from a command and
//! Vault use as a command's environment or stdin. The kernel moves the value;
//! the model only ever holds an opaque credential_id.
use super::vault_use::{VaultActor, VaultAgentContext, VaultRecheck};
use super::*;
use crate::runtime::kernel_access::error;

mod capture;
mod copy;
mod entry_ref;
mod files;
mod home;
mod mask;
mod privileged;
mod remove;
mod use_env;
mod uses;

pub(in crate::runtime::state) use capture::CaptureClaims;
pub(in crate::runtime::state) use capture::{
    capture_binding_schema, committed as committed_capture, entry_name, not_this_request,
    service_host, Captured,
};
pub(crate) use capture::{capture_command_spec, VAULT_CAPTURE_COMMAND};
pub(in crate::runtime::state) use copy::site_bearer_use;
pub(crate) use copy::{copy_for_use_spec, VAULT_COPY_FOR_USE};
pub(crate) use files::{capture_file_spec, write_file_spec, VAULT_CAPTURE_FILE, VAULT_WRITE_FILE};
pub(crate) use home::HomeVaultCaptureAnswer;
pub(in crate::runtime::state) use mask::{line_masks, mask_bytes};
#[cfg(test)]
pub(in crate::runtime::state) use privileged::sudo_refusal;
pub(crate) use privileged::{privileged_run_spec, PRIVILEGED_RUN};
pub(crate) use remove::{remove_capture_spec, VAULT_REMOVE_CAPTURE};
pub(in crate::runtime::state) use use_env::{
    parse_optional_vault_command_spec, VaultCommandInjection, VaultCommandSpec,
};
pub(crate) use use_env::{use_env_spec, VAULT_USE_ENV};
pub(in crate::runtime::state) use uses::{
    append_extra_target_permissions, entry_with_added_use, entry_with_removed_use,
};
pub(crate) use uses::{
    validate_vault_uses_for_run, vault_uses_command, vault_uses_command_tokens, VAULT_USES,
};

/// Codex gives a chariox tool call 300 s; a command stops well before that.
const DEFAULT_TIMEOUT_SECONDS: u64 = 120;
const MAX_TIMEOUT_SECONDS: u64 = 240;

fn command_timeout(seconds: Option<u64>) -> Result<Duration, DaemonError> {
    match seconds.unwrap_or(DEFAULT_TIMEOUT_SECONDS) {
        seconds @ 1..=MAX_TIMEOUT_SECONDS => Ok(Duration::from_secs(seconds)),
        _ => Err(error(format!(
            "timeout_seconds must be 1-{MAX_TIMEOUT_SECONDS}"
        ))),
    }
}

pub(in crate::runtime::state) fn validate_capture_binding(
    run: &crate::provider::RuntimeProviderRun,
    binding: &crate::config::VaultUseBinding,
) -> Result<(), DaemonError> {
    use crate::config::VaultUseTarget;
    binding.validate()?;
    match &binding.target {
        VaultUseTarget::CommandEnvironment { .. } | VaultUseTarget::CommandStdin { .. } => {}
        VaultUseTarget::File { path }
            if files::new_workspace_file(run, path)?.to_str() == Some(path.as_str()) => {}
        _ => {
            return Err(error(
                "capture use_binding must name a command environment, stdin or canonical workspace file destination",
            ));
        }
    }
    for extra in &binding.extra_targets {
        if let VaultUseTarget::File { path } = extra {
            if files::new_workspace_file(run, path)?.to_str() != Some(path.as_str()) {
                return Err(error(
                    "capture file target must be a canonical absolute path inside your workspace",
                ));
            }
        }
    }
    Ok(())
}

impl KernelRuntimeState {
    pub(in crate::runtime::state) fn recheck_vault_command_context(
        &self,
        context: &VaultAgentContext,
    ) -> Result<(), DaemonError> {
        self.recheck_vault_command_context_for(context, "this command")
    }

    pub(in crate::runtime::state) fn recheck_privileged_command_context(
        &self,
        context: &VaultAgentContext,
    ) -> Result<(), DaemonError> {
        self.recheck_vault_command_context_for(context, "a privileged command")
    }

    fn recheck_vault_command_context_for(
        &self,
        context: &VaultAgentContext,
        action: &str,
    ) -> Result<(), DaemonError> {
        self.recheck_vault_agent(context)?;
        self.command_execution_run(context.run.id(), action)?;
        Ok(())
    }
}

/// Runs the command off the async runtime; it may take minutes.
async fn run_command(
    state: &KernelRuntimeState,
    context: Option<VaultAgentContext>,
    command: super::agent_process_watch::KernelCommand,
) -> Result<super::agent_process_watch::KernelCommandOutput, DaemonError> {
    let state = state.clone();
    tokio::task::spawn_blocking(move || {
        let privileged = matches!(
            command.launch,
            super::agent_process_watch::KernelLaunch::Privileged { .. }
        );
        if let Some(context) = &context {
            if privileged {
                state.recheck_privileged_command_context(context)?;
            } else {
                state.recheck_vault_command_context(context)?;
            }
        }
        state.run_kernel_command(context.as_ref(), command)
    })
    .await
    .map_err(|_| error("the command runner stopped unexpectedly"))?
}

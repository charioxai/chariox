// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::result::meta_command_error;
use super::*;

pub(super) fn account_copy_request(tokens: &[String]) -> Result<LocalDaemonRequest, DaemonError> {
    let usage = "provider accounts list [provider] | provider accounts rename <provider> <profile> <new-name> [--everywhere|--this-machine] | provider accounts mode <profile> <standard|interactive> [--everywhere|--this-machine] | provider accounts set-default <provider> <profile> | provider accounts use-on <provider> <profile> <machine-or-kernel> [--replace] | provider accounts remove <provider> <profile> | provider accounts copy-offers | provider accounts <copy-from|copy-to> <provider> <profile> <kernel-id> <key-thumbprint> <operation-id> [--replace]";
    match tokens {
        [_, accounts, verb] if accounts == "accounts" && verb == "list" => {
            Ok(LocalDaemonRequest::ListProviderAccountProfiles(
                crate::local::ListProviderAccountProfilesRequest { provider: None },
            ))
        }
        [_, accounts, verb, provider] if accounts == "accounts" && verb == "list" => {
            Ok(LocalDaemonRequest::ListProviderAccountProfiles(
                crate::local::ListProviderAccountProfilesRequest {
                    provider: Some(provider.clone()),
                },
            ))
        }
        [_, accounts, verb, provider, profile, label, rest @ ..]
            if accounts == "accounts" && verb == "rename" =>
        {
            let everywhere = match rest {
                [] => true,
                [flag] if flag == "--everywhere" => true,
                [flag] if matches!(flag.as_str(), "--this-machine" | "--local-only") => false,
                _ => return Err(meta_command_error(usage)),
            };
            Ok(LocalDaemonRequest::RenameProviderAccountProfile(
                crate::local::api::RenameProviderAccountProfileRequest {
                    provider: provider.clone(),
                    account_profile: profile.clone(),
                    label: label.clone(),
                    everywhere,
                },
            ))
        }
        [_, accounts, verb, profile, mode, rest @ ..]
            if accounts == "accounts" && verb == "mode" =>
        {
            let everywhere = match rest {
                [] => true,
                [flag] if flag == "--everywhere" => true,
                [flag] if matches!(flag.as_str(), "--this-machine" | "--local-only") => false,
                _ => return Err(meta_command_error(usage)),
            };
            let claude_mode = crate::account_profile::ClaudeAccountMode::parse(mode)?;
            Ok(LocalDaemonRequest::SetProviderAccountClaudeMode(
                crate::local::api::SetProviderAccountClaudeModeRequest {
                    provider: "claude".to_string(),
                    account_profile: profile.clone(),
                    claude_mode,
                    everywhere,
                },
            ))
        }
        [_, accounts, verb, provider, profile]
            if accounts == "accounts" && matches!(verb.as_str(), "set-default" | "default") =>
        {
            Ok(LocalDaemonRequest::SetDefaultProviderAccountProfile(
                crate::local::api::SetDefaultProviderAccountProfileRequest {
                    provider: provider.clone(),
                    account_profile: profile.clone(),
                },
            ))
        }
        [_, accounts, verb, provider, profile] if accounts == "accounts" && verb == "remove" => {
            Ok(LocalDaemonRequest::RemoveProviderAccountProfile(
                crate::local::api::RemoveProviderAccountProfileRequest {
                    provider: provider.clone(),
                    account_profile: profile.clone(),
                },
            ))
        }
        [_, accounts, verb] if accounts == "accounts" && verb == "copy-offers" => {
            Ok(LocalDaemonRequest::ListProviderAccountCopyOffers(
                crate::local::ListProviderAccountCopyOffersRequest {},
            ))
        }
        [_, accounts, verb, provider, profile, kernel, key, operation, rest @ ..]
            if accounts == "accounts"
                && matches!(verb.as_str(), "copy-from" | "copy-to")
                && (rest.is_empty() || rest == ["--replace"]) =>
        {
            if verb == "copy-from" {
                Ok(LocalDaemonRequest::CopyProviderAccountFromKernel(
                    crate::local::CopyProviderAccountFromKernelRequest {
                        provider: provider.clone(),
                        account_profile: profile.clone(),
                        source_kernel_id: kernel.clone(),
                        source_key_thumbprint: key.clone(),
                        operation_id: operation.clone(),
                        replace: !rest.is_empty(),
                    },
                ))
            } else {
                Ok(LocalDaemonRequest::CopyProviderAccountToKernel(
                    crate::local::CopyProviderAccountToKernelRequest {
                        provider: provider.clone(),
                        account_profile: profile.clone(),
                        target_kernel_id: kernel.clone(),
                        target_key_thumbprint: key.clone(),
                        operation_id: operation.clone(),
                        replace: !rest.is_empty(),
                    },
                ))
            }
        }
        _ => Err(meta_command_error(usage)),
    }
}

impl CommandRouter {
    pub(super) async fn account_copy_targets_command(
        &self,
        session: &crate::session::RuntimeSession,
        caller: &crate::agent::AgentInstance,
        command: &str,
        tokens: &[String],
    ) -> Option<RuntimeToolResult> {
        if matches!(tokens, [provider, accounts, verb] if provider == "provider" && accounts == "accounts" && verb == "copy-targets")
        {
            let result = async {
                if self.runtime_state.drives_as_room_guest(session, caller)
                    || !self.runtime_state.acts_for_kernel_owner(caller.owner_user_id()) {
                    return Err(crate::runtime::room_tool_admission::denied("Use an agent with the owner's kernel access to copy accounts"));
                }
                let config = self.runtime_state.config_snapshot().await;
                let peers = crate::managed_context::owner_authority::account_copy_peers(&config).await?;
                Ok(serde_json::json!({"type": "ProviderAccountCopyTargets", "targets": peers.into_iter().map(|entry|
                    serde_json::json!({"kernel_id":entry.target.kernel_id,"machine_id":entry.target.machine_id,"label":entry.label,"key_thumbprint":entry.target.key_thumbprint})
                ).collect::<Vec<_>>()}))
            }.await;
            return Some(match result {
                Ok(response) => RuntimeToolResult {
                    ok: true,
                    payload: serde_json::json!({"command":command,"response":response}),
                },
                Err(error) => super::result::meta_command_failure_result(command, error),
            });
        }
        if let [provider_kw, accounts, verb, provider, profile, target_machine, rest @ ..] = tokens
        {
            if provider_kw == "provider"
                && accounts == "accounts"
                && verb == "use-on"
                && (rest.is_empty() || rest == ["--replace"])
            {
                let replace = !rest.is_empty();
                let result = async {
                    if self.runtime_state.drives_as_room_guest(session, caller)
                        || !self.runtime_state.acts_for_kernel_owner(caller.owner_user_id())
                    {
                        return Err(crate::runtime::room_tool_admission::denied(
                            "Use an agent with the owner's kernel access to manage provider accounts",
                        ));
                    }
                    let config = self.runtime_state.config_snapshot().await;
                    let peers =
                        crate::managed_context::owner_authority::account_copy_peers(&config)
                            .await?;
                    let target_lower = target_machine.trim().to_ascii_lowercase();
                    let matched: Vec<_> = peers
                        .into_iter()
                        .filter(|entry| {
                            entry.target.kernel_id == *target_machine
                                || entry.target.machine_id == *target_machine
                                || entry
                                    .label
                                    .as_deref()
                                    .is_some_and(|l| l.trim().to_ascii_lowercase() == target_lower)
                        })
                        .collect();
                    let target = match matched.as_slice() {
                        [only] => only.clone(),
                        [] => {
                            return Err(meta_command_error(format!(
                                "no connected machine matched `{target_machine}`"
                            )))
                        }
                        _ => {
                            return Err(meta_command_error(format!(
                                "multiple machines matched `{target_machine}`; pass the exact kernel ID"
                            )))
                        }
                    };
                    let operation_id = format!("use-on-{}", uuid::Uuid::new_v4());
                    let outcome = self
                        .runtime_state
                        .begin_provider_account_copy_to_kernel(
                            caller.owner_user_id(),
                            crate::local::CopyProviderAccountToKernelRequest {
                                provider: provider.clone(),
                                account_profile: profile.clone(),
                                operation_id,
                                target_kernel_id: target.target.kernel_id,
                                target_key_thumbprint: target.target.key_thumbprint,
                                replace,
                            },
                        )
                        .await?;
                    Ok(match outcome {
                        crate::provider_account_copy::ProviderAccountCopyOutcome::Installed(
                            receipt,
                        ) => serde_json::json!({
                            "type": "ProviderAccountReadyOnMachine",
                            "receipt": receipt,
                        }),
                        crate::provider_account_copy::ProviderAccountCopyOutcome::Waiting(wait) => {
                            serde_json::json!({
                                "type": "ProviderAccountWaitingForVaultUnlock",
                                "wait": wait,
                            })
                        }
                    })
                }
                .await;
                return Some(match result {
                    Ok(response) => RuntimeToolResult {
                        ok: true,
                        payload: serde_json::json!({"command":command,"response":response}),
                    },
                    Err(error) => super::result::meta_command_failure_result(command, error),
                });
            }
        }
        None
    }
}

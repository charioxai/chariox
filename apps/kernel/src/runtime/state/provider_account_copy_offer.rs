//! Recipient admission and consent for independent account copies.
use super::*;
use crate::local::CopyProviderAccountFromKernelRequest;
use crate::provider_account_copy::{
    failure, ProviderAccountCopyBinding, ProviderAccountCopyOffer, ProviderAccountCopyOutcome,
    ProviderAccountCopyReceipt, PROVIDER_ACCOUNT_COPY_PULL_CAPABILITY,
};
use crate::runtime::command::{command_caller_user_id, KernelCommand};
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle};
use sha2::{Digest, Sha256};

struct CopyConsent {
    state: KernelRuntimeState,
    id: String,
}
impl Drop for CopyConsent {
    fn drop(&mut self) {
        let _ = self.state.owned.timeout_runtime_interaction("", &self.id);
    }
}

fn enrolled_owner(
    config: &crate::config::DaemonConfig,
    caller: &str,
) -> Result<String, DaemonError> {
    let enrollment = config
        .cloud_relay
        .as_ref()
        .ok_or_else(|| failure("provider_account_copy_unauthorized"))?;
    if ![
        crate::session::DEFAULT_LOCAL_USER_ID,
        enrollment.user_id.as_str(),
    ]
    .contains(&caller)
        || enrollment.user_id.is_empty()
        || enrollment.realm_id.is_empty()
        || enrollment.machine_id.as_deref() != Some(config.host_machine_id.as_str())
        || !super::provider_account_copy::receiver_enrolled(
            enrollment,
            &config.daemon_id,
            &crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key),
        )
    {
        return Err(failure("provider_account_copy_unauthorized"));
    }
    Ok(enrollment.user_id.clone())
}

impl KernelRuntimeState {
    pub(crate) async fn list_provider_account_copy_offers(
        &self,
        caller: &str,
    ) -> Result<Vec<ProviderAccountCopyOffer>, DaemonError> {
        let mut offers = self.discover_provider_account_copy_offers(caller).await?;
        let owner = self.provider_account_authority_owner_user_id(caller);
        let installed = self
            .provider_account_profile_registry()
            .list(&owner, None)?
            .into_iter()
            .map(|profile| profile.profile_id)
            .collect::<std::collections::BTreeSet<_>>();
        offers.retain(|offer| {
            !installed.contains(&crate::provider_account_copy::copy_profile_id(
                &offer.source_kernel_id,
                &offer.source_key_thumbprint,
                &offer.provider,
                &offer.account_profile,
                &offer.target_kernel_id,
            ))
        });
        Ok(offers)
    }

    async fn discover_provider_account_copy_offers(
        &self,
        caller: &str,
    ) -> Result<Vec<ProviderAccountCopyOffer>, DaemonError> {
        let config = self.config_snapshot().await;
        if caller != crate::session::DEFAULT_LOCAL_USER_ID
            && config
                .cloud_relay
                .as_ref()
                .is_none_or(|profile| profile.user_id != caller)
        {
            return Err(failure("provider_account_copy_unauthorized"));
        }
        let owner = self.provider_account_authority_owner_user_id(caller);
        let own_key =
            crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
        let mut offers = self
            .provider_account_profile_registry()
            .list(&owner, None)?
            .into_iter()
            .filter(|profile| {
                profile.auth_state
                    == crate::account_profile::ProviderAccountAuthState::Authenticated
                    && crate::provider_account_copy::provider_supports_account_copy(
                        &profile.provider,
                    )
            })
            .map(|profile| ProviderAccountCopyOffer {
                source_kernel_id: config.daemon_id.clone(),
                source_machine_id: config.host_machine_id.clone(),
                source_label: config
                    .machine_name()
                    .unwrap_or_else(|| config.host_machine_id.clone()),
                source_key_thumbprint: own_key.clone(),
                target_kernel_id: config.daemon_id.clone(),
                provider: profile.provider,
                account_profile: profile.profile_id,
                label: profile.label,
            })
            .collect::<Vec<_>>();
        if config.cloud_relay.is_none() || !self.owned.relay_state.read().await.connected() {
            return Ok(offers);
        }
        enrolled_owner(&config, caller)?;
        let peers = crate::managed_context::owner_authority::account_copy_peers(&config).await?;
        if let Some(self_label) = peers
            .iter()
            .find(|entry| entry.target.kernel_id == config.daemon_id)
            .and_then(|entry| non_empty_trimmed(entry.label.as_deref()))
        {
            for offer in &mut offers {
                if offer.source_kernel_id == config.daemon_id {
                    offer.source_label = self_label.clone();
                }
            }
        }
        let discovery = crate::transport::relay_discovery::metadata_discovery_config(&config)
            .await
            .map_err(|_| failure("provider_account_copy_unavailable"))?;
        let machines = crate::transport::relay_discovery::list_live_machines(&discovery)
            .await
            .map_err(|_| failure("provider_account_copy_unavailable"))?;
        for machine in machines {
            if !peers.iter().any(|entry| {
                entry.target.machine_id == machine.machine_id
                    && entry.target.kernel_id != config.daemon_id
            }) {
                continue;
            }
            let kernels = crate::transport::relay_discovery::list_live_kernels_for_machine(
                &discovery,
                &machine.machine_id,
            )
            .await
            .map_err(|_| failure("provider_account_copy_unavailable"))?;
            for kernel in kernels {
                let Some(entry) = peers.iter().find(|entry| {
                    let peer = &entry.target;
                    peer.kernel_id == kernel.kernel_id
                        && peer.relay_public_key == kernel.public_key
                        && peer.relay_realm_id
                            == config.cloud_relay.as_ref().expect("enrolled").realm_id
                        && peer.key_thumbprint
                            == crate::runtime::terminal_pairings::public_key_thumbprint(
                                &kernel.public_key,
                            )
                }) else {
                    continue;
                };
                if kernel.kernel_id == config.daemon_id
                    || !kernel
                        .capabilities
                        .iter()
                        .any(|c| c == PROVIDER_ACCOUNT_COPY_PULL_CAPABILITY)
                {
                    continue;
                }
                for profile in kernel.provider_accounts {
                    let Some(account_profile) = profile
                        .account_id
                        .filter(|id| crate::provider_account_copy::valid_id(id))
                    else {
                        continue;
                    };
                    if crate::provider::provider_descriptor(&profile.provider).is_none()
                        || !crate::provider_account_copy::provider_supports_account_copy(
                            &profile.provider,
                        )
                        || profile.state != "authenticated"
                        || !profile.copyable
                        || !crate::provider_account_copy::kernel_handles_copy_of(
                            &profile.provider,
                            &kernel.capabilities,
                        )
                    {
                        continue;
                    }
                    offers.push(ProviderAccountCopyOffer {
                        source_kernel_id: kernel.kernel_id.clone(),
                        source_machine_id: kernel.machine_id.clone(),
                        source_label: resolve_offer_source_label(
                            entry.label.as_deref(),
                            kernel.kernel_alias.as_deref(),
                            kernel.machine_alias.as_deref(),
                            &kernel.kernel_id,
                        ),
                        source_key_thumbprint: entry.target.key_thumbprint.clone(),
                        target_kernel_id: config.daemon_id.clone(),
                        provider: profile.provider,
                        label: profile.alias.unwrap_or_else(|| account_profile.clone()),
                        account_profile,
                    });
                }
            }
        }
        disambiguate_duplicate_offer_labels(&mut offers);
        offers.sort_by(|a, b| {
            (
                &a.source_label,
                &a.label,
                &a.source_kernel_id,
                &a.account_profile,
            )
                .cmp(&(
                    &b.source_label,
                    &b.label,
                    &b.source_kernel_id,
                    &b.account_profile,
                ))
        });
        Ok(offers)
    }

    /// The owner's own client (`command.is_terminal_caller()`) asked for this
    /// copy by choosing the offer, so that choice is the consent. Any other
    /// caller (an agent, a leased or remote run, a Metaagent) still needs the
    /// kernel decision. The source kernel's release rules do not depend on it.
    pub(crate) async fn copy_provider_account_from_kernel(
        &self,
        command: &KernelCommand,
        request: CopyProviderAccountFromKernelRequest,
    ) -> Result<ProviderAccountCopyOutcome, DaemonError> {
        let caller = &command_caller_user_id(command);
        let config = self.config_snapshot().await;
        if request.source_kernel_id == config.daemon_id {
            let own_key =
                crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
            if request.source_key_thumbprint != own_key {
                return Err(failure("provider_account_copy_unauthorized"));
            }
            return self
                .begin_provider_account_copy_to_kernel(
                    caller,
                    crate::local::CopyProviderAccountToKernelRequest {
                        provider: request.provider,
                        account_profile: request.account_profile,
                        operation_id: request.operation_id,
                        target_kernel_id: config.daemon_id,
                        target_key_thumbprint: own_key,
                        replace: request.replace,
                    },
                )
                .await;
        }
        let owner = enrolled_owner(&config, caller)?;
        let binding = ProviderAccountCopyBinding {
            operation_id: request.operation_id,
            provider: request.provider,
            source_profile_id: request.account_profile,
            source_kernel_id: request.source_kernel_id,
            source_key_thumbprint: request.source_key_thumbprint,
            target_kernel_id: config.daemon_id.clone(),
            target_key_thumbprint: crate::runtime::terminal_pairings::public_key_thumbprint(
                &config.relay_public_key,
            ),
            replace: request.replace,
        };
        binding.validate()?;
        let offer = self
            .discover_provider_account_copy_offers(caller)
            .await?
            .into_iter()
            .find(|offer| {
                offer.source_kernel_id == binding.source_kernel_id
                    && offer.source_key_thumbprint == binding.source_key_thumbprint
                    && offer.provider == binding.provider
                    && offer.account_profile == binding.source_profile_id
            })
            .ok_or_else(|| failure("provider_account_copy_profile"))?;
        if !command.is_terminal_caller() {
            self.await_copy_consent(&owner, &binding, &offer).await?;
        }
        let current = self.config_snapshot().await;
        if enrolled_owner(&current, caller)? != owner
            || current.daemon_id != config.daemon_id
            || current.relay_public_key != config.relay_public_key
            || current.cloud_relay.as_ref().map(|p| &p.realm_id)
                != config.cloud_relay.as_ref().map(|p| &p.realm_id)
        {
            return Err(failure("provider_account_copy_unauthorized"));
        }
        let discovery = crate::transport::relay_discovery::metadata_discovery_config(&current)
            .await
            .map_err(|_| failure("provider_account_copy_unavailable"))?;
        let source = crate::transport::relay_discovery::get_live_kernel(
            &discovery,
            &binding.source_kernel_id,
        )
        .await
        .map_err(|_| failure("provider_account_copy_unavailable"))?;
        if crate::runtime::terminal_pairings::public_key_thumbprint(&source.public_key)
            != binding.source_key_thumbprint
        {
            return Err(failure("provider_account_copy_unauthorized"));
        }
        let response = crate::transport::relay_client::send_peer_request_to_known_kernel_via_relay_with_timeout(
            &current, &self.owned.relay_state,
            ClientTarget { daemon_id: Some(source.kernel_id), daemon_alias: None }, &source.public_key,
            RelayPeerRequest::RequestProviderAccountCopy { request: crate::local::CopyProviderAccountToKernelRequest {
                provider: binding.provider.clone(), account_profile: binding.source_profile_id.clone(),
                operation_id: binding.operation_id.clone(), target_kernel_id: binding.target_kernel_id.clone(),
                target_key_thumbprint: binding.target_key_thumbprint.clone(), replace: binding.replace,
            }}, Duration::from_secs(140),
        ).await.map_err(|error| {
            crate::provider_account_copy::peer_request_failure(
                &error,
                None,
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            )
        })?;
        match response {
            RelayPeerResponse::ProviderAccountCopyInstalled { receipt }
                if receipt == ProviderAccountCopyReceipt::installed(&binding) =>
            {
                Ok(ProviderAccountCopyOutcome::Installed(receipt))
            }
            RelayPeerResponse::ProviderAccountCopyWaiting { wait } if wait.matches(&binding) => {
                Ok(ProviderAccountCopyOutcome::Waiting(wait))
            }
            RelayPeerResponse::ProviderAccountCopyFailed { code } => {
                Err(pull_source_failure(&code))
            }
            _ => Err(failure("provider_account_copy_unsupported")),
        }
    }

    async fn await_copy_consent(
        &self,
        owner: &str,
        binding: &ProviderAccountCopyBinding,
        offer: &ProviderAccountCopyOffer,
    ) -> Result<(), DaemonError> {
        let id = format!(
            "provider-account-copy:{:x}",
            Sha256::digest(serde_json::to_vec(&binding).map_err(|_| failure("invalid_request"))?)
        );
        let interaction = RuntimeInteraction::for_kernel_operation(
            &id,
            &id,
            "Copy login to this machine",
            format!(
                "Copy {} from {} to this machine? Each machine keeps an independent login.{}",
                offer.label,
                offer.source_label,
                if binding.replace {
                    " This replaces the previously copied login."
                } else {
                    ""
                }
            ),
            vec![
                RuntimeInteractionChoice::new(
                    "copy",
                    "Copy login to this machine",
                    "copy",
                    Some(RuntimeInteractionChoiceStyle::Primary),
                ),
                RuntimeInteractionChoice::new(
                    "cancel",
                    "Cancel",
                    "cancel",
                    Some(RuntimeInteractionChoiceStyle::Secondary),
                ),
            ],
        );
        let receiver = self
            .create_kernel_operation_interaction(
                crate::runtime::state::InteractionSurface::named("provider_account_copy"),
                "",
                owner,
                interaction,
            )
            .await?;
        let _consent = CopyConsent {
            state: self.clone(),
            id,
        };
        if !matches!(tokio::time::timeout(Duration::from_secs(300), receiver).await,
            Ok(Ok(answer)) if answer.status == "answered" && answer.choice_id.as_deref() == Some("copy"))
        {
            return Err(failure("provider_account_copy_cancelled"));
        }
        Ok(())
    }

    pub(crate) async fn send_requested_provider_account_copy(
        &self,
        target_kernel: &str,
        target_key: &str,
        identity: &chariox_relay::protocol::RelayCallerIdentity,
        request: crate::local::CopyProviderAccountToKernelRequest,
    ) -> Result<ProviderAccountCopyOutcome, DaemonError> {
        let config = self.config_snapshot().await;
        let profile = config
            .cloud_relay
            .as_ref()
            .ok_or_else(|| failure("provider_account_copy_unauthorized"))?;
        if !matches!(
            identity.subject_kind,
            chariox_relay::auth::RelaySubjectKind::Kernel
                | chariox_relay::auth::RelaySubjectKind::Machine
        ) || (identity.subject_kind == chariox_relay::auth::RelaySubjectKind::Kernel
            && chariox_relay::protocol::canonical_peer_daemon_id(&identity.subject)
                != Some(target_kernel))
            || identity.user_id.as_deref() != Some(profile.user_id.as_str())
            || identity.realm_id != profile.realm_id
            || request.target_kernel_id != target_kernel
            || request.target_key_thumbprint
                != crate::runtime::terminal_pairings::public_key_thumbprint(target_key)
        {
            return Err(failure("provider_account_copy_unauthorized"));
        }
        self.begin_provider_account_copy_to_kernel(&profile.user_id, request)
            .await
    }
}

/// Translate a failure code reported by the source kernel during a pull copy
/// (`CopyProviderAccountFromKernel`). When the source reports
/// `PEER_RESPONSE_UNREADABLE`, the source is the older kernel that could not
/// decode this kernel's newer reply, so advise updating the source kernel.
fn non_empty_trimmed(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Row 1003: prefer Cloud's full disambiguated peer label (e.g. `ns3042610-2`, `ns3042610 (A7F2)`)
/// over the raw OS hostname carried on relay presence so multiple kernels on one host stay distinct.
fn resolve_offer_source_label(
    peer_label: Option<&str>,
    kernel_alias: Option<&str>,
    machine_alias: Option<&str>,
    fallback: &str,
) -> String {
    non_empty_trimmed(peer_label)
        .or_else(|| non_empty_trimmed(kernel_alias))
        .or_else(|| non_empty_trimmed(machine_alias))
        .unwrap_or_else(|| fallback.to_string())
}

/// Fallback safety net when two distinct `source_kernel_id`s still resolve to the exact same
/// `source_label` (e.g. when a directory omits `label`): append the shortest distinct uppercase
/// alphanumeric tail of each colliding kernel id (at least 4 chars). Multiple profiles from the
/// same kernel keep their unsuffixed label.
fn disambiguate_duplicate_offer_labels(offers: &mut [ProviderAccountCopyOffer]) {
    let mut kernels_by_label: std::collections::BTreeMap<
        String,
        std::collections::BTreeSet<String>,
    > = std::collections::BTreeMap::new();
    for offer in offers.iter() {
        kernels_by_label
            .entry(offer.source_label.clone())
            .or_default()
            .insert(offer.source_kernel_id.clone());
    }
    let mut suffixes: std::collections::BTreeMap<(String, String), String> =
        std::collections::BTreeMap::new();
    for (label, kernel_ids) in kernels_by_label {
        if kernel_ids.len() < 2 {
            continue;
        }
        let ids: Vec<String> = kernel_ids.into_iter().collect();
        let tails: Vec<(String, String)> = ids
            .iter()
            .map(|id| {
                let digits: String = id
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .map(|c| c.to_ascii_uppercase())
                    .collect();
                (
                    id.clone(),
                    if digits.is_empty() {
                        id.clone()
                    } else {
                        digits
                    },
                )
            })
            .collect();
        let max_len = tails.iter().map(|(_, d)| d.len()).max().unwrap_or(0);
        let mut chosen = None;
        for len in 4..=max_len.max(4) {
            let candidates: Vec<String> = tails
                .iter()
                .map(|(_, d)| {
                    let start = d.len().saturating_sub(len);
                    d[start..].to_string()
                })
                .collect();
            let unique: std::collections::BTreeSet<&str> =
                candidates.iter().map(String::as_str).collect();
            if unique.len() == candidates.len() {
                chosen = Some(candidates);
                break;
            }
        }
        let final_suffixes = chosen.unwrap_or_else(|| ids.clone());
        for (id, suffix) in ids.into_iter().zip(final_suffixes) {
            suffixes.insert((label.clone(), id), suffix);
        }
    }
    for offer in offers.iter_mut() {
        if let Some(suffix) =
            suffixes.get(&(offer.source_label.clone(), offer.source_kernel_id.clone()))
        {
            offer.source_label = format!("{} ({suffix})", offer.source_label);
        }
    }
}

pub(super) fn pull_source_failure(code: &str) -> DaemonError {
    if code == crate::provider_account_copy::PEER_RESPONSE_UNREADABLE {
        return crate::provider_account_copy::failure_with_message(
            "provider_account_copy_unsupported",
            "The source kernel runs an older Chariox release and could not decode this kernel's reply; update the source kernel before retrying.",
        );
    }
    copy_peer_failure(code)
}

pub(super) fn copy_peer_failure(code: &str) -> DaemonError {
    // Accept only the existing constant public error vocabulary, never peer text.
    match code {
        "provider_account_copy_unauthorized" => failure("provider_account_copy_unauthorized"),
        "provider_account_copy_cancelled" => failure("provider_account_copy_cancelled"),
        "provider_account_copy_profile" => failure("provider_account_copy_profile"),
        "provider_account_copy_vault_locked" => failure("provider_account_copy_vault_locked"),
        "provider_account_copy_target_vault_locked" => {
            failure("provider_account_copy_target_vault_locked")
        }
        "provider_account_copy_vault_unreadable" => {
            failure("provider_account_copy_vault_unreadable")
        }
        "provider_account_copy_target_vault_unreadable" => {
            failure("provider_account_copy_target_vault_unreadable")
        }
        "provider_account_copy_credential_unreadable" => {
            failure("provider_account_copy_credential_unreadable")
        }
        "provider_account_copy_target_credential_unreadable" => {
            failure("provider_account_copy_target_credential_unreadable")
        }
        "provider_account_copy_cli_missing" => failure("provider_account_copy_cli_missing"),
        "provider_account_copy_replace_differs" => failure("provider_account_copy_replace_differs"),
        "provider_account_copy_credential_too_large" => {
            failure("provider_account_copy_credential_too_large")
        }
        "provider_account_copy_unsupported" => failure("provider_account_copy_unsupported"),
        crate::provider_account_copy::PEER_RESPONSE_UNREADABLE => {
            failure(crate::provider_account_copy::PEER_RESPONSE_UNREADABLE)
        }
        "provider_account_copy_provider_unsupported" => {
            failure("provider_account_copy_provider_unsupported")
        }

        "provider_account_copy_conflict" => failure("provider_account_copy_conflict"),
        "provider_account_copy_rejected" => failure("provider_account_copy_rejected"),
        "provider_account_copy_verification_failed" => {
            failure("provider_account_copy_verification_failed")
        }
        "provider_account_copy_unavailable" => failure("provider_account_copy_unavailable"),
        _ => failure("provider_account_copy_install_failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The recipient side admits the same enrollments the install side does: a kernel
    /// enrolled by its owner and a machine enrolled with its machine credential alone.
    #[test]
    fn the_recipient_admits_a_machine_enrolled_with_its_machine_credential_alone() {
        let mut config = crate::config::DaemonConfig::for_tests();
        let thumbprint =
            crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
        let machine_only = crate::config::PersistedCloudRelayProfile {
            user_id: "owner".into(),
            realm_id: "realm".into(),
            machine_id: Some(config.host_machine_id.clone()),
            machine_credential: Some("machine-credential".into()),
            ..Default::default()
        };
        config.cloud_relay = Some(machine_only.clone());
        assert_eq!(enrolled_owner(&config, "owner").unwrap(), "owner");

        let mut by_kernel = machine_only.clone();
        by_kernel.machine_credential = None;
        by_kernel.kernel_credential = Some("kernel-credential".into());
        by_kernel.kernel_id = Some(config.daemon_id.clone());
        by_kernel.kernel_public_key_thumbprint = Some(thumbprint);
        config.cloud_relay = Some(by_kernel.clone());
        assert_eq!(enrolled_owner(&config, "owner").unwrap(), "owner");

        // A half-enrolled kernel, another machine and another caller stay refused.
        let mut half = by_kernel;
        half.kernel_credential = None;
        config.cloud_relay = Some(half);
        assert!(enrolled_owner(&config, "owner").is_err());
        let mut elsewhere = machine_only;
        elsewhere.machine_id = Some("another-machine".into());
        config.cloud_relay = Some(elsewhere);
        assert!(enrolled_owner(&config, "owner").is_err());
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: "owner".into(),
            realm_id: "realm".into(),
            machine_id: Some(config.host_machine_id.clone()),
            machine_credential: Some("machine-credential".into()),
            ..Default::default()
        });
        assert!(enrolled_owner(&config, "somebody-else").is_err());
    }

    #[test]
    fn pull_source_failure_advises_updating_source_when_source_reports_peer_newer() {
        let pulled = pull_source_failure(crate::provider_account_copy::PEER_RESPONSE_UNREADABLE);
        match pulled {
            DaemonError::ProviderAccountCopy {
                code,
                message,
                retryable,
            } => {
                assert_eq!(code, "provider_account_copy_unsupported");
                assert!(!retryable);
                assert!(
                    message.contains("source kernel")
                        && message.contains("older Chariox release")
                        && message.contains("update the source kernel")
                        && !message.contains("update this kernel"),
                    "unexpected pull-source refusal message: {message}"
                );
            }
            other => panic!("unexpected error: {other:?}"),
        }

        // Stored source wait progress still uses copy_peer_failure unchanged.
        let stored = copy_peer_failure(crate::provider_account_copy::PEER_RESPONSE_UNREADABLE);
        match stored {
            DaemonError::ProviderAccountCopy {
                code,
                message,
                retryable,
            } => {
                assert_eq!(code, crate::provider_account_copy::PEER_RESPONSE_UNREADABLE);
                assert!(!retryable);
                assert!(message.contains("update this kernel"), "{message}");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    fn test_offer(kernel_id: &str, source_label: &str, profile: &str) -> ProviderAccountCopyOffer {
        ProviderAccountCopyOffer {
            source_kernel_id: kernel_id.into(),
            source_machine_id: "machine-b3".into(),
            source_label: source_label.into(),
            source_key_thumbprint: "a".repeat(64),
            target_kernel_id: "kernel-target".into(),
            provider: "antigravity".into(),
            account_profile: profile.into(),
            label: profile.into(),
        }
    }

    #[test]
    fn resolve_offer_source_label_prefers_full_cloud_peer_label_and_falls_back_cleanly() {
        assert_eq!(
            resolve_offer_source_label(
                Some("ns3042610-2"),
                Some("ns3042610"),
                Some("ns3042610"),
                "kernel-abc",
            ),
            "ns3042610-2"
        );
        assert_eq!(
            resolve_offer_source_label(
                Some("  ns3042610 (A7F2)  "),
                Some("ns3042610"),
                None,
                "kernel-abc",
            ),
            "ns3042610 (A7F2)"
        );
        assert_eq!(
            resolve_offer_source_label(Some("   "), Some("ns3042610"), None, "kernel-abc"),
            "ns3042610"
        );
        assert_eq!(
            resolve_offer_source_label(None, Some(" "), Some("studio"), "kernel-abc"),
            "studio"
        );
        assert_eq!(
            resolve_offer_source_label(None, None, None, "kernel-abc"),
            "kernel-abc"
        );
    }

    #[test]
    fn disambiguate_duplicate_offer_labels_distinguishes_only_colliding_kernels() {
        // Distinct Cloud labels stay untouched, including multiple profiles on the same kernel.
        let mut distinct = vec![
            test_offer("kernel-1111aaaa", "ns3042610-2", "antigravity-1"),
            test_offer("kernel-1111aaaa", "ns3042610-2", "claude-1"),
            test_offer("kernel-2222bbbb", "ns3042610-5", "antigravity-1"),
        ];
        disambiguate_duplicate_offer_labels(&mut distinct);
        assert_eq!(distinct[0].source_label, "ns3042610-2");
        assert_eq!(distinct[1].source_label, "ns3042610-2");
        assert_eq!(distinct[2].source_label, "ns3042610-5");

        // When fallback leaves two distinct kernels with the same label, each gets a distinct tail.
        let mut colliding = vec![
            test_offer("kernel-aaaa1234", "ns3042610", "antigravity-1"),
            test_offer("kernel-bbbb5678", "ns3042610", "antigravity-1"),
            test_offer("kernel-cccc9999", "studio", "claude-1"),
        ];
        disambiguate_duplicate_offer_labels(&mut colliding);
        assert_eq!(colliding[0].source_label, "ns3042610 (1234)");
        assert_eq!(colliding[1].source_label, "ns3042610 (5678)");
        assert_eq!(colliding[2].source_label, "studio");
    }
}

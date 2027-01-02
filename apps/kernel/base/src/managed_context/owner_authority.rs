//! Cloud-only owner authorization. Capabilities never enter IPC, packages or disk.
use super::outbound_service::{
    ManagedContextOutboundOperationStore, ManagedContextTransferTarget,
    ManagedContextTransferTicket,
};
use super::owner_managed::{admission_error, cloud_admission_error};
use crate::config::{DaemonConfig, PersistedCloudRelayProfile};
use crate::error::DaemonError;
use serde::Deserialize;
use serde_json::{json, Value};
use zeroize::Zeroize;

pub const TICKET_ENDPOINT: &str = "/v1/kernels/context/ticket";
const PEERS_ENDPOINT: &str = "/v1/owner-managed-context-tickets/peers";
/// Account copy also reaches the owner's machines enrolled without a kernel grant.
const ACCOUNT_COPY_PEERS_ENDPOINT: &str =
    "/v1/owner-managed-context-tickets/peers?purpose=provider_account_copy";
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DirectoryPeer {
    target_id: String,
    #[serde(default)]
    label: Option<String>,
    peer: ManagedContextTransferTarget,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountCopyPeer {
    pub label: Option<String>,
    pub target: ManagedContextTransferTarget,
}
#[derive(Deserialize)]
struct Directory {
    peers: Vec<DirectoryPeer>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Binding {
    kind: String,
    source_target_id: String,
    source: ManagedContextTransferTarget,
    target: ManagedContextTransferTarget,
    context_selection: Value,
}
#[derive(Deserialize)]
struct Issued {
    #[serde(flatten)]
    binding: Binding,
    ticket: String,
}

fn cloud_authorization_error(retryable: bool) -> DaemonError {
    DaemonError::ManagedContext {
        code: "owner_managed_context_unauthorized",
        operation: "reauthorize owner-managed transfer",
        message: if retryable {
            "Cloud owner authorization is temporarily unavailable"
        } else {
            "Cloud refused owner-managed source/target authorization"
        }
        .into(),
        retryable,
    }
}

async fn kernel_cloud_request<T: serde::de::DeserializeOwned + Send + 'static>(
    profile: &PersistedCloudRelayProfile,
    path: &'static str,
    body: Option<Value>,
) -> Result<T, DaemonError> {
    // A machine enrolled with its machine credential alone has no kernel credential; for
    // account copy it asks the directory with that credential instead.
    let (header, credential) = match (
        profile
            .kernel_credential
            .as_deref()
            .filter(|v| !v.is_empty()),
        profile
            .machine_credential
            .as_deref()
            .filter(|v| !v.is_empty()),
    ) {
        (Some(kernel), _) => ("x-chariox-kernel-credential", kernel.to_string()),
        (None, Some(machine)) if path == ACCOUNT_COPY_PEERS_ENDPOINT => {
            ("x-chariox-machine-credential", machine.to_string())
        }
        _ => return Err(admission_error("Kernel enrollment credential is required")),
    };
    let url = format!("{}{}", profile.api_url.trim_end_matches('/'), path);
    let serialized_body = body.map(|value| value.to_string());
    let url_for_req = url.clone();
    crate::runtime::cloud_api_client::run_cloud_ureq_with_429_retry(
        &url,
        crate::runtime::cloud_api_client::CloudHttpRequestOptions::with_priority(
            crate::runtime::cloud_api_client::CloudHttpPriority::Background,
        ),
        "owner directory request",
        move || {
            let agent = crate::outbound_dial::agent_builder()
                .timeout(std::time::Duration::from_secs(15))
                .redirects(0)
                .build();
            if let Some(ref serialized) = serialized_body {
                agent
                    .post(&url_for_req)
                    .set(header, &credential)
                    .set("content-type", "application/json")
                    .send_string(serialized)
            } else {
                agent.get(&url_for_req).set(header, &credential).call()
            }
            .map_err(Box::new)
        },
        |result| {
            let response = result.map_err(|error| {
                cloud_authorization_error(match *error {
                    ureq::Error::Transport(_) => true,
                    ureq::Error::Status(status, _) => {
                        crate::logging::warn_with_fields(
                            "daemon.managed_context.owner",
                            "MP-08 owner directory request refused",
                            json!({"status": status}),
                        );
                        status == 408 || status == 429 || status >= 500
                    }
                })
            })?;
            // Bounded, typed response; raw API errors never appear in runtime notices.
            let reader = std::io::Read::take(response.into_reader(), 256 * 1024);
            serde_json::from_reader(reader).map_err(|_| cloud_authorization_error(true))
        },
    )
    .await
    .map_err(|_| cloud_authorization_error(true))?
}

fn source_peer(config: &DaemonConfig) -> Result<ManagedContextTransferTarget, DaemonError> {
    let profile = config
        .cloud_relay
        .as_ref()
        .ok_or_else(|| admission_error("Source kernel has no enrolled owner"))?;
    Ok(ManagedContextTransferTarget {
        relay_realm_id: profile.realm_id.clone(),
        machine_id: profile
            .machine_id
            .clone()
            .ok_or_else(|| admission_error("Source machine identity is missing"))?,
        kernel_id: config.daemon_id.clone(),
        relay_public_key: config.relay_public_key.clone(),
        key_thumbprint: crate::runtime::terminal_pairings::public_key_thumbprint(
            &config.relay_public_key,
        ),
    })
}

pub async fn authorize_export(
    config: &DaemonConfig,
    requested: &ManagedContextTransferTicket,
    store: &ManagedContextOutboundOperationStore,
) -> Result<ManagedContextTransferTicket, DaemonError> {
    let profile = config
        .cloud_relay
        .as_ref()
        .ok_or_else(|| admission_error("Source kernel has no enrolled owner"))?;
    let source = source_peer(config)?;
    let plan_binding = requested.context_plan.package_binding();
    // Retries re-check the consumed operation using the source credential;
    // the capability itself is still consumed exactly once.
    let stored: Result<Binding, _> = crate::runtime::cloud_api_client::post_cloud_json(
        profile.api_url.clone(),
        TICKET_ENDPOINT,
        json!({
            "kernelCredential": profile.kernel_credential, "ownerManagedExport": {
                "contextId": plan_binding.context_id, "planDigest": plan_binding.plan_digest,
                "source": source, "target": requested.target,
            },
        }),
    )
    .await;
    let serialized_plan = serde_json::to_value(&requested.context_plan)
        .map_err(|_| admission_error("Invalid owner context plan"))?;
    let selected = json!({ "kernelContext": serialized_plan["kernelContext"], "developmentSetup": serialized_plan["developmentSetup"] });
    match stored {
        Ok(binding) => {
            if binding.kind != "owner_managed_machine"
                || binding.source != source
                || binding.target != requested.target
                || binding.context_selection != selected
            {
                return Err(admission_error("Cloud owner authorization pins changed"));
            }
            store.record_owner_ticket_consumption_attempt(config, requested)?;
            return Ok(requested.clone());
        }
        Err(error) => {
            // Only an operation known not to have attempted consumption may
            // issue after a missing-row response. Consumed expiry stays terminal.
            let may_issue = crate::runtime::cloud_api_client::cloud_error_code(&error)
                == Some("authorization_expired")
                && store.owner_ticket_may_issue(config, requested)?;
            if !may_issue {
                return Err(cloud_admission_error(error));
            }
        }
    }
    let directory: Directory = kernel_cloud_request(profile, PEERS_ENDPOINT, None).await?;
    let peer = directory
        .peers
        .into_iter()
        .find(|peer| peer.peer == source)
        .ok_or_else(|| admission_error("Source kernel is offline or not the same user"))?;
    let plan = serde_json::to_value(&requested.context_plan)
        .map_err(|_| admission_error("Invalid owner context plan"))?;
    let selection = json!({ "kernelContext": plan["kernelContext"], "developmentSetup": plan["developmentSetup"] });
    let mut issued: Issued = kernel_cloud_request(profile, "/v1/owner-managed-context-tickets", Some(json!({
        "sourceTargetId": peer.target_id, "target": requested.target, "contextSelection": selection, "ttl_seconds": 300,
    }))).await?;
    let expected = |binding: &Binding| {
        binding.kind == "owner_managed_machine"
            && binding.source_target_id == peer.target_id
            && binding.source == source
            && binding.target == requested.target
            && binding.context_selection == selection
    };
    if !expected(&issued.binding) {
        issued.ticket.zeroize();
        return Err(admission_error("Cloud owner authorization pins changed"));
    }
    let body = json!({ "kernelCredential": profile.kernel_credential, "ownerManaged": {
        "ticket": issued.ticket, "source": source, "target": requested.target, "contextSelection": selection,
        "contextId": plan["contextId"], "planDigest": plan["planDigest"],
    } });
    issued.ticket.zeroize();
    store.record_owner_ticket_consumption_attempt(config, requested)?;
    let consumed: Binding = crate::runtime::cloud_api_client::post_cloud_json(
        profile.api_url.clone(),
        TICKET_ENDPOINT,
        body,
    )
    .await
    .map_err(cloud_admission_error)?;
    if !expected(&consumed) {
        return Err(admission_error("Cloud owner authorization pins changed"));
    }
    Ok(requested.clone())
}

pub async fn authorize_import(
    config: &DaemonConfig,
    caller: &chariox_relay::protocol::RelayCallerIdentity,
    source_kernel_id: &str,
    plan: &super::package::ManagedContextPlanBinding,
) -> Result<(), DaemonError> {
    let profile = config
        .cloud_relay
        .as_ref()
        .ok_or_else(|| admission_error("Target kernel has no enrolled owner"))?;
    let target = source_peer(config)?;
    let directory: Directory = kernel_cloud_request(profile, PEERS_ENDPOINT, None).await?;
    let source = directory
        .peers
        .into_iter()
        .find(|peer| {
            peer.peer.kernel_id == source_kernel_id
                && peer.peer.relay_realm_id == caller.realm_id
                && Some(peer.peer.key_thumbprint.as_str())
                    == caller.public_key_thumbprint.as_deref()
        })
        .ok_or_else(|| admission_error("Authenticated source is offline or not the same user"))?;
    let binding: Binding = crate::runtime::cloud_api_client::post_cloud_json(profile.api_url.clone(), TICKET_ENDPOINT, json!({
        "kernelCredential": profile.kernel_credential, "ownerManagedImport": {
            "contextId": plan.context_id, "planDigest": plan.plan_digest, "source": source.peer, "target": target,
        },
    })).await.map_err(cloud_admission_error)?;
    if binding.kind != "owner_managed_machine"
        || binding.source != source.peer
        || binding.target != target
        || binding.source_target_id != source.target_id
    {
        return Err(admission_error(
            "Cloud owner authorization does not match authenticated encrypted peers",
        ));
    }
    let development = match &plan.development {
        super::package::ManagedContextDevelopmentSelection::Empty => json!({ "kind": "empty" }),
        super::package::ManagedContextDevelopmentSelection::SourceProjects { projects } => json!({
            "kind": "source_projects",
            "projects": projects.iter().map(|project| json!({
                "projectId": project.project_id,
                "repositories": project.repositories.iter().map(|repository| json!({ "role": repository.role,
                    "workspaceId": repository.workspace_id, "worktreeId": repository.worktree_id })).collect::<Vec<_>>()
            })).collect::<Vec<_>>()
        }),
    };
    if binding.context_selection
        != json!({ "kernelContext": plan.kernel_context, "developmentSetup": development })
    {
        return Err(admission_error(
            "Cloud owner authorization selection changed",
        ));
    }
    // Cloud's consumed context/plan binding fixes the selection; the target still
    // verifies the credential-free plan and package through the shared importer.
    Ok(())
}

#[cfg(test)]
#[path = "owner_authority_tests.rs"]
mod tests;

/// MP-08/MP-09/MP-10/MP-11: read the existing same-owner enrolled-peer
/// directory before resolving an account secret. This does not create a context
/// ticket or change credential-free owner Copy.
pub async fn authorize_account_copy_peer(
    config: &DaemonConfig,
    binding: &crate::provider_account_copy::ProviderAccountCopyBinding,
) -> Result<ManagedContextTransferTarget, DaemonError> {
    let denied = || crate::provider_account_copy::failure("provider_account_copy_unauthorized");
    let profile = config.cloud_relay.as_ref().ok_or_else(denied)?;
    let peers = account_copy_peers(config).await?;
    peers
        .into_iter()
        .map(|entry| entry.target)
        .find(|peer| {
            peer.kernel_id == binding.target_kernel_id
                && peer.relay_realm_id == profile.realm_id
                && peer.key_thumbprint == binding.target_key_thumbprint
                && crate::runtime::terminal_pairings::public_key_thumbprint(&peer.relay_public_key)
                    == binding.target_key_thumbprint
        })
        .ok_or_else(denied)
}

/// Authorizes a same-owner enrolled target kernel for an explicit owner-started Vault entry copy.
pub async fn authorize_vault_copy_peer(
    config: &DaemonConfig,
    target_kernel_id: &str,
    target_key_thumbprint: &str,
) -> Result<ManagedContextTransferTarget, DaemonError> {
    let denied = || {
        crate::vault_entry_copy::failure(
            "vault_entry_copy_unauthorized",
            "Target kernel is not authorized for this owner",
        )
    };
    let profile = config.cloud_relay.as_ref().ok_or_else(denied)?;
    let peers = account_copy_peers(config).await.map_err(|_| denied())?;
    peers
        .into_iter()
        .map(|entry| entry.target)
        .find(|peer| {
            peer.kernel_id == target_kernel_id
                && peer.relay_realm_id == profile.realm_id
                && peer.key_thumbprint == target_key_thumbprint
                && crate::runtime::terminal_pairings::public_key_thumbprint(&peer.relay_public_key)
                    == target_key_thumbprint
        })
        .ok_or_else(denied)
}

/// The enrolled directory, including this kernel, must be authorized by Cloud.
pub async fn account_copy_peers(
    config: &DaemonConfig,
) -> Result<Vec<AccountCopyPeer>, DaemonError> {
    let denied = || crate::provider_account_copy::failure("provider_account_copy_unauthorized");
    let profile = config.cloud_relay.as_ref().ok_or_else(denied)?;
    let source = source_peer(config).map_err(|_| denied())?;
    let directory: Directory = kernel_cloud_request(profile, ACCOUNT_COPY_PEERS_ENDPOINT, None)
        .await
        .map_err(|_| denied())?;
    if !directory.peers.iter().any(|peer| peer.peer == source) {
        return Err(denied());
    }
    Ok(directory
        .peers
        .into_iter()
        .map(|entry| AccountCopyPeer {
            label: entry
                .label
                .as_deref()
                .map(str::trim)
                .filter(|label| !label.is_empty())
                .map(str::to_string),
            target: entry.peer,
        })
        .collect())
}

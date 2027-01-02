//! One activation path and one approval rule (docs/APPS_V2_CONTRACTS.md §4).
use std::collections::BTreeSet;

use chariox_app_package::{
    v2::SignerPrincipal, ActionDeclaration, AssetAccess, Capabilities, ClipboardAccess,
    ExternalFileAccess,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::channel::{AcquisitionSource, InstallationChannel};

/// Every source converges on these two kernel operations after verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "entry", rename_all = "snake_case")]
pub enum ActivationEntry {
    /// `BeginAppInstall`: the first installation of this channel.
    Install,
    /// `BeginAppUpdate`, fenced on the generation the caller read.
    Update { expected_generation: u64 },
}

pub fn activation_entry(existing_generation: Option<u64>) -> ActivationEntry {
    match existing_generation {
        None => ActivationEntry::Install,
        Some(expected_generation) => ActivationEntry::Update {
            expected_generation,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum SourceRefusal {
    #[error("a dev build installs only as the dev channel, signed by the dev identity")]
    DevSourceNeedsDevChannel,
    #[error("the dev identity is not a publisher and cannot install a release")]
    DevSignerOnRelease,
    #[error("a publisher-signed package cannot replace a dev build")]
    PublisherSignerOnDev,
    #[error("A personal App can only be installed on its own computer.")]
    PersonalAppOutsideKernel,
}

/// The dev channel takes the kernel's dev identity through `DevPush` only; the
/// release channel takes a publisher's signature from every other source.
pub fn check_source(
    source: AcquisitionSource,
    channel: InstallationChannel,
    signer: &SignerPrincipal,
) -> Result<(), SourceRefusal> {
    if matches!(signer, SignerPrincipal::Publisher { publisher_id, .. }
        if publisher_id == chariox_app_package::v2::PERSONAL_PUBLISHER_ID)
        && source != AcquisitionSource::LocalFile
    {
        return Err(SourceRefusal::PersonalAppOutsideKernel);
    }
    let dev_source = source == AcquisitionSource::DevPush;
    match (dev_source, channel, signer) {
        (true, InstallationChannel::Dev, SignerPrincipal::Dev)
        | (false, InstallationChannel::Release, SignerPrincipal::Publisher { .. }) => Ok(()),
        (true, InstallationChannel::Release, _) | (false, InstallationChannel::Dev, _) => {
            Err(SourceRefusal::DevSourceNeedsDevChannel)
        }
        (_, InstallationChannel::Release, SignerPrincipal::Dev) => {
            Err(SourceRefusal::DevSignerOnRelease)
        }
        (_, InstallationChannel::Dev, SignerPrincipal::Publisher { .. }) => {
            Err(SourceRefusal::PublisherSignerOnDev)
        }
    }
}

/// The normalized authority an owner approves: capabilities plus the protected
/// effect routes. Action names, descriptions and schemas are not authority, so
/// changing them, or adding an action inside existing authority, never asks
/// again. Identity enrollment and per-operation approval are separate checks.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuthoritySet(BTreeSet<String>);

impl AuthoritySet {
    pub fn of(capabilities: &Capabilities, actions: &[ActionDeclaration]) -> Self {
        fn word<T: Serialize>(value: &T) -> String {
            serde_json::to_value(value)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default()
        }
        let mut atoms = BTreeSet::new();
        for destination in &capabilities.network {
            for method in &destination.methods {
                atoms.insert(format!("network:{} {}", destination.origin, word(method)));
            }
            for route in &destination.routes {
                let cred = destination.credential.as_deref().unwrap_or_default();
                let method = word(&route.method);
                if let Some(graphql) = &route.graphql {
                    for (field, safety) in &graphql.queries {
                        atoms.insert(format!(
                            "credential-route-graphql:{} {cred} {method} {} query:{field} {}",
                            destination.origin,
                            route.path,
                            word(safety)
                        ));
                    }
                    for (field, safety) in &graphql.mutations {
                        atoms.insert(format!(
                            "credential-route-graphql:{} {cred} {method} {} mutation:{field} {}",
                            destination.origin,
                            route.path,
                            word(safety)
                        ));
                    }
                } else {
                    atoms.insert(format!(
                        "credential-route:{} {cred} {method} {} {}",
                        destination.origin,
                        route.path,
                        word(&route.safety)
                    ));
                }
            }
        }
        let clipboard = |access: &ClipboardAccess| format!("clipboard:{}", word(access));
        let files = |access: &ExternalFileAccess| format!("files:{}", word(access));
        let asset = |kind: &str, access: &AssetAccess| format!("{kind}:{}", word(access));
        atoms.extend(capabilities.clipboard.iter().map(clipboard));
        atoms.extend(capabilities.external_files.iter().map(files));
        atoms.extend(capabilities.workflows.iter().map(|a| asset("workflows", a)));
        atoms.extend(capabilities.agents.iter().map(|a| asset("agents", a)));
        for connection in &capabilities.connections {
            for action in &connection.actions {
                atoms.insert(format!("connection:{}:{action}", connection.generator));
            }
        }
        if let Some(routing) = &capabilities.event_routing {
            atoms.insert(format!(
                "event-routing-routes:{} {}",
                routing.generator, routing.max_routes
            ));
            for event in &routing.incoming {
                atoms.insert(format!("event-routing:{}:{event}", routing.generator));
            }
        }
        if let Some(schedules) = &capabilities.schedules {
            atoms.insert(format!("schedules-limit:{}", schedules.max_schedules));
            for event in &schedules.incoming {
                atoms.insert(format!("schedules:{event}"));
            }
        }
        if let Some(workspace) = &capabilities.workspace {
            atoms.insert(format!("workspace:{}", workspace.credential));
        }
        if let Some(harnesses) = &capabilities.harnesses {
            atoms.insert(format!("harnesses-scope:{}", word(&harnesses.scope)));
            for provider in &harnesses.providers {
                atoms.insert(format!("harnesses-provider:{provider}"));
            }
        }
        if let Some(tcp) = &capabilities.tcp {
            for port in &tcp.allowed_ports {
                atoms.insert(format!("tcp-port:{port}"));
            }
            if tcp.allow_dynamic_hosts {
                atoms.insert("tcp-dynamic-hosts".into());
            }
            for prefix in &tcp.dns_srv_prefixes {
                atoms.insert(format!("tcp-dns-srv:{prefix}"));
            }
            if tcp.require_tls {
                atoms.insert("tcp-require-tls".into());
            }
            if tcp.allow_start_tls {
                atoms.insert("tcp-start-tls".into());
            }
        }
        for sign_in in &capabilities.sign_in {
            let name = format!("{} {} {}", sign_in.id, sign_in.provider, sign_in.credential);
            for scope in &sign_in.scopes {
                atoms.insert(format!("sign-in-right:{name} {scope}"));
            }
            for endpoint in &sign_in.endpoints {
                let tls = if endpoint.starttls { " starttls" } else { "" };
                atoms.insert(format!(
                    "sign-in-server:{name} {}:{}{tls}",
                    endpoint.host, endpoint.port
                ));
            }
        }
        for capability in &capabilities.voice {
            atoms.insert(format!("voice:{}", word(capability)));
        }
        if let Some(contacts) = &capabilities.contacts {
            atoms.insert(format!("contacts:{}", word(contacts)));
        }
        for action in actions {
            for route in &action.effect_routes {
                let key = format!(
                    "{} {} {} {}",
                    route.origin,
                    word(&route.method),
                    route.path,
                    route.connection
                );
                if let Some(critical) = &action.critical_validation {
                    let kind = if critical.user_verification {
                        "verified"
                    } else {
                        "critical"
                    };
                    atoms.insert(format!("{kind}-route:{key}"));
                }
                atoms.insert(format!("route:{key}"));
            }
        }
        Self(atoms)
    }

    /// An update that adds a label to a group (its actions now spend, reach people) asks the
    /// person again, also when another group of the App already had that label.
    pub fn with_agent_actions(
        mut self,
        groups: &[chariox_app_package::v2::AgentActionGroup],
    ) -> Self {
        self.0.extend(groups.iter().flat_map(|group| {
            group
                .labels
                .iter()
                .map(|label| format!("agent-actions:{}:{}", group.id, label.word()))
        }));
        self
    }

    pub fn atoms(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }

    pub fn digest(&self) -> String {
        let canonical = serde_json::to_vec(&self.0).unwrap_or_default();
        format!("sha256:{:x}", Sha256::digest(canonical))
    }

    fn added_over(&self, approved: &Self) -> Vec<String> {
        self.0.difference(&approved.0).cloned().collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ApprovalRequirement {
    /// The durable decision covers the candidate: no prompt.
    Reuse,
    /// One shared interaction, listing exactly the new authority.
    Prompt { added: Vec<String> },
}

/// `approved` is the authority of the decision the installation already holds;
/// `None` is a first installation, which always asks.
pub fn approval_requirement(
    approved: Option<&AuthoritySet>,
    candidate: &AuthoritySet,
) -> ApprovalRequirement {
    let added = candidate.added_over(approved.unwrap_or(&AuthoritySet::default()));
    if approved.is_some() && added.is_empty() {
        ApprovalRequirement::Reuse
    } else {
        ApprovalRequirement::Prompt { added }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "refusal", rename_all = "snake_case")]
pub enum CommitRefusal {
    #[error("the approved authority changed since the decision; ask again")]
    AuthorityChanged { added: Vec<String> },
    #[error("publisher trust changed since the decision; verify again")]
    TrustChanged,
}

/// Evaluated again on the kernel writer at commit, against the authority and
/// publisher-trust revision as they are now, so a concurrent change cannot reuse
/// a stale approval.
pub fn commit_gate(
    approved_now: &AuthoritySet,
    candidate: &AuthoritySet,
    decided_trust_revision: u64,
    trust_revision_now: u64,
) -> Result<(), CommitRefusal> {
    if decided_trust_revision != trust_revision_now {
        return Err(CommitRefusal::TrustChanged);
    }
    let added = candidate.added_over(approved_now);
    if added.is_empty() {
        Ok(())
    } else {
        Err(CommitRefusal::AuthorityChanged { added })
    }
}

#[cfg(test)]
mod contacts_authority_tests {
    use super::*;
    use chariox_app_package::{Capabilities, ContactsAccess};

    #[test]
    fn an_update_that_wants_to_read_contacts_asks_the_owner() {
        let before = AuthoritySet::of(&Capabilities::default(), &[]);
        let after = AuthoritySet::of(
            &Capabilities {
                contacts: Some(ContactsAccess::Read),
                ..Capabilities::default()
            },
            &[],
        );
        assert_eq!(
            approval_requirement(Some(&before), &after),
            ApprovalRequirement::Prompt {
                added: vec!["contacts:read".into()],
            }
        );
    }
}

#[cfg(test)]
mod harness_authority_tests {
    use super::*;
    use chariox_app_package::{Capabilities, ExternalFileAccess, HarnessAccess, HarnessScope};

    #[test]
    fn harness_scope_and_provider_expansion_require_new_update_consent() {
        let base_caps = Capabilities {
            external_files: vec![ExternalFileAccess::UserFolder],
            harnesses: Some(HarnessAccess {
                scope: HarnessScope::AppData,
                providers: vec!["claude".into()],
            }),
            ..Capabilities::default()
        };
        let base_auth = AuthoritySet::of(&base_caps, &[]);

        // Adding a second provider expands authority and changes digest.
        let added_provider_caps = Capabilities {
            external_files: vec![ExternalFileAccess::UserFolder],
            harnesses: Some(HarnessAccess {
                scope: HarnessScope::AppData,
                providers: vec!["claude".into(), "codex".into()],
            }),
            ..Capabilities::default()
        };
        let added_provider_auth = AuthoritySet::of(&added_provider_caps, &[]);
        assert_ne!(base_auth.digest(), added_provider_auth.digest());
        assert_eq!(
            approval_requirement(Some(&base_auth), &added_provider_auth),
            ApprovalRequirement::Prompt {
                added: vec!["harnesses-provider:codex".into()],
            }
        );

        // Widening scope from app_data -> approved_folders (with user_folder already approved)
        // also expands authority and triggers update consent.
        let widened_scope_caps = Capabilities {
            external_files: vec![ExternalFileAccess::UserFolder],
            harnesses: Some(HarnessAccess {
                scope: HarnessScope::ApprovedFolders,
                providers: vec!["claude".into()],
            }),
            ..Capabilities::default()
        };
        let widened_scope_auth = AuthoritySet::of(&widened_scope_caps, &[]);
        assert_ne!(base_auth.digest(), widened_scope_auth.digest());
        assert_eq!(
            approval_requirement(Some(&base_auth), &widened_scope_auth),
            ApprovalRequirement::Prompt {
                added: vec!["harnesses-scope:approved_folders".into()],
            }
        );
    }

    #[test]
    fn another_server_or_right_of_a_sign_in_requires_owner_approval() {
        let of = |scopes: &[&str], hosts: &[&str]| {
            let endpoints: Vec<_> = hosts
                .iter()
                .map(|host| serde_json::json!({"host": host, "port": 993}))
                .collect();
            let capabilities: Capabilities = serde_json::from_value(serde_json::json!({
                "signIn": [{"id": "google", "provider": "google", "credential": "mail-account",
                    "scopes": scopes, "endpoints": endpoints}]
            }))
            .unwrap();
            AuthoritySet::of(&capabilities, &[])
        };
        let approved = of(&["mail"], &["imap.gmail.com"]);
        assert_eq!(
            approval_requirement(
                Some(&approved),
                &of(&["mail", "calendar"], &["imap.gmail.com", "smtp.gmail.com"])
            ),
            ApprovalRequirement::Prompt {
                added: vec![
                    "sign-in-right:google google mail-account calendar".into(),
                    "sign-in-server:google google mail-account smtp.gmail.com:993".into(),
                ],
            }
        );
    }

    #[test]
    fn adding_user_folder_external_files_requires_owner_approval() {
        let user_selected_only = AuthoritySet::of(
            &Capabilities {
                external_files: vec![ExternalFileAccess::UserSelected],
                ..Capabilities::default()
            },
            &[],
        );
        let with_user_folder = AuthoritySet::of(
            &Capabilities {
                external_files: vec![
                    ExternalFileAccess::UserSelected,
                    ExternalFileAccess::UserFolder,
                ],
                ..Capabilities::default()
            },
            &[],
        );
        assert!(with_user_folder.atoms().any(|a| a == "files:user_folder"));
        assert!(!user_selected_only.atoms().any(|a| a == "files:user_folder"));
        assert_eq!(
            approval_requirement(Some(&user_selected_only), &with_user_folder),
            ApprovalRequirement::Prompt {
                added: vec!["files:user_folder".into()],
            }
        );
        assert_eq!(
            approval_requirement(Some(&with_user_folder), &user_selected_only),
            ApprovalRequirement::Reuse
        );
    }

    #[test]
    fn adding_or_escalating_a_graphql_root_field_requires_update_consent() {
        use chariox_app_package::{
            CredentialRoute, GraphqlRoute, HttpMethod, NetworkDestination, RouteSafety,
        };
        use std::collections::BTreeMap;

        let caps = |safety, mutations: BTreeMap<String, RouteSafety>| Capabilities {
            network: vec![NetworkDestination {
                origin: "https://api.github.com".into(),
                methods: vec![HttpMethod::Post],
                credential: Some("github".into()),
                routes: vec![CredentialRoute {
                    method: HttpMethod::Post,
                    path: "/graphql".into(),
                    safety,
                    redirect_hosts: Vec::new(),
                    graphql: Some(GraphqlRoute {
                        queries: BTreeMap::from([("repository".into(), RouteSafety::Read)]),
                        mutations,
                    }),
                }],
            }],
            ..Capabilities::default()
        };

        let write_only = AuthoritySet::of(
            &caps(
                RouteSafety::Write,
                BTreeMap::from([("removeLabelsFromLabelable".into(), RouteSafety::Write)]),
            ),
            &[],
        );
        let with_delete = AuthoritySet::of(
            &caps(
                RouteSafety::Destructive,
                BTreeMap::from([
                    ("removeLabelsFromLabelable".into(), RouteSafety::Write),
                    ("updateRefs".into(), RouteSafety::Destructive),
                ]),
            ),
            &[],
        );
        assert_ne!(write_only.digest(), with_delete.digest());
        assert_eq!(
            approval_requirement(Some(&write_only), &with_delete),
            ApprovalRequirement::Prompt {
                added: vec![
                    "credential-route-graphql:https://api.github.com github POST /graphql mutation:updateRefs destructive".into(),
                ],
            }
        );

        // Removing a GraphQL root field narrows authority and reuses prior approval.
        assert_eq!(
            approval_requirement(Some(&with_delete), &write_only),
            ApprovalRequirement::Reuse
        );

        // Removing the GraphQL field policy altogether expands the route to unrestricted
        // bodies at that endpoint and must prompt for upgrade consent even at the same safety.
        let unrestricted = AuthoritySet::of(
            &Capabilities {
                network: vec![NetworkDestination {
                    origin: "https://api.github.com".into(),
                    methods: vec![HttpMethod::Post],
                    credential: Some("github".into()),
                    routes: vec![CredentialRoute {
                        method: HttpMethod::Post,
                        path: "/graphql".into(),
                        safety: RouteSafety::Destructive,
                        redirect_hosts: Vec::new(),
                        graphql: None,
                    }],
                }],
                ..Capabilities::default()
            },
            &[],
        );
        assert_eq!(
            approval_requirement(Some(&with_delete), &unrestricted),
            ApprovalRequirement::Prompt {
                added: vec![
                    "credential-route:https://api.github.com github POST /graphql destructive"
                        .into(),
                ],
            }
        );
    }
}

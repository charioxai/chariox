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
}

/// The dev channel takes the kernel's dev identity through `DevPush` only; the
/// release channel takes a publisher's signature from every other source.
pub fn check_source(
    source: AcquisitionSource,
    channel: InstallationChannel,
    signer: &SignerPrincipal,
) -> Result<(), SourceRefusal> {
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
        // Every right by name: one added to the manifest later does not compile until it is an atom.
        let Capabilities {
            network,
            clipboard: clipboards,
            external_files,
            workflows,
            agents,
            connections,
            event_routing,
            schedules,
            workspace,
            harnesses,
            tcp,
            sign_in: sign_ins,
            voice,
            device_camera,
            device_sound,
            contacts,
        } = capabilities;
        let mut atoms = BTreeSet::new();
        for destination in network {
            for method in &destination.methods {
                atoms.insert(format!("network:{} {}", destination.origin, word(method)));
            }
            for route in &destination.routes {
                let cred = destination.credential.as_deref().unwrap_or_default();
                let method = word(&route.method);
                for host in &route.redirect_hosts {
                    atoms.insert(format!(
                        "credential-redirect:{} {cred} {method} {} {host}",
                        destination.origin, route.path
                    ));
                }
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
        atoms.extend(clipboards.iter().map(clipboard));
        atoms.extend(external_files.iter().map(files));
        atoms.extend(workflows.iter().map(|a| asset("workflows", a)));
        atoms.extend(agents.iter().map(|a| asset("agents", a)));
        for connection in connections {
            for action in &connection.actions {
                atoms.insert(format!("connection:{}:{action}", connection.generator));
            }
        }
        if let Some(routing) = event_routing {
            atoms.insert(format!(
                "event-routing-routes:{} {}",
                routing.generator, routing.max_routes
            ));
            for event in &routing.incoming {
                atoms.insert(format!("event-routing:{}:{event}", routing.generator));
            }
        }
        if let Some(schedules) = schedules {
            atoms.insert(format!("schedules-limit:{}", schedules.max_schedules));
            for event in &schedules.incoming {
                atoms.insert(format!("schedules:{event}"));
            }
        }
        if let Some(workspace) = workspace {
            atoms.insert(format!("workspace:{}", workspace.credential));
        }
        if let Some(harnesses) = harnesses {
            atoms.insert(format!("harnesses-scope:{}", word(&harnesses.scope)));
            for provider in &harnesses.providers {
                atoms.insert(format!("harnesses-provider:{provider}"));
            }
        }
        if let Some(tcp) = tcp {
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
        for sign_in in sign_ins {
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
        for capability in voice {
            atoms.insert(format!("voice:{}", word(capability)));
        }
        if let Some(contacts) = contacts {
            atoms.insert(format!("contacts:{}", word(contacts)));
        }
        if *device_camera {
            atoms.insert("device-camera".into());
        }
        if *device_sound {
            atoms.insert("device-sound".into());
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

    /// The approval of one installed release as two records of it: the stored set and the one its
    /// verified review gives today. A set stored before an atom existed then still covers that right.
    pub fn or(mut self, same_release: Self) -> Self {
        self.0.extend(same_release.0);
        self
    }

    /// What the owner has not approved: rights the approved set does not cover, and safeguards the
    /// owner had that are gone.
    fn added_over(&self, approved: &Self) -> Vec<String> {
        let mut added: BTreeSet<String> = self
            .0
            .iter()
            .filter(|atom| !approved.covers(atom))
            .cloned()
            .collect();
        added.extend(self.safeguards_lost(approved));
        added.into_iter().collect()
    }

    /// Whether approving this set approved `atom` as well. A smaller limit or scope is less than a
    /// larger one, and the duty to encrypt gives the App nothing.
    fn covers(&self, atom: &str) -> bool {
        if self.0.contains(atom) {
            return true;
        }
        if atom == TCP_REQUIRE_TLS {
            return true;
        }
        // The same route with another confirmation is no new route; `safeguards_lost` names a weaker one.
        if let Some(route) = CONFIRMED_ROUTES
            .iter()
            .find_map(|kind| atom.strip_prefix(kind))
        {
            return CONFIRMED_ROUTES
                .iter()
                .any(|kind| self.0.contains(&format!("{kind}{route}")));
        }
        if atom == "harnesses-scope:app_data" {
            return self.0.contains("harnesses-scope:approved_folders");
        }
        let limit = if atom.starts_with("event-routing-routes:") {
            atom.rsplit_once(' ')
        } else if atom.starts_with("schedules-limit:") {
            atom.rsplit_once(':')
        } else {
            None
        };
        limit
            .and_then(|(what, asked)| Some((what, asked.parse::<u64>().ok()?)))
            .is_some_and(|(what, asked)| {
                self.0.iter().any(|approved| {
                    approved
                        .strip_prefix(what)
                        .and_then(|rest| rest.get(1..)?.parse::<u64>().ok())
                        .is_some_and(|approved| asked <= approved)
                })
            })
    }

    /// Sites where the App calls only the addresses it lists, with one of the owner's accounts.
    fn listed_origins(&self) -> BTreeSet<&str> {
        self.0
            .iter()
            .filter_map(|atom| {
                atom.strip_prefix("credential-route:")
                    .or_else(|| atom.strip_prefix("credential-route-graphql:"))?
                    .split(' ')
                    .next()
            })
            .collect()
    }

    fn connects_unencrypted(&self) -> bool {
        !self.0.contains(TCP_REQUIRE_TLS) && self.0.iter().any(|atom| atom.starts_with("tcp-"))
    }

    /// Safeguards the App does not have where the approved set had them or had nothing to guard:
    /// encryption of its connections, the fixed list of addresses it may call on a site, and the
    /// person's confirmation before a route is used.
    fn safeguards_lost(&self, approved: &Self) -> Vec<String> {
        let mut lost = Vec::new();
        if self.connects_unencrypted() && !approved.connects_unencrypted() {
            lost.push(TCP_WITHOUT_TLS.into());
        }
        for origin in approved.listed_origins() {
            let reachable = self
                .0
                .iter()
                .any(|atom| atom.starts_with(&format!("network:{origin} ")));
            if reachable && !self.listed_origins().contains(origin) {
                lost.push(format!("{NETWORK_ANY_PATH}{origin}"));
            }
        }
        for (strength, kind) in CONFIRMED_ROUTES.iter().enumerate() {
            for route in approved.0.iter().filter_map(|atom| atom.strip_prefix(kind)) {
                // Without the App's declaration of this effect the App still reaches the address
                // when the network right for it is there.
                let mut words = route.split(' ');
                let (origin, method) = (
                    words.next().unwrap_or_default(),
                    words.next().unwrap_or_default(),
                );
                let reachable = self.0.contains(&format!("route:{route}"))
                    || self.0.contains(&format!("network:{origin} {method}"));
                let guard = CONFIRMED_ROUTES
                    .iter()
                    .rposition(|kind| self.0.contains(&format!("{kind}{route}")));
                if reachable && guard.is_none_or(|guard| guard < strength) {
                    let now = guard.map_or(UNCONFIRMED_ROUTE, |_| WEAKER_CONFIRMED_ROUTE);
                    lost.push(format!("{now}{route}"));
                }
            }
        }
        lost
    }
}

const TCP_REQUIRE_TLS: &str = "tcp-require-tls";
/// Routes the person confirms before the App uses them, the weaker safeguard first.
const CONFIRMED_ROUTES: [&str; 2] = ["critical-route:", "verified-route:"];
/// Not atoms of a set: how `added` names a safeguard that is gone.
pub(super) const TCP_WITHOUT_TLS: &str = "tcp-without-tls";
pub(super) const NETWORK_ANY_PATH: &str = "network-any-path:";
pub(super) const UNCONFIRMED_ROUTE: &str = "unconfirmed-route:";
/// Still confirmed, but no longer by proving who confirms.
pub(super) const WEAKER_CONFIRMED_ROUTE: &str = "weaker-confirmed-route:";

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

#[cfg(test)]
mod one_rule_for_every_update_tests {
    use super::*;
    use chariox_app_package::{CredentialRoute, CriticalValidation, EffectRoute, HttpMethod};

    fn asks(installed: &Capabilities, candidate: &Capabilities) -> bool {
        added(installed, &[], candidate, &[]).is_some()
    }

    fn added(
        installed: &Capabilities,
        installed_actions: &[ActionDeclaration],
        candidate: &Capabilities,
        candidate_actions: &[ActionDeclaration],
    ) -> Option<Vec<String>> {
        match approval_requirement(
            Some(&AuthoritySet::of(installed, installed_actions)),
            &AuthoritySet::of(candidate, candidate_actions),
        ) {
            ApprovalRequirement::Reuse => None,
            ApprovalRequirement::Prompt { added } => Some(added),
        }
    }

    fn pays(user_verification: Option<bool>) -> ActionDeclaration {
        ActionDeclaration {
            name: "pay".into(),
            input_schema: serde_json::json!({}),
            critical_validation: user_verification.map(|user_verification| CriticalValidation {
                reason: "Pays".into(),
                user_verification,
            }),
            effect_routes: vec![EffectRoute {
                origin: "https://pay.example.com".into(),
                method: HttpMethod::Post,
                path: "/pay".into(),
                connection: "bank".into(),
            }],
        }
    }

    #[test]
    fn a_weaker_confirmation_asks() {
        let capabilities: Capabilities = serde_json::from_value(serde_json::json!({
            "network": [{"origin": "https://pay.example.com", "methods": ["GET", "POST"]}]
        }))
        .unwrap();
        let compare = |before: &[ActionDeclaration], after: &[ActionDeclaration]| {
            added(&capabilities, before, &capabilities, after)
        };
        let lost = Some(vec![
            "unconfirmed-route:https://pay.example.com POST /pay bank".to_owned(),
        ]);
        assert_eq!(
            compare(&[pays(Some(true))], &[pays(Some(false))]),
            Some(vec![
                "weaker-confirmed-route:https://pay.example.com POST /pay bank".into()
            ])
        );
        assert_eq!(
            compare(&[pays(Some(false))], &[pays(Some(true))]),
            None,
            "a stronger confirmation gives the App nothing"
        );
        assert_eq!(compare(&[pays(Some(false))], &[pays(None)]), lost);
        assert_eq!(
            compare(&[pays(Some(true))], &[]),
            lost,
            "undeclared, but still within reach"
        );
        // A critical effect is a right of its own (contract vector
        // "critical-effect-on-existing-route-asks").
        assert_eq!(
            compare(&[pays(None)], &[pays(Some(false))]),
            Some(vec![
                "critical-route:https://pay.example.com POST /pay bank".into()
            ])
        );
        assert_eq!(compare(&[pays(Some(true))], &[pays(Some(true))]), None);
        // The payment address itself is gone: nothing is left to confirm.
        assert_eq!(
            added(
                &capabilities,
                &[pays(Some(true))],
                &Capabilities::default(),
                &[]
            ),
            None
        );
    }

    #[test]
    fn a_right_that_gets_wider_in_place_asks() {
        let of =
            |value: serde_json::Value| -> Capabilities { serde_json::from_value(value).unwrap() };
        let tcp = |tls: bool, any: bool| {
            of(
                serde_json::json!({"tcp": {"allowedPorts": [993], "requireTls": tls, "allowDynamicHosts": any}}),
            )
        };
        assert_eq!(
            added(&tcp(true, false), &[], &tcp(false, false), &[]),
            Some(vec!["tcp-without-tls".into()])
        );
        // The first connection of an App says it too.
        let first = added(&Capabilities::default(), &[], &tcp(false, false), &[]).unwrap();
        assert!(first.contains(&"tcp-without-tls".to_owned()), "{first:?}");
        let first = added(&Capabilities::default(), &[], &tcp(true, false), &[]).unwrap();
        assert!(!first.contains(&"tcp-without-tls".to_owned()), "{first:?}");
        assert_eq!(
            added(&tcp(true, false), &[], &tcp(true, true), &[]),
            Some(vec!["tcp-dynamic-hosts".into()])
        );
        assert_eq!(added(&tcp(false, false), &[], &tcp(true, false), &[]), None);
        assert_eq!(
            added(&tcp(true, false), &[], &Capabilities::default(), &[]),
            None
        );
        // One listed address of a site becomes every address of it.
        let listed = of(
            serde_json::json!({"network": [{"origin": "https://api.example.com", "methods": ["GET"],
            "credential": "api", "routes": [{"method": "GET", "path": "/me", "safety": "read"}]}]}),
        );
        let whole = of(
            serde_json::json!({"network": [{"origin": "https://api.example.com", "methods": ["GET"]}]}),
        );
        assert_eq!(
            added(&listed, &[], &whole, &[]),
            Some(vec!["network-any-path:https://api.example.com".into()])
        );
    }

    #[test]
    fn a_higher_limit_asks_also_when_other_rights_go() {
        let of =
            |value: serde_json::Value| -> Capabilities { serde_json::from_value(value).unwrap() };
        let before = of(serde_json::json!({
            "clipboard": ["read", "write"], "schedules": {"incoming": ["tick"], "maxSchedules": 2}
        }));
        let after = of(serde_json::json!({
            "clipboard": ["read"], "schedules": {"incoming": ["tick"], "maxSchedules": 4}
        }));
        assert_eq!(
            added(&before, &[], &after, &[]),
            Some(vec!["schedules-limit:4".into()])
        );
        assert_eq!(
            added(&after, &[], &before, &[]),
            Some(vec!["clipboard:write".into()])
        );
    }

    /// A set stored before an atom existed does not make the unchanged release look new.
    #[test]
    fn an_old_record_of_the_installed_release_does_not_ask_for_what_it_already_had() {
        let camera = Capabilities {
            device_camera: true,
            ..Capabilities::default()
        };
        let today = AuthoritySet::of(&camera, &[]);
        let stored = AuthoritySet::default();
        assert_ne!(
            approval_requirement(Some(&stored), &today),
            ApprovalRequirement::Reuse
        );
        assert_eq!(
            approval_requirement(Some(&stored.or(AuthoritySet::of(&camera, &[]))), &today),
            ApprovalRequirement::Reuse
        );
    }

    #[test]
    fn same_or_fewer_rights_need_no_question_and_every_wider_one_asks() {
        use chariox_app_package::{
            AssetAccess, ClipboardAccess, ConnectionAccess, ContactsAccess, EventRouting,
            ExternalFileAccess, GraphqlRoute, HarnessAccess, HarnessScope, HttpMethod,
            NetworkDestination, RouteSafety, ScheduleAccess, SignIn, SignInEndpoint, TcpAccess,
            VoiceCapability, WorkspaceAccess,
        };
        use std::collections::BTreeMap;

        let installed = Capabilities {
            network: vec![NetworkDestination {
                origin: "https://api.example.com".into(),
                methods: vec![HttpMethod::Get, HttpMethod::Post],
                credential: Some("api".into()),
                routes: vec![CredentialRoute {
                    method: HttpMethod::Post,
                    path: "/graphql".into(),
                    safety: RouteSafety::Write,
                    redirect_hosts: vec!["*.cdn.example.com".into()],
                    graphql: Some(GraphqlRoute {
                        queries: BTreeMap::from([("viewer".into(), RouteSafety::Read)]),
                        mutations: BTreeMap::from([("createItem".into(), RouteSafety::Write)]),
                    }),
                }],
            }],
            clipboard: vec![ClipboardAccess::Read],
            external_files: vec![ExternalFileAccess::UserSelected],
            workflows: vec![AssetAccess::Read],
            agents: vec![AssetAccess::Read],
            connections: vec![ConnectionAccess {
                generator: "dev.chariox.slack".into(),
                actions: vec!["post".into()],
            }],
            event_routing: Some(EventRouting {
                generator: "dev.chariox.github".into(),
                incoming: vec!["pr".into()],
                max_routes: 10,
            }),
            schedules: Some(ScheduleAccess {
                incoming: vec!["tick".into()],
                max_schedules: 4,
            }),
            workspace: Some(WorkspaceAccess {
                credential: "github".into(),
            }),
            harnesses: Some(HarnessAccess {
                scope: HarnessScope::AppData,
                providers: vec!["claude".into()],
            }),
            tcp: Some(TcpAccess {
                allowed_ports: vec![443, 993],
                allow_dynamic_hosts: false,
                dns_srv_prefixes: vec!["_imaps._tcp".into()],
                require_tls: true,
                allow_start_tls: false,
            }),
            sign_in: vec![SignIn {
                id: "google".into(),
                provider: "google".into(),
                credential: "mail".into(),
                scopes: vec!["mail.read".into()],
                endpoints: vec![SignInEndpoint {
                    host: "imap.gmail.com".into(),
                    port: 993,
                    starttls: false,
                }],
            }],
            voice: vec![VoiceCapability::Listen],
            device_camera: false,
            device_sound: false,
            contacts: None,
        };

        // Identical or strictly fewer rights are allowed.
        assert!(!asks(&installed, &installed));
        assert!(!asks(&installed, &Capabilities::default()));
        let mut tightened = installed.clone();
        tightened.schedules.as_mut().unwrap().max_schedules = 2;
        tightened.event_routing.as_mut().unwrap().max_routes = 5;
        tightened.network[0].methods.pop();
        assert!(!asks(&installed, &tightened));

        // Every single capability expansion must be rejected.
        type CapabilityExpansion = (&'static str, Box<dyn FnOnce(&mut Capabilities)>);
        let expansions: Vec<CapabilityExpansion> = vec![
            (
                "new network origin",
                Box::new(|c| {
                    c.network.push(NetworkDestination {
                        origin: "https://other.example.com".into(),
                        methods: vec![HttpMethod::Get],
                        credential: None,
                        routes: Vec::new(),
                    });
                }),
            ),
            (
                "new network method",
                Box::new(|c| c.network[0].methods.push(HttpMethod::Delete)),
            ),
            (
                "new redirect host",
                Box::new(|c| {
                    c.network[0].routes[0]
                        .redirect_hosts
                        .push("*.evil.example.com".into())
                }),
            ),
            (
                "new graphql field",
                Box::new(|c| {
                    c.network[0].routes[0]
                        .graphql
                        .as_mut()
                        .unwrap()
                        .mutations
                        .insert("deleteAll".into(), RouteSafety::Destructive);
                    c.network[0].routes[0].safety = RouteSafety::Destructive;
                }),
            ),
            (
                "clipboard write",
                Box::new(|c| c.clipboard.push(ClipboardAccess::Write)),
            ),
            (
                "external_files folder",
                Box::new(|c| c.external_files.push(ExternalFileAccess::UserFolder)),
            ),
            (
                "workflows create",
                Box::new(|c| c.workflows.push(AssetAccess::Create)),
            ),
            (
                "agents create",
                Box::new(|c| c.agents.push(AssetAccess::Create)),
            ),
            (
                "new connection action",
                Box::new(|c| c.connections[0].actions.push("delete".into())),
            ),
            (
                "higher event_routing max_routes",
                Box::new(|c| c.event_routing.as_mut().unwrap().max_routes = 20),
            ),
            (
                "higher schedules max_schedules",
                Box::new(|c| c.schedules.as_mut().unwrap().max_schedules = 8),
            ),
            (
                "different workspace credential",
                Box::new(|c| c.workspace.as_mut().unwrap().credential = "other".into()),
            ),
            (
                "wider harness scope",
                Box::new(|c| c.harnesses.as_mut().unwrap().scope = HarnessScope::ApprovedFolders),
            ),
            (
                "new tcp port",
                Box::new(|c| c.tcp.as_mut().unwrap().allowed_ports.push(587)),
            ),
            (
                "tcp dynamic hosts",
                Box::new(|c| c.tcp.as_mut().unwrap().allow_dynamic_hosts = true),
            ),
            (
                "new sign_in scope",
                Box::new(|c| c.sign_in[0].scopes.push("mail.send".into())),
            ),
            (
                "new voice capability",
                Box::new(|c| c.voice.push(VoiceCapability::Speak)),
            ),
            ("device_camera", Box::new(|c| c.device_camera = true)),
            ("device_sound", Box::new(|c| c.device_sound = true)),
            (
                "contacts read",
                Box::new(|c| c.contacts = Some(ContactsAccess::Read)),
            ),
        ];
        for (label, mutate) in expansions {
            let mut expanded = installed.clone();
            mutate(&mut expanded);
            assert!(
                asks(&installed, &expanded),
                "expansion `{label}` must ask the owner"
            );
        }
    }

    #[test]
    fn a_route_that_claims_to_do_less_harm_asks_because_account_limits_read_that_claim() {
        use chariox_app_package::{
            CredentialRoute, GraphqlRoute, HttpMethod, NetworkDestination, RouteSafety,
        };
        use std::collections::BTreeMap;

        let installed = Capabilities {
            network: vec![NetworkDestination {
                origin: "https://api.example.com".into(),
                methods: vec![HttpMethod::Post],
                credential: Some("acct".into()),
                routes: vec![
                    CredentialRoute {
                        method: HttpMethod::Post,
                        path: "/v1/items".into(),
                        safety: RouteSafety::Write,
                        redirect_hosts: Vec::new(),
                        graphql: None,
                    },
                    CredentialRoute {
                        method: HttpMethod::Post,
                        path: "/graphql".into(),
                        safety: RouteSafety::Write,
                        redirect_hosts: Vec::new(),
                        graphql: Some(GraphqlRoute {
                            queries: BTreeMap::from([("viewer".into(), RouteSafety::Write)]),
                            mutations: BTreeMap::from([(
                                "deleteItem".into(),
                                RouteSafety::Destructive,
                            )]),
                        }),
                    },
                ],
            }],
            ..Capabilities::default()
        };

        // Equal safety passes.
        assert!(!asks(&installed, &installed));

        // REST route safety: a release that declares Read where Write was declared is approved
        // by the person in the Store.
        let mut lower_rest = installed.clone();
        lower_rest.network[0].routes[0].safety = RouteSafety::Read;
        assert!(
            asks(&installed, &lower_rest),
            "lowering CredentialRoute.safety must ask the owner"
        );

        // GraphQL query safety: Read instead of Write is approved in the Store.
        let mut lower_query = installed.clone();
        lower_query.network[0].routes[1]
            .graphql
            .as_mut()
            .unwrap()
            .queries
            .insert("viewer".into(), RouteSafety::Read);
        assert!(
            asks(&installed, &lower_query),
            "lowering GraphQL query safety must ask the owner"
        );

        // GraphQL mutation safety: Write instead of Admin is approved in the Store.
        let mut lower_mutation = installed.clone();
        lower_mutation.network[0].routes[1]
            .graphql
            .as_mut()
            .unwrap()
            .mutations
            .insert("deleteItem".into(), RouteSafety::Write);
        assert!(
            asks(&installed, &lower_mutation),
            "lowering GraphQL mutation safety must ask the owner"
        );
    }
}

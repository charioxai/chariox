use std::collections::{BTreeMap, BTreeSet};

use semver::Version;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{archive::validate_path, ErrorCode, Limits, PackageError, Result};

pub const APP_SCHEMA: &str = "chariox.app.v1";
pub const APP_CONTRACT_VERSION: u32 = 1;
pub const RESOURCE_POLICY: &str = "chariox.app.resources.v1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub schema: String,
    pub app_id: String,
    pub version: String,
    pub publisher: Publisher,
    pub sdk_version: String,
    pub app_contract_version: u32,
    pub min_kernel_protocol: u32,
    pub resource_policy: String,
    pub runtime: Runtime,
    pub ui: Ui,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actions: Option<String>,
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migrations: Option<Migrations>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Publisher {
    pub id: String,
    pub key_id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Runtime {
    pub engine: RuntimeEngine,
    pub entry: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuntimeEngine {
    Node,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Ui {
    pub entry: String,
    /// Where Chariox draws the private agent panel beside this App's view by
    /// default (kernel protocol 380). Omitted: at the right. The page can ask
    /// for another placement at runtime; the user's own choice wins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_panel: Option<AgentPanel>,
    /// Whether opening this App focuses an existing window (`single`, default)
    /// or spawns a new window instance (`multiple`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_mode: Option<WindowMode>,
    /// Deep-link route patterns (`chariox-app://<app-id>/<route>`) and optional
    /// external HTTPS URL matchers rendered as rich chips in the Agent Pane.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<UiLinkPattern>,
}

/// First kernel protocol that reads `ui.agentPanel`.
pub const AGENT_PANEL_PROTOCOL: u32 = 380;

/// Maximum deep-link patterns an App manifest may declare under `ui.links`.
pub const MAX_UI_LINK_PATTERNS: usize = 16;
const MAX_UI_LINK_PATTERN_LEN: usize = 256;
const MAX_UI_LINK_TITLE_LEN: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowMode {
    Single,
    Multiple,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiLinkPattern {
    /// Route template relative to `chariox-app://<app-id>`, e.g. `/pull/{owner}/{repo}/{number}`.
    pub route: String,
    /// Optional external HTTPS URL matcher, e.g. `https://github.com/{owner}/{repo}/pull/{number}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external: Option<String>,
    /// Optional short label template shown on the Agent Pane chip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentPanel {
    pub placement: PanelPlacement,
    /// CSS pixels: the panel's width at the left/right/floating or height at the bottom.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PanelPlacement {
    Left,
    Right,
    Bottom,
    Floating,
    InlinePrompt,
    Hidden,
    /// The App shows no agent panel; approvals still reach the user.
    None,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Capabilities {
    #[serde(default)]
    pub network: Vec<NetworkDestination>,
    #[serde(default)]
    pub clipboard: Vec<ClipboardAccess>,
    #[serde(default)]
    pub external_files: Vec<ExternalFileAccess>,
    #[serde(default)]
    pub workflows: Vec<AssetAccess>,
    #[serde(default)]
    pub agents: Vec<AssetAccess>,
    /// Actions the App may take through an event generator connection the
    /// owner grants it (kernel protocol 359). Omitted when empty, so older
    /// manifests and their capability summaries stay byte-identical.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connections: Vec<ConnectionAccess>,
    /// Inbox routes the App may manage for itself inside one connection its
    /// owner grants (kernel protocol 1011). Only the App world 1.1.0 has the
    /// import that uses it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_routing: Option<EventRouting>,
    /// Durable cadence schedules the App may manage against its own incoming
    /// events (kernel protocol 1025). Only the App world 1.1.0 has the import
    /// that uses it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedules: Option<ScheduleAccess>,
    /// Commit and push in a Room's worktree as one of the owner's accounts.
    /// Only the App world 1.1.0 has the import that uses it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceAccess>,
    /// Brokered provider harnesses the App may invoke under OS containment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harnesses: Option<HarnessAccess>,
    /// Kernel-brokered outbound TCP/TLS streams and DNS SRV/MX lookups.
    /// Requires Node broker contract 1.2.0 (`RequiredFeature::TcpTls`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tcp: Option<TcpAccess>,
    /// The provider sign-ins the App offers, each with the only rights it asks
    /// for and the only servers it is used with. Whoever starts one names it by
    /// its id and brings nothing else than the account.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sign_in: Vec<SignIn>,
    /// Voice capabilities the App requires (for example `duplex`). Omitted when
    /// empty so manifests without voice requirements stay byte-identical.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub voice: Vec<VoiceCapability>,
    /// Access to this machine's kernel Camera device service (built-in Camera App).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub device_camera: bool,
    /// Plays songs of a chosen folder and internet stations on this machine (built-in Music App).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub device_sound: bool,
    /// The person's contacts, which the App reads through the kernel and never changes. Omitted when absent, so
    /// older manifests stay byte-identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contacts: Option<ContactsAccess>,
}

/// What an App may do with the person's contacts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContactsAccess {
    Read,
}

impl Capabilities {
    /// A signed way to reach something outside this machine: a website, a mail server, a
    /// connected service, or a push to a remote repository.
    pub fn leaves_the_machine(&self) -> bool {
        !self.network.is_empty()
            || !self.connections.is_empty()
            || self.tcp.is_some()
            || self.workspace.is_some()
    }
}

/// Orthogonal voice capabilities a provider can advertise and an App can require.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VoiceCapability {
    Listen,
    Speak,
    Duplex,
}

/// Containment mode for kernel-brokered in-app harnesses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessScope {
    /// Sandboxed to the App's own private `app_data` directory.
    AppData,
    /// Scoped to owner-approved object-bound folders (`externalFiles: ["user_folder"]`).
    ApprovedFolders,
}

/// Declaration of kernel-brokered provider harnesses an App may launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HarnessAccess {
    pub scope: HarnessScope,
    pub providers: Vec<String>,
}

/// Maximum provider harness names an App may declare.
pub const MAX_HARNESS_PROVIDERS: usize = 8;

/// Outbound TCP/TLS stream and DNS SRV/MX authority declared by a v2 App.
/// The kernel enforces port allowlists, private/loopback blocking, TLS, and
/// exact `(protocol, host, port)` Vault credential binding checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TcpAccess {
    /// Allowed destination TCP ports (sorted, unique, 1..=65535, at most 16).
    pub allowed_ports: Vec<u16>,
    /// Whether the App may connect to user-configured/discovered hostnames.
    #[serde(default)]
    pub allow_dynamic_hosts: bool,
    /// Optional DNS SRV prefixes allowed for `dns.resolve_srv` (e.g. `_imaps._tcp`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dns_srv_prefixes: Vec<String>,
    /// Require TLS on every stream (either direct TLS or via `tcp.upgrade_tls`).
    #[serde(default = "default_true")]
    pub require_tls: bool,
    /// Allow plaintext greeting followed by `tcp.upgrade_tls` (STARTTLS).
    #[serde(default)]
    pub allow_start_tls: bool,
}

/// One provider sign-in of an App (`capabilities.signIn`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignIn {
    pub id: String,
    /// The provider whose page the person signs in on, for example `google`.
    pub provider: String,
    /// The App's label for the account the sign-in connects.
    pub credential: String,
    pub scopes: Vec<String>,
    pub endpoints: Vec<SignInEndpoint>,
}

/// A server a sign-in is used with. TLS always: from the start, or after the
/// greeting with `starttls`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignInEndpoint {
    pub host: String,
    pub port: u16,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub starttls: bool,
}

const MAX_SIGN_INS: usize = 16;
const MAX_SIGN_IN_SCOPES: usize = 16;
const MAX_SIGN_IN_ENDPOINTS: usize = 8;

fn default_true() -> bool {
    true
}

const MAX_TCP_PORTS: usize = 16;
const MAX_DNS_SRV_PREFIXES: usize = 16;

/// Durable cadence schedules an App may register against its own declared
/// incoming events. The kernel keeps the App inside `incoming`, `max_schedules`
/// (capped at 32) and the minimum interval floor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScheduleAccess {
    /// The App's incoming events a schedule may deliver to.
    pub incoming: Vec<String>,
    pub max_schedules: u32,
}

/// Durable schedules one installation may hold, whatever its manifest asks for.
pub const MAX_SCHEDULES: u32 = 32;
const MAX_SCHEDULED_EVENTS: usize = 32;

/// The git actions an App may take in a worktree. They run as the owner's
/// account bound to `credential`, whose destination must be GitHub's API: the
/// kernel pushes to GitHub repositories only, and the App never holds the token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceAccess {
    /// The credential label of one `network` destination.
    pub credential: String,
}

/// The only origin whose account may push: `git` reaches GitHub with the token
/// the owner bound for its API.
pub const WORKSPACE_ACCOUNT_ORIGIN: &str = "https://api.github.com";

/// One event generator (for example `dev.chariox.github`) whose events the App
/// routes to its own declared incoming events. The owner still chooses the
/// connection; the kernel keeps the App inside it and inside `max_routes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EventRouting {
    pub generator: String,
    /// The App's incoming events a route may deliver to.
    pub incoming: Vec<String>,
    pub max_routes: u32,
}

/// Routes one installation may hold, whatever its manifest asks for.
pub const MAX_EVENT_ROUTES: u32 = 200;
const MAX_ROUTED_EVENTS: usize = 32;

/// One event generator (for example `dev.chariox.slack`) and the actions of
/// its reviewed allow-list the App may ask for. The owner still chooses which
/// of their connections, if any, the App may use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectionAccess {
    pub generator: String,
    pub actions: Vec<String>,
}

/// Destinations are exact HTTP(S) origins. Paths, redirects, connected IPs and
/// credential authority are enforced by the kernel broker at request time.
///
/// A destination with a `credential` is reached only through its `routes`: the
/// owner binds an account to the credential label, and the kernel adds that
/// account's Vault value to the request. The App never holds the value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkDestination {
    pub origin: String,
    pub methods: Vec<HttpMethod>,
    /// The label the owner's account binding answers to (for example `github`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<CredentialRoute>,
}

/// One REST call a credentialed destination allows: the method, a path
/// template (`{name}` stands for one path segment) and how much authority it
/// needs. An owner binding that allows less than `safety` refuses the call.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialRoute {
    pub method: HttpMethod,
    pub path: String,
    pub safety: RouteSafety,
    /// Host suffixes (`*.blob.core.windows.net`) a read of this route may be
    /// redirected to, for an answer GitHub keeps on other storage (a job log).
    /// Nothing else is followed, and the account's credential is never sent
    /// to the redirected host.
    #[serde(
        default,
        rename = "redirectHosts",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub redirect_hosts: Vec<String>,
    /// Per-root-field safety policy for a GraphQL `POST` route. When present,
    /// the kernel broker parses every request body before reading the account's
    /// Vault entry or connecting, resolves `operationName`, aliases and root
    /// fragments, and refuses any unlisted root field (never falling back to
    /// `safety`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphql: Option<GraphqlRoute>,
}

/// Root-field allow-list for a GraphQL `POST` route, separated by GraphQL
/// operation type (`query` vs `mutation`). Subscriptions are never allowed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphqlRoute {
    /// Allowed `query` root fields and their required safety.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub queries: BTreeMap<String, RouteSafety>,
    /// Allowed `mutation` root fields and their required safety.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mutations: BTreeMap<String, RouteSafety>,
}

impl GraphqlRoute {
    pub fn max_safety(&self) -> Option<RouteSafety> {
        self.queries
            .values()
            .chain(self.mutations.values())
            .copied()
            .max()
    }

    pub(crate) fn validate(&self, route_safety: RouteSafety) -> Result<()> {
        let total = self.queries.len().saturating_add(self.mutations.len());
        if total == 0 || total > MAX_GRAPHQL_FIELDS {
            return Err(invalid_manifest(
                "graphql routes must declare 1 to 128 root fields",
            ));
        }
        if !self
            .queries
            .keys()
            .chain(self.mutations.keys())
            .all(|name| valid_graphql_field_name(name))
        {
            return Err(invalid_manifest(
                "graphql root field names must be valid non-introspection GraphQL names",
            ));
        }
        if self.max_safety() != Some(route_safety) {
            return Err(invalid_manifest(
                "graphql route safety must equal the highest safety of its declared fields",
            ));
        }
        Ok(())
    }
}

/// Ordered: a binding that allows `Write` also allows `Read`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteSafety {
    Read,
    Write,
    Destructive,
}

/// Routes one destination may declare.
const MAX_CREDENTIAL_ROUTES: usize = 128;
/// Redirect host suffixes one route may declare.
const MAX_REDIRECT_HOSTS: usize = 4;
/// Root fields one GraphQL route may declare across queries and mutations.
const MAX_GRAPHQL_FIELDS: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    Head,
    Post,
    Put,
    Patch,
    Delete,
    Options,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardAccess {
    Read,
    Write,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalFileAccess {
    UserSelected,
    UserFolder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetAccess {
    Select,
    Read,
    Create,
    Update,
    Activate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Migrations {
    pub directory: String,
    pub target_version: u32,
    /// A complete linear migration chain from a clean schema (version zero).
    pub steps: Vec<Migration>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Migration {
    pub from: u32,
    pub to: u32,
    pub entry: String,
}

impl Publisher {
    pub(crate) fn validate(&self) -> Result<()> {
        if !valid_identifier(&self.id)
            || !valid_identifier(&self.key_id)
            || self.name.trim().is_empty()
            || self.name.len() > 256
        {
            return Err(invalid_manifest(
                "publisher identity, keyId and name are required",
            ));
        }
        Ok(())
    }
}

impl AgentPanel {
    pub(crate) fn size_valid(&self) -> bool {
        match (self.placement, self.size) {
            (
                PanelPlacement::None | PanelPlacement::Hidden | PanelPlacement::InlinePrompt,
                Some(_),
            ) => false,
            (_, Some(size)) => (120..=1200).contains(&size),
            (_, None) => true,
        }
    }
}

impl Ui {
    pub(crate) fn validate_links(&self) -> Result<()> {
        if self.links.len() > MAX_UI_LINK_PATTERNS {
            return Err(invalid_manifest("too many ui.links patterns"));
        }
        let mut seen_routes = BTreeSet::new();
        for link in &self.links {
            let route_params = validate_link_route(&link.route)?;
            if !seen_routes.insert(&link.route) {
                return Err(invalid_manifest("ui.links routes must be unique"));
            }
            if let Some(external) = &link.external {
                validate_external_link_matcher(external, &route_params)?;
            }
            if let Some(title) = &link.title {
                let trimmed = title.trim();
                if trimmed.is_empty()
                    || trimmed.len() > MAX_UI_LINK_TITLE_LEN
                    || title.bytes().any(|b| b < 0x20 || b == 0x7f)
                {
                    return Err(invalid_manifest(
                        "ui.links title must be printable text up to 128 bytes",
                    ));
                }
            }
        }
        Ok(())
    }
}

fn validate_link_route(route: &str) -> Result<BTreeSet<String>> {
    if route.is_empty() || route.len() > MAX_UI_LINK_PATTERN_LEN || !route_path(route) {
        return Err(invalid_manifest(
            "ui.links route must be a clean /-prefixed path template without dots, query or fragment",
        ));
    }
    let mut params = BTreeSet::new();
    for segment in route[1..].split('/') {
        if let Some(name) = segment
            .strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
        {
            if name.len() > 32
                || !name.as_bytes()[0].is_ascii_alphabetic()
                || !params.insert(name.to_owned())
            {
                return Err(invalid_manifest(
                    "ui.links route parameters must be unique identifiers up to 32 chars",
                ));
            }
        }
    }
    Ok(params)
}

fn validate_external_link_matcher(external: &str, route_params: &BTreeSet<String>) -> Result<()> {
    if external.is_empty()
        || external.len() > MAX_UI_LINK_PATTERN_LEN
        || !external.starts_with("https://")
        || external.contains('?')
        || external.contains('#')
    {
        return Err(invalid_manifest(
            "ui.links external matcher must be an https:// URL template without query or fragment",
        ));
    }
    let rest = &external["https://".len()..];
    let Some(slash) = rest.find('/') else {
        return Err(invalid_manifest(
            "ui.links external matcher must include a host and /-prefixed path",
        ));
    };
    let host = &rest[..slash];
    let path = &rest[slash..];
    if host.is_empty()
        || host.contains('@')
        || host.contains(':')
        || Url::parse(&format!("https://{host}/")).is_err()
        || !route_path(path)
    {
        return Err(invalid_manifest(
            "ui.links external matcher has an invalid host or path template",
        ));
    }
    let mut seen_params = BTreeSet::new();
    for segment in path[1..].split('/') {
        if let Some(name) = segment
            .strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
        {
            if !seen_params.insert(name) || !route_params.contains(name) {
                return Err(invalid_manifest(
                    "ui.links external matcher parameters must be unique and declared in route",
                ));
            }
        }
    }
    Ok(())
}

impl Capabilities {
    pub(crate) fn validate(&self) -> Result<()> {
        unique(&self.clipboard)?;
        unique(&self.external_files)?;
        unique(&self.workflows)?;
        unique(&self.agents)?;
        unique(&self.voice)?;
        if self.connections.len() > 8 {
            return Err(invalid_manifest("too many connection declarations"));
        }
        let mut generators = BTreeSet::new();
        for connection in &self.connections {
            let name = |value: &str, dot: bool| {
                !value.is_empty()
                    && value.len() <= 128
                    && value.bytes().all(|byte| {
                        byte.is_ascii_lowercase()
                            || byte.is_ascii_digit()
                            || byte == b'-'
                            || byte == b'_'
                            || (dot && byte == b'.')
                    })
            };
            if !name(&connection.generator, true)
                || !generators.insert(&connection.generator)
                || connection.actions.is_empty()
                || connection.actions.len() > 32
                || !connection.actions.iter().all(|action| name(action, true))
            {
                return Err(invalid_manifest(
                    "connections must name distinct generators and their allowed actions",
                ));
            }
            unique(&connection.actions)?;
        }
        if let Some(routing) = &self.event_routing {
            routing.validate()?;
        }
        if let Some(schedules) = &self.schedules {
            schedules.validate()?;
        }
        if let Some(workspace) = &self.workspace {
            let bound = self.network.iter().any(|destination| {
                destination.origin == WORKSPACE_ACCOUNT_ORIGIN
                    && destination.credential.as_deref() == Some(workspace.credential.as_str())
            });
            if !bound {
                return Err(invalid_manifest(
                    "workspace needs the credential label of a network destination at https://api.github.com",
                ));
            }
        }
        if let Some(harnesses) = &self.harnesses {
            harnesses.validate(&self.external_files)?;
        }
        if let Some(tcp) = &self.tcp {
            tcp.validate()?;
        }
        self.validate_sign_ins()?;
        if self.network.len() > 64 {
            return Err(invalid_manifest("too many network destinations"));
        }
        let mut origins = BTreeSet::new();
        for destination in &self.network {
            validate_origin(&destination.origin)?;
            if !origins.insert(&destination.origin) || destination.methods.is_empty() {
                return Err(invalid_manifest(
                    "destinations must be unique and declare allowed methods",
                ));
            }
            unique(&destination.methods)?;
            destination.validate_credential()?;
        }
        Ok(())
    }

    fn validate_sign_ins(&self) -> Result<()> {
        if self.sign_in.is_empty() {
            return Ok(());
        }
        let Some(tcp) = &self.tcp else {
            return Err(invalid_manifest("signIn requires the tcp capability"));
        };
        let label = |text: &str| {
            !text.is_empty()
                && text.len() <= 64
                && text
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        };
        let mut ids = BTreeSet::new();
        for sign_in in &self.sign_in {
            if !label(&sign_in.id)
                || !label(&sign_in.provider)
                || !label(&sign_in.credential)
                || !ids.insert(&sign_in.id)
                || self.sign_in.len() > MAX_SIGN_INS
            {
                return Err(invalid_manifest(
                    "signIn must hold up to 16 entries with unique ids and lowercase labels",
                ));
            }
            unique(&sign_in.scopes)?;
            if sign_in.scopes.is_empty()
                || sign_in.scopes.len() > MAX_SIGN_IN_SCOPES
                || !sign_in.scopes.iter().all(|scope| {
                    !scope.is_empty()
                        && scope.len() <= 256
                        && scope.bytes().all(|b| b.is_ascii_graphic())
                })
            {
                return Err(invalid_manifest("signIn.scopes must hold 1 to 16 rights"));
            }
            unique(&sign_in.endpoints)?;
            if sign_in.endpoints.is_empty()
                || sign_in.endpoints.len() > MAX_SIGN_IN_ENDPOINTS
                || !sign_in.endpoints.iter().all(|endpoint| {
                    server_name(&endpoint.host)
                        && tcp.allowed_ports.contains(&endpoint.port)
                        && (!endpoint.starttls || tcp.allow_start_tls)
                })
            {
                return Err(invalid_manifest(
                    "signIn.endpoints must hold 1 to 8 full server names on tcp.allowedPorts",
                ));
            }
        }
        Ok(())
    }
}

/// A full lowercase DNS name: no address, no wildcard, no single label.
fn server_name(host: &str) -> bool {
    host.len() <= 253
        && host.contains('.')
        && host.bytes().any(|b| b.is_ascii_lowercase())
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

impl Migrations {
    /// `entry_ok` is the schema's rule for what a migration step file is:
    /// JavaScript in v1, a component in v2.
    pub(crate) fn validate(&self, limits: &Limits, entry_ok: fn(&str) -> bool) -> Result<()> {
        validate_path(&self.directory, limits)?;
        if self.directory != "migrations"
            || self.steps.is_empty()
            || self.steps.len() > limits.max_declarations
            || self.steps.len() != self.target_version as usize
        {
            return Err(invalid_manifest(
                "migrations must declare the complete bounded version chain",
            ));
        }
        let mut entries = BTreeSet::new();
        for (index, step) in self.steps.iter().enumerate() {
            validate_path(&step.entry, limits)?;
            if step.from as usize != index
                || step.to as usize != index + 1
                || !step.entry.starts_with("migrations/")
                || !entry_ok(&step.entry)
                || !entries.insert(&step.entry)
            {
                return Err(invalid_manifest(
                    "migration steps must be unique entries ordered from zero to target",
                ));
            }
        }
        Ok(())
    }
}

impl HarnessAccess {
    fn validate(&self, external_files: &[ExternalFileAccess]) -> Result<()> {
        if self.providers.is_empty() || self.providers.len() > MAX_HARNESS_PROVIDERS {
            return Err(invalid_manifest(
                "harnesses must declare 1 to 8 provider names",
            ));
        }
        if !self.providers.iter().all(|provider| {
            !provider.is_empty()
                && provider.len() <= 64
                && provider
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && provider.as_bytes()[0].is_ascii_lowercase()
        }) {
            return Err(invalid_manifest(
                "harness provider names must be lowercase identifiers",
            ));
        }
        unique(&self.providers)?;
        if self.scope == HarnessScope::ApprovedFolders
            && !external_files.contains(&ExternalFileAccess::UserFolder)
        {
            return Err(invalid_manifest(
                "approved_folders harnesses require externalFiles user_folder capability",
            ));
        }
        Ok(())
    }
}

impl TcpAccess {
    fn validate(&self) -> Result<()> {
        if self.allowed_ports.is_empty()
            || self.allowed_ports.len() > MAX_TCP_PORTS
            || self.allowed_ports.contains(&0)
            || self.allowed_ports.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err(invalid_manifest(
                "tcp.allowedPorts must be 1 to 16 sorted, unique non-zero ports",
            ));
        }
        if self.dns_srv_prefixes.len() > MAX_DNS_SRV_PREFIXES
            || !self
                .dns_srv_prefixes
                .iter()
                .all(|prefix| valid_srv_prefix(prefix))
        {
            return Err(invalid_manifest(
                "tcp.dnsSrvPrefixes must contain up to 16 valid _service._proto prefixes",
            ));
        }
        unique(&self.dns_srv_prefixes)?;
        if !self.require_tls {
            return Err(invalid_manifest("tcp.requireTls must be true"));
        }
        Ok(())
    }
}

fn valid_srv_prefix(prefix: &str) -> bool {
    let mut parts = prefix.split('.');
    let Some(service) = parts.next() else {
        return false;
    };
    let Some(proto) = parts.next() else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    let label_ok = |label: &str| {
        label.starts_with('_')
            && label.len() >= 2
            && label.len() <= 32
            && label[1..]
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    label_ok(service) && matches!(proto, "_tcp" | "_udp")
}

impl EventRouting {
    fn validate(&self) -> Result<()> {
        let generator = !self.generator.is_empty()
            && self.generator.len() <= 128
            && self.generator.bytes().all(|byte| {
                byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || matches!(byte, b'-' | b'_' | b'.')
            });
        if !generator
            || self.incoming.is_empty()
            || self.incoming.len() > MAX_ROUTED_EVENTS
            || !self.incoming.iter().all(|name| valid_function_name(name))
            || !(1..=MAX_EVENT_ROUTES).contains(&self.max_routes)
        {
            return Err(invalid_manifest(
                "eventRouting needs a generator, its incoming events and 1 to 200 routes",
            ));
        }
        unique(&self.incoming)
    }
}

impl ScheduleAccess {
    fn validate(&self) -> Result<()> {
        if self.incoming.is_empty()
            || self.incoming.len() > MAX_SCHEDULED_EVENTS
            || !self.incoming.iter().all(|name| valid_function_name(name))
            || !(1..=MAX_SCHEDULES).contains(&self.max_schedules)
        {
            return Err(invalid_manifest(
                "schedules needs its incoming events and 1 to 32 schedules",
            ));
        }
        unique(&self.incoming)
    }
}

impl NetworkDestination {
    fn validate_credential(&self) -> Result<()> {
        let Some(credential) = &self.credential else {
            return if self.routes.is_empty() {
                Ok(())
            } else {
                Err(invalid_manifest("routes need a credential label"))
            };
        };
        let label = !credential.is_empty()
            && credential.len() <= 64
            && credential
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !label
            || !self.origin.starts_with("https://")
            || self.routes.is_empty()
            || self.routes.len() > MAX_CREDENTIAL_ROUTES
        {
            return Err(invalid_manifest(
                "a credential needs a label, an https origin and bounded routes",
            ));
        }
        let mut seen = BTreeSet::new();
        for route in &self.routes {
            if !route_path(&route.path) || !seen.insert((route.method, &route.path)) {
                return Err(invalid_manifest(
                    "credential routes must be unique, exact path templates",
                ));
            }
            if !route.redirect_hosts.is_empty()
                && (route.method != HttpMethod::Get
                    || route.safety != RouteSafety::Read
                    || route.redirect_hosts.len() > MAX_REDIRECT_HOSTS
                    || !route.redirect_hosts.iter().all(|host| redirect_host(host)))
            {
                return Err(invalid_manifest(
                    "redirectHosts belong to a read route and are host suffixes like *.example.com",
                ));
            }
            if let Some(graphql) = &route.graphql {
                if route.method != HttpMethod::Post || !route.redirect_hosts.is_empty() {
                    return Err(invalid_manifest(
                        "graphql field policies belong only to POST routes without redirectHosts",
                    ));
                }
                graphql.validate(route.safety)?;
            }
        }
        let methods: BTreeSet<_> = self.routes.iter().map(|route| route.method).collect();
        if methods != self.methods.iter().copied().collect() {
            return Err(invalid_manifest(
                "a credentialed destination's methods must be the methods of its routes",
            ));
        }
        Ok(())
    }
}

/// `*.example.com`: a wildcard label and a lowercase DNS suffix of at least
/// two labels, so a redirect can never be allowed to a whole top-level domain.
fn redirect_host(pattern: &str) -> bool {
    let Some(suffix) = pattern.strip_prefix("*.") else {
        return false;
    };
    suffix.len() <= 253
        && suffix.split('.').count() >= 2
        && suffix.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// Valid GraphQL `Name` (`/[_A-Za-z][_0-9A-Za-z]*/`), bounded and excluding
/// reserved `__*` introspection names.
fn valid_graphql_field_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 128
        && !name.starts_with("__")
        && (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        && bytes[1..]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
}

/// `/a/{b}/c`: segments are literal or one `{name}`; no query, fragment,
/// encoding, empty or dot segments, so a route names exactly one path shape.
fn route_path(path: &str) -> bool {
    path.len() <= 256
        && path.starts_with('/')
        && path[1..].split('/').all(|segment| {
            let literal = |text: &str| {
                !text.is_empty()
                    && text != "."
                    && text != ".."
                    && text
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
            };
            segment
                .strip_prefix('{')
                .and_then(|rest| rest.strip_suffix('}'))
                .map_or_else(
                    || literal(segment),
                    |inner| {
                        !inner.is_empty()
                            && inner
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    },
                )
        })
}

fn invalid_manifest(message: &'static str) -> PackageError {
    PackageError::new(ErrorCode::InvalidManifest, message)
}

impl Manifest {
    pub fn validate(&self, limits: &Limits) -> Result<()> {
        let invalid = |message| PackageError::new(ErrorCode::InvalidManifest, message);
        if self.schema != APP_SCHEMA {
            return Err(invalid("unsupported manifest schema"));
        }
        if !valid_app_id(&self.app_id) {
            return Err(invalid("appId must be a lowercase reverse-DNS identifier"));
        }
        Version::parse(&self.version).map_err(|_| invalid("version must be SemVer"))?;
        Version::parse(&self.sdk_version).map_err(|_| invalid("sdkVersion must be SemVer"))?;
        if self.app_contract_version == 0
            || self.min_kernel_protocol == 0
            || self.resource_policy.is_empty()
        {
            return Err(invalid(
                "contract, protocol and resource policy are required",
            ));
        }
        self.publisher.validate()?;
        validate_path(&self.runtime.entry, limits)?;
        validate_path(&self.ui.entry, limits)?;
        if !self.runtime.entry.starts_with("runtime/") || !javascript_path(&self.runtime.entry) {
            return Err(invalid("runtime entry must be JavaScript inside runtime/"));
        }
        if !self.ui.entry.starts_with("ui/") || !self.ui.entry.ends_with(".html") {
            return Err(invalid("UI entry must be HTML inside ui/"));
        }
        if let Some(panel) = &self.ui.agent_panel {
            if !matches!(
                panel.placement,
                PanelPlacement::Right | PanelPlacement::Bottom | PanelPlacement::None
            ) {
                return Err(invalid(
                    "ui.agentPanel placements left, floating, inline-prompt and hidden need a v2 App",
                ));
            }
            if !panel.size_valid() || self.min_kernel_protocol < AGENT_PANEL_PROTOCOL {
                return Err(invalid(
                    "ui.agentPanel needs minKernelProtocol 380 and a size of 120 to 1200 CSS pixels (none takes no size)",
                ));
            }
        }
        if self.ui.window_mode.is_some() || !self.ui.links.is_empty() {
            return Err(invalid("ui.windowMode and ui.links need a v2 App"));
        }
        for path in [&self.tools, &self.events, &self.actions]
            .into_iter()
            .flatten()
        {
            validate_path(path, limits)?;
            if !path.starts_with("schemas/") || !path.ends_with(".json") {
                return Err(invalid("declarations must be JSON inside schemas/"));
            }
        }
        self.capabilities.validate()?;
        if self.capabilities.event_routing.is_some() {
            return Err(invalid("eventRouting needs a v2 App"));
        }
        if self.capabilities.schedules.is_some() {
            return Err(invalid("schedules needs a v2 App"));
        }
        if self.capabilities.workspace.is_some() {
            return Err(invalid("workspace needs a v2 App"));
        }
        if self.capabilities.harnesses.is_some()
            || self
                .capabilities
                .external_files
                .contains(&ExternalFileAccess::UserFolder)
        {
            return Err(invalid("harnesses and user_folder need a v2 App"));
        }
        if self.capabilities.tcp.is_some() {
            return Err(invalid("tcp needs a v2 App"));
        }
        if !self.capabilities.voice.is_empty() {
            return Err(invalid("voice needs a v2 App"));
        }
        if self.capabilities.contacts.is_some() {
            return Err(invalid("contacts needs a v2 App"));
        }
        if let Some(migrations) = &self.migrations {
            migrations.validate(limits, javascript_path)?;
        }
        Ok(())
    }

    pub(crate) fn required_paths(&self) -> Vec<&str> {
        let mut paths = vec![self.runtime.entry.as_str(), self.ui.entry.as_str()];
        paths.extend(
            [&self.tools, &self.events, &self.actions]
                .into_iter()
                .flatten()
                .map(String::as_str),
        );
        if let Some(migrations) = &self.migrations {
            paths.extend(migrations.steps.iter().map(|step| step.entry.as_str()));
        }
        paths
    }
}

pub(crate) fn valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        && value
            .bytes()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
}

pub(crate) fn valid_function_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        && value.as_bytes()[0].is_ascii_lowercase()
}

pub(crate) fn valid_app_id(value: &str) -> bool {
    value.len() <= 128
        && value.split('.').count() >= 3
        && value.split('.').all(|part| {
            !part.is_empty()
                && part.as_bytes()[0].is_ascii_lowercase()
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
                && !part.ends_with('-')
        })
}

pub(crate) fn javascript_path(path: &str) -> bool {
    [".js", ".mjs", ".cjs"]
        .iter()
        .any(|suffix| path.ends_with(suffix))
}

pub(crate) fn validate_origin(origin: &str) -> Result<()> {
    let parsed = Url::parse(origin)
        .map_err(|_| PackageError::new(ErrorCode::InvalidManifest, "invalid network origin"))?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || parsed.origin().ascii_serialization() != origin
    {
        return Err(PackageError::new(ErrorCode::InvalidManifest, "network destinations must be canonical exact HTTP(S) origins without paths or credentials"));
    }
    Ok(())
}

fn unique<T: Ord>(values: &[T]) -> Result<()> {
    if values.iter().collect::<BTreeSet<_>>().len() != values.len() {
        return Err(PackageError::new(
            ErrorCode::InvalidManifest,
            "duplicate capability",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod credential_tests {
    use super::*;

    fn destination(routes: &[(HttpMethod, &str, RouteSafety)]) -> NetworkDestination {
        NetworkDestination {
            origin: "https://api.github.com".into(),
            methods: routes
                .iter()
                .map(|route| route.0)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            credential: Some("github".into()),
            routes: routes
                .iter()
                .map(|(method, path, safety)| CredentialRoute {
                    method: *method,
                    path: (*path).into(),
                    safety: *safety,
                    redirect_hosts: Vec::new(),
                    graphql: None,
                })
                .collect(),
        }
    }

    #[test]
    fn a_credentialed_destination_is_a_bounded_set_of_exact_routes() {
        let read = (
            HttpMethod::Get,
            "/repos/{owner}/{repo}/pulls/{number}",
            RouteSafety::Read,
        );
        let merge = (
            HttpMethod::Put,
            "/repos/{owner}/{repo}/pulls/{number}/merge",
            RouteSafety::Destructive,
        );
        destination(&[read, merge]).validate_credential().unwrap();
        assert!(
            RouteSafety::Read < RouteSafety::Write && RouteSafety::Write < RouteSafety::Destructive
        );

        let refused = [
            // Routes without a credential label.
            NetworkDestination {
                credential: None,
                ..destination(&[read])
            },
            // A bearer token over plain HTTP.
            NetworkDestination {
                origin: "http://api.github.com".into(),
                ..destination(&[read])
            },
            // Methods that no route uses.
            NetworkDestination {
                methods: vec![HttpMethod::Get, HttpMethod::Delete],
                ..destination(&[read])
            },
            // A credential with no route at all.
            NetworkDestination {
                routes: Vec::new(),
                ..destination(&[read])
            },
            destination(&[read, read]),
            destination(&[(HttpMethod::Get, "/repos/%2e%2e", RouteSafety::Read)]),
            destination(&[(HttpMethod::Get, "/repos/../x", RouteSafety::Read)]),
            destination(&[(HttpMethod::Get, "/repos?x=1", RouteSafety::Read)]),
            destination(&[(HttpMethod::Get, "/repos/{}", RouteSafety::Read)]),
            destination(&[(HttpMethod::Get, "/repos//x", RouteSafety::Read)]),
            destination(&[(HttpMethod::Get, "repos", RouteSafety::Read)]),
        ];
        for destination in refused {
            assert!(
                destination.validate_credential().is_err(),
                "{destination:?}"
            );
        }
    }

    #[test]
    fn a_read_route_may_name_the_host_suffixes_its_answer_is_redirected_to_and_no_others_may() {
        let logs = "/repos/{owner}/{repo}/actions/jobs/{job_id}/logs";
        let with = |method, safety, hosts: &[&str]| {
            let mut destination = destination(&[(method, logs, safety)]);
            destination.routes[0].redirect_hosts = hosts.iter().map(|h| (*h).into()).collect();
            destination
        };
        with(
            HttpMethod::Get,
            RouteSafety::Read,
            &["*.blob.core.windows.net"],
        )
        .validate_credential()
        .unwrap();
        for hosts in [
            &["blob.core.windows.net"][..],
            &["*.com"],
            &["*"],
            &["*.Blob.core.windows.net"],
            &["*.-x.example.com"],
            &[
                "*.a.example.com",
                "*.b.example.com",
                "*.c.example.com",
                "*.d.example.com",
                "*.e.example.com",
            ],
        ] {
            assert!(
                with(HttpMethod::Get, RouteSafety::Read, hosts)
                    .validate_credential()
                    .is_err(),
                "{hosts:?}"
            );
        }
        // A redirect belongs to a read: a write or a destructive route follows none.
        assert!(with(
            HttpMethod::Post,
            RouteSafety::Write,
            &["*.blob.core.windows.net"]
        )
        .validate_credential()
        .is_err());
        assert!(with(
            HttpMethod::Get,
            RouteSafety::Write,
            &["*.blob.core.windows.net"]
        )
        .validate_credential()
        .is_err());
    }

    #[test]
    fn a_graphql_post_route_declares_bounded_root_fields_matching_its_route_safety() {
        let mut dest = destination(&[(HttpMethod::Post, "/graphql", RouteSafety::Destructive)]);
        dest.routes[0].graphql = Some(GraphqlRoute {
            queries: BTreeMap::from([("repository".into(), RouteSafety::Read)]),
            mutations: BTreeMap::from([
                ("removeLabelsFromLabelable".into(), RouteSafety::Write),
                ("updateRefs".into(), RouteSafety::Destructive),
            ]),
        });
        dest.validate_credential().unwrap();
        let json = serde_json::to_string(&dest.routes[0]).unwrap();
        assert_eq!(
            serde_json::from_str::<CredentialRoute>(&json).unwrap(),
            dest.routes[0]
        );

        // Route without graphql omits the key so existing manifests stay byte-for-byte stable.
        let plain = destination(&[(HttpMethod::Get, "/user", RouteSafety::Read)]);
        assert!(!serde_json::to_string(&plain.routes[0])
            .unwrap()
            .contains("graphql"));

        // Mismatched route safety (understating destructive as write, or overstating read as write).
        let mut under = dest.clone();
        under.routes[0].safety = RouteSafety::Write;
        assert!(under.validate_credential().is_err());

        let mut over = destination(&[(HttpMethod::Post, "/graphql", RouteSafety::Write)]);
        over.routes[0].graphql = Some(GraphqlRoute {
            queries: BTreeMap::from([("viewer".into(), RouteSafety::Read)]),
            mutations: BTreeMap::new(),
        });
        assert!(over.validate_credential().is_err());

        // Non-POST route, empty fields, invalid field name, or introspection field.
        let mut get_gql = destination(&[(HttpMethod::Get, "/graphql", RouteSafety::Read)]);
        get_gql.routes[0].graphql = Some(GraphqlRoute {
            queries: BTreeMap::from([("viewer".into(), RouteSafety::Read)]),
            mutations: BTreeMap::new(),
        });
        assert!(get_gql.validate_credential().is_err());

        for bad in [
            GraphqlRoute::default(),
            GraphqlRoute {
                queries: BTreeMap::from([("__schema".into(), RouteSafety::Read)]),
                mutations: BTreeMap::new(),
            },
            GraphqlRoute {
                queries: BTreeMap::from([("bad-name".into(), RouteSafety::Read)]),
                mutations: BTreeMap::new(),
            },
            GraphqlRoute {
                queries: (0..=MAX_GRAPHQL_FIELDS)
                    .map(|i| (format!("f_{i}"), RouteSafety::Read))
                    .collect(),
                mutations: BTreeMap::new(),
            },
        ] {
            let mut candidate = destination(&[(HttpMethod::Post, "/graphql", RouteSafety::Read)]);
            candidate.routes[0].graphql = Some(bad);
            assert!(candidate.validate_credential().is_err());
        }
    }
}

#[cfg(test)]
mod event_routing_tests {
    use super::*;

    fn routing() -> EventRouting {
        EventRouting {
            generator: "dev.chariox.github".into(),
            incoming: vec!["pull_request".into(), "check_run".into()],
            max_routes: 200,
        }
    }

    fn capabilities(routing: EventRouting) -> Capabilities {
        Capabilities {
            event_routing: Some(routing),
            ..Capabilities::default()
        }
    }

    #[test]
    fn event_routing_names_one_generator_its_incoming_events_and_a_bounded_route_count() {
        capabilities(routing()).validate().unwrap();
        let refused = [
            EventRouting {
                generator: "Dev GitHub".into(),
                ..routing()
            },
            EventRouting {
                incoming: Vec::new(),
                ..routing()
            },
            EventRouting {
                incoming: vec!["pull_request".into(), "pull_request".into()],
                ..routing()
            },
            EventRouting {
                incoming: vec!["Pull Request".into()],
                ..routing()
            },
            EventRouting {
                incoming: (0..33).map(|n| format!("event_{n}")).collect(),
                ..routing()
            },
            EventRouting {
                max_routes: 0,
                ..routing()
            },
            EventRouting {
                max_routes: MAX_EVENT_ROUTES + 1,
                ..routing()
            },
        ];
        for routing in refused {
            assert!(
                capabilities(routing.clone()).validate().is_err(),
                "{routing:?}"
            );
        }
    }

    #[test]
    fn an_app_without_event_routing_keeps_its_manifest_bytes() {
        let json = serde_json::to_string(&Capabilities::default()).unwrap();
        assert!(!json.contains("eventRouting"), "{json}");
        assert!(!json.contains("schedules"), "{json}");
        let routed = serde_json::to_value(capabilities(routing())).unwrap();
        assert_eq!(routed["eventRouting"]["maxRoutes"], 200);
        assert_eq!(routed["eventRouting"]["generator"], "dev.chariox.github");
    }
}

#[cfg(test)]
mod schedules_tests {
    use super::*;

    fn schedules() -> ScheduleAccess {
        ScheduleAccess {
            incoming: vec!["daily_digest".into()],
            max_schedules: MAX_SCHEDULES,
        }
    }

    fn capabilities(schedules: ScheduleAccess) -> Capabilities {
        Capabilities {
            schedules: Some(schedules),
            ..Capabilities::default()
        }
    }

    #[test]
    fn schedules_names_incoming_events_and_a_bounded_schedule_count() {
        capabilities(schedules()).validate().unwrap();
        let refused = [
            ScheduleAccess {
                incoming: Vec::new(),
                ..schedules()
            },
            ScheduleAccess {
                incoming: vec!["daily_digest".into(), "daily_digest".into()],
                ..schedules()
            },
            ScheduleAccess {
                incoming: vec!["Daily Digest".into()],
                ..schedules()
            },
            ScheduleAccess {
                incoming: (0..33).map(|n| format!("tick_{n}")).collect(),
                ..schedules()
            },
            ScheduleAccess {
                max_schedules: 0,
                ..schedules()
            },
            ScheduleAccess {
                max_schedules: MAX_SCHEDULES + 1,
                ..schedules()
            },
        ];
        for access in refused {
            assert!(
                capabilities(access.clone()).validate().is_err(),
                "{access:?}"
            );
        }
    }

    #[test]
    fn schedules_rejects_unknown_fields_and_roundtrips_camel_case() {
        let parsed: Capabilities = serde_json::from_value(serde_json::json!({
            "schedules": {
                "incoming": ["daily_digest"],
                "maxSchedules": 4
            }
        }))
        .unwrap();
        parsed.validate().unwrap();
        let serialized = serde_json::to_value(&parsed).unwrap();
        assert_eq!(
            serialized["schedules"]["incoming"],
            serde_json::json!(["daily_digest"])
        );
        assert_eq!(serialized["schedules"]["maxSchedules"], 4);

        let unknown = serde_json::from_value::<Capabilities>(serde_json::json!({
            "schedules": {
                "incoming": ["daily_digest"],
                "maxSchedules": 4,
                "extraField": true
            }
        }));
        assert!(unknown.is_err());
    }
}

#[cfg(test)]
mod workspace_tests {
    use super::*;

    fn destination(origin: &str, credential: Option<&str>) -> NetworkDestination {
        NetworkDestination {
            origin: origin.into(),
            methods: vec![HttpMethod::Get],
            credential: credential.map(Into::into),
            routes: credential
                .map(|_| CredentialRoute {
                    method: HttpMethod::Get,
                    path: "/user".into(),
                    safety: RouteSafety::Read,
                    redirect_hosts: Vec::new(),
                    graphql: None,
                })
                .into_iter()
                .collect(),
        }
    }

    fn capabilities(network: Vec<NetworkDestination>, credential: &str) -> Capabilities {
        Capabilities {
            network,
            workspace: Some(WorkspaceAccess {
                credential: credential.into(),
            }),
            ..Capabilities::default()
        }
    }

    #[test]
    fn workspace_needs_the_credential_label_of_the_github_api_destination() {
        let github = || destination(WORKSPACE_ACCOUNT_ORIGIN, Some("github"));
        capabilities(vec![github()], "github").validate().unwrap();
        for refused in [
            capabilities(Vec::new(), "github"),
            capabilities(vec![github()], "gitlab"),
            capabilities(vec![destination(WORKSPACE_ACCOUNT_ORIGIN, None)], "github"),
            capabilities(
                vec![destination("https://example.com", Some("github"))],
                "github",
            ),
        ] {
            assert!(refused.validate().is_err(), "{refused:?}");
        }
    }

    #[test]
    fn an_app_without_workspace_keeps_its_manifest_bytes() {
        let json = serde_json::to_string(&Capabilities::default()).unwrap();
        assert!(!json.contains("workspace"), "{json}");
        assert!(!json.contains("harnesses"), "{json}");
    }
}

#[cfg(test)]
mod ui_and_harness_tests {
    use super::*;

    #[test]
    fn ui_without_new_fields_keeps_existing_manifest_bytes() {
        let ui = Ui {
            entry: "ui/index.html".into(),
            agent_panel: None,
            window_mode: None,
            links: Vec::new(),
        };
        let json = serde_json::to_string(&ui).unwrap();
        assert_eq!(json, r#"{"entry":"ui/index.html"}"#);
    }

    #[test]
    fn window_mode_and_agent_pane_placements_round_trip_and_validate_sizes() {
        let parsed: Ui = serde_json::from_str(
            r#"{"entry":"ui/index.html","windowMode":"multiple","agentPanel":{"placement":"inline-prompt"}}"#,
        )
        .unwrap();
        assert_eq!(parsed.window_mode, Some(WindowMode::Multiple));
        assert_eq!(
            parsed.agent_panel.as_ref().map(|p| p.placement),
            Some(PanelPlacement::InlinePrompt)
        );
        assert!(parsed.agent_panel.as_ref().unwrap().size_valid());

        for (placement, size, valid) in [
            (PanelPlacement::Left, Some(320), true),
            (PanelPlacement::Floating, Some(360), true),
            (PanelPlacement::Floating, Some(80), false),
            (PanelPlacement::InlinePrompt, Some(240), false),
            (PanelPlacement::Hidden, Some(240), false),
            (PanelPlacement::Hidden, None, true),
        ] {
            let panel = AgentPanel { placement, size };
            assert_eq!(panel.size_valid(), valid, "{panel:?}");
        }

        let single: WindowMode = serde_json::from_str(r#""single""#).unwrap();
        assert_eq!(single, WindowMode::Single);
        assert_eq!(serde_json::to_string(&single).unwrap(), r#""single""#);
        assert!(serde_json::from_str::<WindowMode>(r#""singleton""#).is_err());
    }

    #[test]
    fn sign_ins_name_full_servers_on_allowed_ports() {
        let base = serde_json::json!({
            "tcp": {"allowedPorts": [465, 993], "allowDynamicHosts": true},
            "signIn": [{
                "id": "google", "provider": "google", "credential": "mail-account",
                "scopes": ["https://mail.google.com/"],
                "endpoints": [{"host": "imap.gmail.com", "port": 993}]
            }]
        });
        let check = |path: &str, value: serde_json::Value| {
            let mut capabilities = base.clone();
            *capabilities.pointer_mut(path).unwrap() = value;
            serde_json::from_value::<Capabilities>(capabilities)
                .unwrap()
                .validate()
                .is_ok()
        };
        assert!(check("/signIn/0/id", "google".into()));
        for (path, value) in [
            ("/tcp", serde_json::Value::Null),
            ("/signIn/0/id", "".into()),
            ("/signIn/0/provider", "Google".into()),
            ("/signIn/0/scopes", serde_json::json!([])),
            ("/signIn/0/scopes/0", "two rights".into()),
            ("/signIn/0/endpoints", serde_json::json!([])),
            ("/signIn/0/endpoints/0/host", "*.gmail.com".into()),
            ("/signIn/0/endpoints/0/host", "127.0.0.1".into()),
            ("/signIn/0/endpoints/0/host", "localhost".into()),
            ("/signIn/0/endpoints/0/port", 25.into()),
        ] {
            assert!(!check(path, value.clone()), "{path} {value}");
        }
        let mut twice = base.clone();
        let entry = twice["signIn"][0].clone();
        twice["signIn"].as_array_mut().unwrap().push(entry);
        assert!(serde_json::from_value::<Capabilities>(twice)
            .unwrap()
            .validate()
            .is_err());
    }

    #[test]
    fn ui_links_validate_routes_https_matchers_and_bound_params() {
        let valid = Ui {
            entry: "ui/index.html".into(),
            agent_panel: None,
            window_mode: Some(WindowMode::Single),
            links: vec![UiLinkPattern {
                route: "/pull/{owner}/{repo}/{number}".into(),
                external: Some("https://github.com/{owner}/{repo}/pull/{number}".into()),
                title: Some("PR #{number}".into()),
            }],
        };
        valid.validate_links().unwrap();

        let invalid_cases = [
            // Relative path without leading slash
            vec![UiLinkPattern {
                route: "pull/{id}".into(),
                external: None,
                title: None,
            }],
            // Path traversal segment
            vec![UiLinkPattern {
                route: "/pull/../secret".into(),
                external: None,
                title: None,
            }],
            // Non-HTTPS external matcher
            vec![UiLinkPattern {
                route: "/pull/{id}".into(),
                external: Some("http://github.com/pull/{id}".into()),
                title: None,
            }],
            // Undeclared param in external matcher
            vec![UiLinkPattern {
                route: "/pull/{owner}".into(),
                external: Some("https://github.com/{owner}/{repo}".into()),
                title: None,
            }],
            // Duplicate routes
            vec![
                UiLinkPattern {
                    route: "/doc/{id}".into(),
                    external: None,
                    title: None,
                },
                UiLinkPattern {
                    route: "/doc/{id}".into(),
                    external: None,
                    title: None,
                },
            ],
            // Too many patterns (> 16)
            (0..=MAX_UI_LINK_PATTERNS)
                .map(|i| UiLinkPattern {
                    route: format!("/item/{i}"),
                    external: None,
                    title: None,
                })
                .collect(),
        ];
        for links in invalid_cases {
            let ui = Ui {
                entry: "ui/index.html".into(),
                agent_panel: None,
                window_mode: None,
                links,
            };
            assert!(ui.validate_links().is_err(), "{ui:?}");
        }
    }

    #[test]
    fn harnesses_capability_enforces_scope_and_user_folder_prerequisite() {
        let app_data = Capabilities {
            harnesses: Some(HarnessAccess {
                scope: HarnessScope::AppData,
                providers: vec!["claude".into(), "codex".into()],
            }),
            ..Capabilities::default()
        };
        app_data.validate().unwrap();

        let approved_without_folder = Capabilities {
            harnesses: Some(HarnessAccess {
                scope: HarnessScope::ApprovedFolders,
                providers: vec!["claude".into()],
            }),
            ..Capabilities::default()
        };
        assert!(approved_without_folder.validate().is_err());

        let approved_with_folder = Capabilities {
            external_files: vec![ExternalFileAccess::UserFolder],
            harnesses: Some(HarnessAccess {
                scope: HarnessScope::ApprovedFolders,
                providers: vec!["claude".into(), "codex".into()],
            }),
            ..Capabilities::default()
        };
        approved_with_folder.validate().unwrap();

        for bad_providers in [
            vec![],
            vec!["Claude".into()],
            vec!["claude".into(), "claude".into()],
            (0..=MAX_HARNESS_PROVIDERS)
                .map(|i| format!("p{i}"))
                .collect(),
        ] {
            let caps = Capabilities {
                harnesses: Some(HarnessAccess {
                    scope: HarnessScope::AppData,
                    providers: bad_providers,
                }),
                ..Capabilities::default()
            };
            assert!(caps.validate().is_err(), "{caps:?}");
        }
    }
}

#[cfg(test)]
mod voice_capability_tests {
    use super::*;

    fn v1_manifest(voice: Vec<VoiceCapability>) -> Manifest {
        Manifest {
            schema: APP_SCHEMA.into(),
            app_id: "com.example.voice-app".into(),
            version: "0.1.0".into(),
            publisher: Publisher {
                id: "example".into(),
                key_id: "key-1".into(),
                name: "Example".into(),
            },
            sdk_version: "0.1.0".into(),
            app_contract_version: 1,
            min_kernel_protocol: 1,
            resource_policy: "default".into(),
            runtime: Runtime {
                engine: RuntimeEngine::Node,
                entry: "runtime/index.mjs".into(),
            },
            ui: Ui {
                entry: "ui/index.html".into(),
                agent_panel: None,
                window_mode: None,
                links: Vec::new(),
            },
            tools: None,
            events: None,
            actions: None,
            capabilities: Capabilities {
                voice,
                ..Capabilities::default()
            },
            migrations: None,
        }
    }

    #[test]
    fn v1_manifest_rejects_voice_capabilities() {
        v1_manifest(Vec::new())
            .validate(&Limits::default())
            .unwrap();
        let error = v1_manifest(vec![VoiceCapability::Duplex])
            .validate(&Limits::default())
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidManifest);
        assert!(
            error.message.contains("voice needs a v2 App"),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn an_app_without_voice_keeps_its_manifest_bytes() {
        let json = serde_json::to_string(&Capabilities::default()).unwrap();
        assert!(!json.contains("voice"), "{json}");
    }

    #[test]
    fn contacts_can_only_be_read_and_only_by_a_v2_app() {
        let json = serde_json::to_string(&Capabilities::default()).unwrap();
        assert!(!json.contains("contacts"), "{json}");
        let read: Capabilities =
            serde_json::from_value(serde_json::json!({ "contacts": "read" })).unwrap();
        assert_eq!(read.contacts, Some(ContactsAccess::Read));
        for more in ["write", "readwrite", ""] {
            let more = serde_json::json!({ "contacts": more });
            assert!(serde_json::from_value::<Capabilities>(more).is_err());
        }
        let mut manifest = v1_manifest(Vec::new());
        manifest.capabilities = read;
        let error = manifest.validate(&Limits::default()).unwrap_err();
        assert!(
            error.message.contains("contacts needs a v2 App"),
            "{error:?}"
        );
    }
}

#[cfg(test)]
mod external_files_tests {
    use super::*;

    #[test]
    fn user_folder_serializes_as_snake_case_and_validates_uniquely() {
        let caps: Capabilities = serde_json::from_value(serde_json::json!({
            "externalFiles": ["user_selected", "user_folder"]
        }))
        .unwrap();
        assert_eq!(
            caps.external_files,
            vec![
                ExternalFileAccess::UserSelected,
                ExternalFileAccess::UserFolder
            ]
        );
        caps.validate().unwrap();
        assert_eq!(
            serde_json::to_value(&caps).unwrap()["externalFiles"],
            serde_json::json!(["user_selected", "user_folder"])
        );

        let folder_only: Capabilities = serde_json::from_value(serde_json::json!({
            "externalFiles": ["user_folder"]
        }))
        .unwrap();
        folder_only.validate().unwrap();

        let duplicate = Capabilities {
            external_files: vec![
                ExternalFileAccess::UserFolder,
                ExternalFileAccess::UserFolder,
            ],
            ..Capabilities::default()
        };
        assert!(duplicate.validate().is_err());
    }
}

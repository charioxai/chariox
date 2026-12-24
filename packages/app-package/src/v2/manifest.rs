use serde::{Deserialize, Serialize};

use super::{agent_actions, display, world::WorldId, AgentActionGroup, AppId, APP_SCHEMA_V2};
use crate::{
    archive::validate_path, Capabilities, ErrorCode, Limits, Migrations, PackageError, Publisher,
    Result, Ui,
};

pub const BROKER_CONTRACT_1_0: &str = "1.0.0";
pub const BROKER_CONTRACT_1_1: &str = "1.1.0";
pub const BROKER_CONTRACT_1_2: &str = "1.2.0";

/// Kernel features a package needs. The kernel states the set it supports; a
/// package whose set is not covered is refused with the missing names, never by
/// a protocol number copied into the package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RequiredFeature {
    WasmComponent,
    NodeV8,
    UiActions,
    AgentPanel,
    Connections,
    DirectedEvents,
    CredentialedHttp,
    EventRouting,
    Schedules,
    Workspace,
    TcpTls,
    Voice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuntimeEngineV2 {
    Wasm,
    Node,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "engine", rename_all = "lowercase", deny_unknown_fields)]
pub enum RuntimeV2 {
    Wasm {
        /// The portable backend component inside `runtime/`. Never a `.cwasm`.
        component: String,
    },
    Node {
        /// The backend entry module inside `runtime/` (`.mjs` or `.js`).
        entry: String,
    },
}

impl RuntimeV2 {
    pub fn engine(&self) -> RuntimeEngineV2 {
        match self {
            Self::Wasm { .. } => RuntimeEngineV2::Wasm,
            Self::Node { .. } => RuntimeEngineV2::Node,
        }
    }

    pub fn entry_path(&self) -> &str {
        match self {
            Self::Wasm { component } => component,
            Self::Node { entry } => entry,
        }
    }

    pub fn wasm_component(&self) -> Option<&str> {
        match self {
            Self::Wasm { component } => Some(component),
            Self::Node { .. } => None,
        }
    }

    pub fn node_entry(&self) -> Option<&str> {
        match self {
            Self::Node { entry } => Some(entry),
            Self::Wasm { .. } => None,
        }
    }
}

/// How the component was built. Informational: backend language is build
/// metadata and never a second compatibility promise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Build {
    pub language: String,
    pub toolchain: String,
    pub sdk_version: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManifestV2 {
    pub schema: String,
    pub app_id: String,
    pub version: String,
    /// Human name for lists and windows; `appId` stays the identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Bundle path of a small PNG or SVG shown beside the name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub publisher: Publisher,
    pub app_contract_version: u32,
    pub resource_policy: String,
    /// Exact WIT world for `runtime.engine == "wasm"`, for example `chariox:app/app@1.0.0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world: Option<String>,
    /// Broker contract version (`"1.0.0"` or `"1.1.0"`) for `runtime.engine == "node"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub broker_contract: Option<String>,
    /// Exactly the features the content below needs (see `derive_features`).
    pub required_features: Vec<RequiredFeature>,
    /// Only these signed tool names may be replayed once after instance loss.
    /// Omission means no automatic replay, including for read effects.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub idempotent_tools: Vec<String>,
    pub runtime: RuntimeV2,
    pub build: Build,
    /// Optional UI entry; omitted for headless/background Apps without a view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<Ui>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<String>,
    /// Backend actions with critical validation and protected effect routes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actions: Option<String>,
    /// The signed UI action manifest agents run through the view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_actions: Option<String>,
    /// What the actions agents can use do, in groups a person can switch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_actions: Vec<AgentActionGroup>,
    #[serde(default)]
    pub capabilities: Capabilities,
    /// Compiled migration components (WASM) or migration modules (Node).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migrations: Option<Migrations>,
}

impl ManifestV2 {
    /// The features this content needs; `requiredFeatures` must equal them so a
    /// package cannot understate what it uses.
    pub fn derive_features(&self) -> Vec<RequiredFeature> {
        let mut features = vec![match self.runtime {
            RuntimeV2::Wasm { .. } => RequiredFeature::WasmComponent,
            RuntimeV2::Node { .. } => RequiredFeature::NodeV8,
        }];
        features.extend(self.ui_actions.as_ref().map(|_| RequiredFeature::UiActions));
        features.extend(
            self.ui
                .as_ref()
                .and_then(|ui| ui.agent_panel.as_ref())
                .map(|_| RequiredFeature::AgentPanel),
        );
        if !self.capabilities.connections.is_empty() {
            features.push(RequiredFeature::Connections);
        }
        features.extend(
            self.events
                .as_ref()
                .map(|_| RequiredFeature::DirectedEvents),
        );
        if self
            .capabilities
            .network
            .iter()
            .any(|destination| destination.credential.is_some())
        {
            features.push(RequiredFeature::CredentialedHttp);
        }
        if self.capabilities.event_routing.is_some() {
            features.push(RequiredFeature::EventRouting);
        }
        if self.capabilities.schedules.is_some() {
            features.push(RequiredFeature::Schedules);
        }
        if self.capabilities.workspace.is_some() {
            features.push(RequiredFeature::Workspace);
        }
        if self.capabilities.tcp.is_some() {
            features.push(RequiredFeature::TcpTls);
        }
        if !self.capabilities.voice.is_empty() {
            features.push(RequiredFeature::Voice);
        }
        features.sort_unstable();
        features
    }

    pub fn validate(&self, limits: &Limits) -> Result<()> {
        let invalid = |message| PackageError::new(ErrorCode::InvalidManifest, message);
        if self.schema != APP_SCHEMA_V2 {
            return Err(invalid("unsupported manifest schema"));
        }
        AppId::parse(&self.app_id)?;
        semver::Version::parse(&self.version).map_err(|_| invalid("version must be SemVer"))?;
        if self.app_contract_version == 0 || self.resource_policy.is_empty() {
            return Err(invalid("contract and resource policy are required"));
        }
        self.publisher.validate()?;
        if let Some(name) = &self.display_name {
            display::validate_display_name(name)?;
        }
        if let Some(icon) = &self.icon {
            display::validate_icon_path(icon, limits)?;
        }
        if self.idempotent_tools.len() > limits.max_declarations
            || self
                .idempotent_tools
                .windows(2)
                .any(|names| names[0] >= names[1])
            || self
                .idempotent_tools
                .iter()
                .any(|name| !crate::manifest::valid_function_name(name))
        {
            return Err(invalid(
                "idempotentTools must contain sorted, unique tool names",
            ));
        }
        let needs_1_1 = self.capabilities.event_routing.is_some()
            || self.capabilities.schedules.is_some()
            || self.capabilities.workspace.is_some();
        let needs_1_2 = self.capabilities.tcp.is_some();
        match &self.runtime {
            RuntimeV2::Wasm { component } => {
                if self.broker_contract.is_some() {
                    return Err(invalid("wasm runtime must not specify brokerContract"));
                }
                if needs_1_2 {
                    return Err(invalid("tcp capability requires runtime.engine = \"node\""));
                }
                let world = self
                    .world
                    .as_deref()
                    .ok_or_else(|| invalid("wasm runtime requires world"))?;
                WorldId::parse(world)?;
                if needs_1_1 && world != super::APP_WORLD_1_1 {
                    return Err(invalid(
                        "eventRouting, schedules and workspace need the App world chariox:app/app@1.1.0",
                    ));
                }
                validate_path(component, limits)?;
                if !component.starts_with("runtime/") || !component.ends_with(".wasm") {
                    return Err(invalid(
                        "runtime component must be a .wasm file inside runtime/",
                    ));
                }
            }
            RuntimeV2::Node { entry } => {
                if self.world.is_some() {
                    return Err(invalid("node runtime must not specify world"));
                }
                let contract = self
                    .broker_contract
                    .as_deref()
                    .ok_or_else(|| invalid("node runtime requires brokerContract"))?;
                if ![
                    BROKER_CONTRACT_1_0,
                    BROKER_CONTRACT_1_1,
                    BROKER_CONTRACT_1_2,
                ]
                .contains(&contract)
                {
                    return Err(invalid("brokerContract must be 1.0.0, 1.1.0, or 1.2.0"));
                }
                if needs_1_2 && contract != BROKER_CONTRACT_1_2 {
                    return Err(invalid("tcp capability needs brokerContract 1.2.0"));
                }
                if needs_1_1 && ![BROKER_CONTRACT_1_1, BROKER_CONTRACT_1_2].contains(&contract) {
                    return Err(invalid(
                        "eventRouting, schedules and workspace need brokerContract 1.1.0 or newer",
                    ));
                }
                validate_path(entry, limits)?;
                if !entry.starts_with("runtime/")
                    || !(entry.ends_with(".mjs") || entry.ends_with(".js"))
                {
                    return Err(invalid(
                        "runtime entry must be a .mjs or .js file inside runtime/",
                    ));
                }
            }
        }
        if self.required_features != self.derive_features() {
            return Err(invalid(
                "requiredFeatures must list exactly the features the package uses, sorted",
            ));
        }
        if let Some(ui) = &self.ui {
            validate_path(&ui.entry, limits)?;
            if !ui.entry.starts_with("ui/") || !ui.entry.ends_with(".html") {
                return Err(invalid("UI entry must be HTML inside ui/"));
            }
            if ui
                .agent_panel
                .as_ref()
                .is_some_and(|panel| !panel.size_valid())
            {
                return Err(invalid(
                    "ui.agentPanel needs a size of 120 to 1200 CSS pixels (none/hidden/inline-prompt take no size)",
                ));
            }
            ui.validate_links()?;
        } else if self.ui_actions.is_some() {
            return Err(invalid("uiActions requires a ui entry"));
        }
        let language_ok = !self.build.language.is_empty()
            && self.build.language.len() <= 32
            && self
                .build
                .language
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-');
        let toolchain_ok = !self.build.toolchain.is_empty()
            && self.build.toolchain.len() <= 128
            && self.build.toolchain.bytes().all(|c| (32..127).contains(&c));
        if !language_ok || !toolchain_ok || semver::Version::parse(&self.build.sdk_version).is_err()
        {
            return Err(invalid(
                "build needs a language, a toolchain and a SemVer sdkVersion",
            ));
        }
        agent_actions::validate_groups(&self.agent_actions, limits)?;
        for path in self.declaration_paths() {
            validate_path(path, limits)?;
            if !path.starts_with("schemas/") || !path.ends_with(".json") {
                return Err(invalid("declarations must be JSON inside schemas/"));
            }
        }
        self.capabilities.validate()?;
        if let Some(migrations) = &self.migrations {
            match self.runtime {
                RuntimeV2::Wasm { .. } => {
                    migrations.validate(limits, |entry| entry.ends_with(".wasm"))?;
                }
                RuntimeV2::Node { .. } => {
                    migrations.validate(limits, |entry| {
                        entry.ends_with(".mjs") || entry.ends_with(".js")
                    })?;
                }
            }
        }
        Ok(())
    }

    fn declaration_paths(&self) -> impl Iterator<Item = &str> {
        [&self.tools, &self.events, &self.actions, &self.ui_actions]
            .into_iter()
            .flatten()
            .map(String::as_str)
    }

    pub(crate) fn required_paths(&self) -> Vec<&str> {
        let mut paths = vec![self.runtime.entry_path()];
        if let Some(ui) = &self.ui {
            paths.push(ui.entry.as_str());
        }
        paths.extend(self.declaration_paths());
        paths.extend(self.icon.as_deref());
        if let Some(migrations) = &self.migrations {
            paths.extend(migrations.steps.iter().map(|step| step.entry.as_str()));
        }
        paths
    }
}

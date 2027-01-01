//! Verified App declarations projected into the kernel's existing runtime MCP.
//!
//! A catalog and a schema-valid call are not an authorization grant. The kernel
//! must resolve the authenticated provider run, current binding and operation
//! policy before using this component, through the same path used by App views.

mod invocation;
mod payload;

use chariox_app_package::{ActionDeclaration, Limits, VerifiedApp};
pub use invocation::{
    is_context_id, Actor, CallerContext, OwnedValidatedToolCall, ValidatedToolCall,
};
use jsonschema::JSONSchema;
use rusqlite::Transaction;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

use crate::{
    installation::{
        ReleaseMetadata, StageTrustBinding, VerifiedInstallCandidate, VerifiedStageError,
    },
    publisher_trust::TrustedPublisherSnapshot,
};

pub const MAX_TOOL_NAME_BYTES: usize = 64;
pub const MAX_CALL_BYTES: usize = 512 * 1024;
pub const MAX_CALL_NODES: usize = 32_768;

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("app_catalog_provenance")]
    Provenance,
    #[error("app_catalog_stale")]
    Stale,
    #[error("app_catalog_invalid")]
    Invalid,
    #[error("app_catalog_schema")]
    Schema,
    #[error("app_catalog_name_collision")]
    NameCollision,
    #[error("app_catalog_unknown_tool")]
    UnknownTool,
    /// Its text is what a caller (an agent or a view) reads after
    /// `INVALID_INPUT`, so it is a sentence, not an internal context name.
    #[error("The input does not match the tool's declared input schema")]
    Input,
    #[error("app_catalog_output")]
    Output,
    #[error("app_catalog_limit")]
    Limit,
    #[error("app_catalog_deadline")]
    Deadline,
    #[error("app_catalog_response")]
    Response,
    #[error("app_catalog_worker_error")]
    Worker(crate::wire::RemoteError),
    #[error("app_catalog_admission")]
    Admission(#[from] VerifiedStageError),
}
pub type Result<T> = std::result::Result<T, CatalogError>;

/// Trusted descriptive metadata. Only `name`, `description`, and `input_schema`
/// are projected to RuntimeToolSpec. An action is policy input, not permission.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    pub name: String,
    pub local_name: String,
    pub app_id: String,
    pub installation_id: String,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
    pub action: Option<ActionDeclaration>,
}

struct CompiledTool {
    spec: ToolSpec,
    input: JSONSchema,
    output: Option<JSONSchema>,
}

/// Built once from an offline-verified package and its exact enrolled signer.
/// Current installation and signer admission are checked separately on every
/// use; holding this object does not keep a revoked installation running.
pub struct AppCatalog {
    binding: StageTrustBinding,
    trust: TrustedPublisherSnapshot,
    release: ReleaseMetadata,
    tools: BTreeMap<String, CompiledTool>,
    clipboard_write: bool,
    leaves_the_machine: bool,
    ui_actions: Vec<chariox_app_package::v2::UiActionDeclaration>,
    agent_actions: Vec<chariox_app_package::v2::AgentActionGroup>,
}

impl AppCatalog {
    pub fn compile(
        package: &impl VerifiedApp,
        binding: &StageTrustBinding,
        trust: &TrustedPublisherSnapshot,
    ) -> Result<Self> {
        let candidate = VerifiedInstallCandidate::from_verified(package, trust)?;
        let signer = trust.publisher();
        if binding.package_digest() != package.package_digest()
            || binding.publisher_id() != signer.publisher_id
            || binding.key_id() != signer.key_id
            || binding.trust_revision() != trust.revision()
            || binding.public_key_fingerprint()
                != format!("sha256:{:x}", Sha256::digest(signer.public_key.as_bytes()))
        {
            return Err(CatalogError::Provenance);
        }
        let limits = Limits::default();
        let declarations = package.declarations();
        if declarations.tools.len() > limits.max_declarations {
            return Err(CatalogError::Limit);
        }
        let agent_actions = package.agent_actions();
        let display_name = candidate.release_metadata().display_name.as_deref();
        let mut tools = BTreeMap::new();
        for declaration in &declarations.tools {
            let name = tool_name(&binding.token().installation_id, &declaration.name);
            let action = declaration
                .action
                .as_ref()
                .map(|name| {
                    declarations
                        .actions
                        .iter()
                        .find(|action| action.name == *name)
                        .cloned()
                        .ok_or(CatalogError::Provenance)
                })
                .transpose()?;
            let group = chariox_app_package::v2::group_of(&agent_actions, &declaration.name);
            let spec = ToolSpec {
                name: name.clone(),
                local_name: declaration.name.clone(),
                app_id: package.manifest().app_id.clone(),
                installation_id: binding.token().installation_id.clone(),
                description: match (display_name, group) {
                    (Some(app), Some(group)) => {
                        format!("{app} / {}. {}", group.name, declaration.description)
                    }
                    (Some(app), None) => format!("{app}. {}", declaration.description),
                    (None, _) => format!(
                        "{} / {} (installation {}). {}",
                        package.manifest().app_id,
                        declaration.name,
                        binding.token().installation_id,
                        declaration.description
                    ),
                },
                input_schema: declaration.input_schema.clone(),
                output_schema: declaration.output_schema.clone(),
                action,
            };
            let input = chariox_app_package::compile_schema(&spec.input_schema, true, &limits)
                .map_err(|_| CatalogError::Schema)?;
            let output = spec
                .output_schema
                .as_ref()
                .map(|schema| {
                    chariox_app_package::compile_schema(schema, false, &limits)
                        .map_err(|_| CatalogError::Schema)
                })
                .transpose()?;
            if tools
                .insert(
                    name,
                    CompiledTool {
                        spec,
                        input,
                        output,
                    },
                )
                .is_some()
            {
                return Err(CatalogError::NameCollision);
            }
        }
        Ok(Self {
            binding: binding.clone(),
            trust: trust.clone(),
            release: candidate.release_metadata().clone(),
            tools,
            ui_actions: package.ui_actions(),
            agent_actions,
            leaves_the_machine: package.manifest().capabilities.leaves_the_machine(),
            clipboard_write: package
                .manifest()
                .capabilities
                .clipboard
                .contains(&chariox_app_package::ClipboardAccess::Write),
        })
    }

    /// Use the kernel writer's current transaction, not a cached discovery
    /// snapshot. The worker actor must fence already admitted work on changes.
    pub fn require_current(
        &self,
        transaction: &Transaction<'_>,
        trusted_owner: &str,
    ) -> Result<()> {
        let active = self
            .binding
            .require_active(transaction, trusted_owner, &self.trust)?;
        if active.release != self.release {
            return Err(CatalogError::Stale);
        }
        Ok(())
    }

    /// Admission for a migrating worker of the still-pending stage: the stage
    /// is current under its exact signer. The state store checks the rest
    /// (quiesced for this update, a migration open for its generation).
    pub fn require_staged(&self, transaction: &Transaction<'_>, trusted_owner: &str) -> Result<()> {
        self.binding
            .require_current(transaction, trusted_owner, &self.trust)?;
        Ok(())
    }

    /// Signed declarations; invocation still requires the agent's current grant.
    pub fn ui_actions(&self) -> &[chariox_app_package::v2::UiActionDeclaration] {
        &self.ui_actions
    }

    /// The name a person knows the App by.
    pub fn app_name(&self) -> &str {
        self.release
            .display_name
            .as_deref()
            .unwrap_or(&self.release.app_id)
    }

    /// What the App says its actions do, in the developer's order.
    pub fn agent_actions(&self) -> &[chariox_app_package::v2::AgentActionGroup] {
        &self.agent_actions
    }

    pub fn installation_id(&self) -> &str {
        &self.binding.token().installation_id
    }
    pub fn generation(&self) -> u64 {
        self.binding.token().generation
    }
    pub fn catalog_digest(&self) -> &str {
        &self.release.catalog_digest
    }

    pub fn package_digest(&self) -> &str {
        &self.release.package_digest
    }

    /// Signed declaration only; the kernel still requires human acceptance.
    pub fn allows_clipboard_write(&self) -> bool {
        self.clipboard_write
    }

    /// Whether the App signed a way to reach something outside this machine.
    pub fn leaves_the_machine(&self) -> bool {
        self.leaves_the_machine
    }

    /// Discovery data only. Call require_current before publication and then
    /// again at invocation: provider catalogs can remain visible after revoke.
    pub fn tools(&self) -> impl Iterator<Item = &ToolSpec> {
        self.tools.values().map(|tool| &tool.spec)
    }

    pub fn tool(&self, name: &str) -> Option<&ToolSpec> {
        self.tools.get(name).map(|tool| &tool.spec)
    }

    /// Check the complete runtime MCP namespace, including fixed tools, remote
    /// projections and other bound Apps. Hash names are never assumed unique.
    pub fn check_names<'a>(&self, occupied: impl IntoIterator<Item = &'a str>) -> Result<()> {
        let occupied: BTreeSet<_> = occupied.into_iter().collect();
        if self
            .tools
            .keys()
            .any(|name| occupied.contains(name.as_str()))
        {
            return Err(CatalogError::NameCollision);
        }
        Ok(())
    }
}

/// Whether `name` is the runtime name of one of `installation`'s tools, so a
/// caller can recognize a tool while its catalog is withdrawn (an update is
/// replacing the App). A local name longer than the kept prefix is not
/// recognized.
pub fn is_installation_tool_name(name: &str, installation: &str) -> bool {
    name.strip_prefix("app_")
        .and_then(|rest| rest.rsplit_once('_'))
        .is_some_and(|(local, _)| {
            !local.is_empty()
                && local.len() <= 27
                && local.as_bytes()[0].is_ascii_lowercase()
                && local
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
                && tool_name(installation, local) == name
        })
}

fn tool_name(installation: &str, local: &str) -> String {
    // Names are transport identifiers, not an encoded authority or an App
    // ontology. Verified local names are ASCII; the full identity is hashed.
    let mut hash = Sha256::new();
    hash.update(b"chariox.app-tool-name.v1\0");
    for part in [installation.as_bytes(), local.as_bytes()] {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    let digest = format!("{:x}", hash.finalize());
    format!("app_{}_{}", &local[..local.len().min(27)], &digest[..32])
}

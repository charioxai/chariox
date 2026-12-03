//! AV6 Desktop App Vault field-handle fill broker and kernel model-observation masking.
//!
//! Enforces the single Vault invariant from `AGENTS.md` ("Secrets and agents"):
//! - Never hand a Vault-resolved value to the model on its own.
//! - Keep Vault-filled fields masked in model-visible `view_snapshot`, tool results,
//!   history, logs, and traces while delivering the real value strictly over the
//!   owner-authenticated trusted Desktop chrome channel.
//! - Record filling-agent actor attribution (`filling_agent_id`, `claimed_agent_input`)
//!   so App backend submission handlers run with the right actor attribution.
//! - Never block or slow benign agent workflows or the owner's own view.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Canonical placeholder substituted in all model-visible observations for Vault-filled values.
pub const VAULT_MASK_PLACEHOLDER: &str = "[masked:vault]";
/// Maximum active field handles registered for one App view.
pub const MAX_HANDLES_PER_VIEW: usize = 64;
/// Minimum secret byte length before raw/encoded echo variants are added to the non-provenance
/// substring scrubber. Short secrets (e.g. a 1-digit PIN `"7"`) are masked strictly by fill
/// provenance (field handle, registered field name, or Vault-marked field metadata) so ordinary
/// unrelated fields, text, and JSON keys are never rewritten.
pub const MIN_RAW_ECHO_MASK_BYTES: usize = 6;

/// Typed errors returned by the AV6 Desktop App Vault broker.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppViewVaultError {
    #[error("INVALID_FIELD_HANDLE: {0}")]
    InvalidField(String),
    #[error("HANDLE_LIMIT_EXCEEDED: view reached maximum of {max} registered field handles")]
    HandleLimitExceeded { max: usize },
    #[error("UNKNOWN_FIELD_HANDLE: field handle is not registered")]
    UnknownFieldHandle,
    #[error("APP_VIEW_STALE: field handle belongs to a superseded generation {handle_generation} (active {active_generation})")]
    StaleGeneration {
        handle_generation: u64,
        active_generation: u64,
    },
    #[error("FOREIGN_OWNER: only the authenticated view owner may deliver a Vault fill")]
    ForeignOwner,
    #[error("INVALID_SECRET: Vault fill value must not be empty")]
    InvalidSecret,
}

impl AppViewVaultError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidField(_) => "INVALID_FIELD_HANDLE",
            Self::HandleLimitExceeded { .. } => "HANDLE_LIMIT_EXCEEDED",
            Self::UnknownFieldHandle => "UNKNOWN_FIELD_HANDLE",
            Self::StaleGeneration { .. } => "APP_VIEW_STALE",
            Self::ForeignOwner => "FOREIGN_OWNER",
            Self::InvalidSecret => "INVALID_SECRET",
        }
    }
}

/// Scope binding an App view instance to its owner, installation, opaque view ID, and generation.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AppViewVaultScope {
    pub owner_id: String,
    pub installation_id: String,
    pub view_id: String,
    pub generation: u64,
}

impl AppViewVaultScope {
    fn view_key(&self) -> ViewKey {
        ViewKey {
            owner_id: self.owner_id.clone(),
            installation_id: self.installation_id.clone(),
            view_id: self.view_id.clone(),
        }
    }

    pub fn mask_scope_key(&self) -> VaultMaskScopeKey {
        VaultMaskScopeKey {
            owner_id: self.owner_id.clone(),
            installation_id: self.installation_id.clone(),
            view_id: self.view_id.clone(),
        }
    }
}

/// Key indexing the active model-observation masking table for one App view across generations.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VaultMaskScopeKey {
    pub owner_id: String,
    pub installation_id: String,
    pub view_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ViewKey {
    owner_id: String,
    installation_id: String,
    view_id: String,
}

/// Kind of sensitive input registered by the trusted Desktop view host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultFieldKind {
    Password,
    ApiToken,
    PaymentSecret,
    GenericSecret,
}

/// Opaque field handle returned to the App view and agent tool surface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredFieldHandle {
    pub field_handle: String,
    pub owner_id: String,
    pub installation_id: String,
    pub view_id: String,
    pub generation: u64,
    pub field_name: String,
    pub field_kind: VaultFieldKind,
}

/// Actor attribution recorded whenever a Vault fill enters an App view field.
/// Ensures App backend submission handlers run as the filling agent (`claimed_agent_input: true`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldFillAttribution {
    pub field_handle: String,
    pub field_name: String,
    pub vault_credential_id: String,
    pub filling_agent_id: Option<String>,
    pub claimed_agent_input: bool,
    pub generation: u64,
}

/// Request to resolve and deliver a Vault value into a registered App view field handle.
#[derive(Clone)]
pub struct OwnerVaultFillRequest<'a> {
    pub owner_id: &'a str,
    pub field_handle: &'a str,
    pub vault_credential_id: &'a str,
    pub resolved_secret_value: &'a str,
    pub filling_agent_id: Option<&'a str>,
}

/// Payload strictly for the owner-authenticated trusted Desktop chrome channel.
/// Custom `Debug` masks `secret_value` so it never leaks into logs or panic traces.
#[derive(Clone, PartialEq, Eq)]
pub struct OwnerChromeFillPayload {
    pub field_handle: String,
    pub view_id: String,
    pub installation_id: String,
    pub generation: u64,
    pub field_name: String,
    secret_value: String,
    pub attribution: FieldFillAttribution,
}

impl OwnerChromeFillPayload {
    /// Returns the resolved Vault value strictly for owner-authenticated Desktop chrome delivery.
    pub fn secret_value(&self) -> &str {
        &self.secret_value
    }
}

impl fmt::Debug for OwnerChromeFillPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwnerChromeFillPayload")
            .field("field_handle", &self.field_handle)
            .field("view_id", &self.view_id)
            .field("installation_id", &self.installation_id)
            .field("generation", &self.generation)
            .field("field_name", &self.field_name)
            .field("secret_value", &VAULT_MASK_PLACEHOLDER)
            .field("attribution", &self.attribution)
            .finish()
    }
}

/// Model-visible receipt returned in tool results — NEVER contains the Vault secret value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelVisibleFillReceipt {
    pub inserted: bool,
    pub field_handle: String,
    pub field_name: String,
    pub masked_placeholder: String,
    pub claimed_agent_input: bool,
    pub filling_agent_id: Option<String>,
}

/// Split delivery returned by [`ClientAppViewVaultRegistry::resolve_fill_for_owner_delivery`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultFillDelivery {
    pub owner_chrome_payload: OwnerChromeFillPayload,
    pub model_tool_result: ModelVisibleFillReceipt,
}

/// Explicit field provenance carried from an action invocation's Vault-filled inputs/handles
/// to its result and error boundary so even value-only backend errors (e.g. `"Rejected value: 4829"`)
/// mask the exact filled secret token without affecting unrelated views or non-Vault invocations.
#[derive(Default, Clone, PartialEq, Eq)]
pub struct InvocationVaultProvenance {
    records: Vec<FilledFieldRecord>,
}

impl InvocationVaultProvenance {
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

impl fmt::Debug for InvocationVaultProvenance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fields: Vec<(&str, &str)> = self
            .records
            .iter()
            .map(|r| (r.field_handle.as_str(), r.field_name.as_str()))
            .collect();
        f.debug_struct("InvocationVaultProvenance")
            .field("fields", &fields)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
struct FilledFieldRecord {
    field_handle: String,
    field_name: String,
    /// Exact resolved Vault secret value, kept strictly inside the kernel so provenance-scoped
    /// masking verifies that a field-name match actually carries the filled secret instead of
    /// clobbering unrelated values that happen to share the same field name.
    secret_value: String,
}

#[derive(Default, Clone)]
struct VaultScopeProvenance {
    /// Per-fill provenance records binding `(field_handle, field_name, secret_value)`.
    records: Vec<FilledFieldRecord>,
    /// Echo variants (raw, JSON-escaped, URL-encoded, base64) ONLY for non-trivial secrets
    /// (`len >= MIN_RAW_ECHO_MASK_BYTES`).
    nontrivial_variants: Vec<String>,
}

impl VaultScopeProvenance {
    fn is_empty(&self) -> bool {
        self.records.is_empty() && self.nontrivial_variants.is_empty()
    }

    fn merge_from(&mut self, other: &Self) {
        for record in &other.records {
            if !self.records.contains(record) {
                self.records.push(record.clone());
            }
        }
        for variant in &other.nontrivial_variants {
            if !self.nontrivial_variants.contains(variant) {
                self.nontrivial_variants.push(variant.clone());
            }
        }
        self.nontrivial_variants
            .sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    }
}

#[derive(Default)]
struct VaultRegistryInner {
    active_generations: HashMap<ViewKey, u64>,
    handles: HashMap<String, RegisteredFieldHandle>,
    attributions: HashMap<String, FieldFillAttribution>,
    /// Provenance-scoped masking records per view scope.
    mask_provenance: HashMap<VaultMaskScopeKey, VaultScopeProvenance>,
}

/// Kernel registry managing AV6 Desktop App Vault field handles, generation fences,
/// filling-agent attribution, and deterministic model-observation masking.
#[derive(Clone, Default)]
pub struct ClientAppViewVaultRegistry {
    inner: Arc<Mutex<VaultRegistryInner>>,
}

impl ClientAppViewVaultRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a Vault-fillable field handle bound to `(owner, installation, view_id, generation)`.
    ///
    /// If `scope.generation` is newer than the previously seen generation for this view,
    /// older generation handles are automatically fenced as stale. If `scope.generation`
    /// is older than the already active generation, registration is refused with `APP_VIEW_STALE`.
    pub fn register_field_handle(
        &self,
        scope: &AppViewVaultScope,
        field_name: &str,
        field_kind: VaultFieldKind,
    ) -> Result<RegisteredFieldHandle, AppViewVaultError> {
        validate_scope(scope)?;
        let field_name = field_name.trim();
        if field_name.is_empty()
            || field_name.len() > 128
            || field_name.chars().any(char::is_control)
        {
            return Err(AppViewVaultError::InvalidField(
                "field_name must be 1..=128 non-control characters".to_string(),
            ));
        }

        let mut inner = self.inner.lock().expect("app view vault registry poisoned");
        let vkey = scope.view_key();
        if let Some(&active_gen) = inner.active_generations.get(&vkey) {
            if scope.generation < active_gen {
                return Err(AppViewVaultError::StaleGeneration {
                    handle_generation: scope.generation,
                    active_generation: active_gen,
                });
            }
            if scope.generation > active_gen {
                inner
                    .active_generations
                    .insert(vkey.clone(), scope.generation);
            }
        } else {
            inner
                .active_generations
                .insert(vkey.clone(), scope.generation);
        }

        let count_for_view = inner
            .handles
            .values()
            .filter(|h| {
                h.owner_id == scope.owner_id
                    && h.installation_id == scope.installation_id
                    && h.view_id == scope.view_id
                    && h.generation == scope.generation
            })
            .count();
        if count_for_view >= MAX_HANDLES_PER_VIEW {
            return Err(AppViewVaultError::HandleLimitExceeded {
                max: MAX_HANDLES_PER_VIEW,
            });
        }

        let field_handle = format!("avf_{:032x}", rand::random::<u128>());
        let record = RegisteredFieldHandle {
            field_handle: field_handle.clone(),
            owner_id: scope.owner_id.clone(),
            installation_id: scope.installation_id.clone(),
            view_id: scope.view_id.clone(),
            generation: scope.generation,
            field_name: field_name.to_string(),
            field_kind,
        };
        inner.handles.insert(field_handle, record.clone());
        Ok(record)
    }

    /// Advances the active generation for a view, fencing all handles registered on older generations.
    pub fn fence_generation(
        &self,
        owner_id: &str,
        installation_id: &str,
        view_id: &str,
        new_generation: u64,
    ) {
        let mut inner = self.inner.lock().expect("app view vault registry poisoned");
        let vkey = ViewKey {
            owner_id: owner_id.to_string(),
            installation_id: installation_id.to_string(),
            view_id: view_id.to_string(),
        };
        let entry = inner
            .active_generations
            .entry(vkey)
            .or_insert(new_generation);
        if new_generation > *entry {
            *entry = new_generation;
        }
    }

    /// Closes a view, removing its field handles and attributions (while optionally retaining or
    /// clearing model-masking state via `clear_mask_state`).
    pub fn close_view(
        &self,
        owner_id: &str,
        installation_id: &str,
        view_id: &str,
        clear_mask_state: bool,
    ) {
        let mut inner = self.inner.lock().expect("app view vault registry poisoned");
        let vkey = ViewKey {
            owner_id: owner_id.to_string(),
            installation_id: installation_id.to_string(),
            view_id: view_id.to_string(),
        };
        inner.active_generations.remove(&vkey);
        let removed_handles: Vec<String> = inner
            .handles
            .iter()
            .filter(|(_, h)| {
                h.owner_id == owner_id
                    && h.installation_id == installation_id
                    && h.view_id == view_id
            })
            .map(|(k, _)| k.clone())
            .collect();
        for handle in removed_handles {
            inner.handles.remove(&handle);
            inner.attributions.remove(&handle);
        }
        if clear_mask_state {
            inner.mask_provenance.remove(&VaultMaskScopeKey {
                owner_id: owner_id.to_string(),
                installation_id: installation_id.to_string(),
                view_id: view_id.to_string(),
            });
        }
    }

    /// Resolves a Vault fill for owner-authenticated Desktop chrome delivery:
    /// - Verifies owner authority and generation freshness (`APP_VIEW_STALE` on stale handles).
    /// - Registers the Vault value (and its JSON/URL/base64 encodings) in the scope's model-masking table.
    /// - Records filling-agent attribution (`filling_agent_id`, `claimed_agent_input`) for App submission handlers.
    /// - Returns the split [`VaultFillDelivery`] so the model receives only `[masked:vault]`.
    pub fn resolve_fill_for_owner_delivery(
        &self,
        req: OwnerVaultFillRequest<'_>,
    ) -> Result<VaultFillDelivery, AppViewVaultError> {
        if req.resolved_secret_value.is_empty() {
            return Err(AppViewVaultError::InvalidSecret);
        }
        if req.vault_credential_id.trim().is_empty() {
            return Err(AppViewVaultError::InvalidField(
                "vault_credential_id must not be empty".to_string(),
            ));
        }

        let mut inner = self.inner.lock().expect("app view vault registry poisoned");
        let handle = inner
            .handles
            .get(req.field_handle)
            .cloned()
            .ok_or(AppViewVaultError::UnknownFieldHandle)?;

        if handle.owner_id != req.owner_id {
            return Err(AppViewVaultError::ForeignOwner);
        }
        let vkey = ViewKey {
            owner_id: handle.owner_id.clone(),
            installation_id: handle.installation_id.clone(),
            view_id: handle.view_id.clone(),
        };
        let active_gen = inner
            .active_generations
            .get(&vkey)
            .copied()
            .unwrap_or(handle.generation);
        if handle.generation != active_gen {
            return Err(AppViewVaultError::StaleGeneration {
                handle_generation: handle.generation,
                active_generation: active_gen,
            });
        }

        let scope_key = VaultMaskScopeKey {
            owner_id: handle.owner_id.clone(),
            installation_id: handle.installation_id.clone(),
            view_id: handle.view_id.clone(),
        };
        let provenance = inner.mask_provenance.entry(scope_key).or_default();
        let record = FilledFieldRecord {
            field_handle: handle.field_handle.clone(),
            field_name: handle.field_name.clone(),
            secret_value: req.resolved_secret_value.to_string(),
        };
        if !provenance.records.contains(&record) {
            provenance.records.push(record);
        }
        if req.resolved_secret_value.len() >= MIN_RAW_ECHO_MASK_BYTES {
            let variants = secret_mask_variants(req.resolved_secret_value);
            for variant in variants {
                if !provenance.nontrivial_variants.contains(&variant) {
                    provenance.nontrivial_variants.push(variant);
                }
            }
            // Longest-first replacement prevents partial prefix matches from leaving secret tails behind.
            provenance
                .nontrivial_variants
                .sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        }

        let attribution = FieldFillAttribution {
            field_handle: handle.field_handle.clone(),
            field_name: handle.field_name.clone(),
            vault_credential_id: req.vault_credential_id.to_string(),
            filling_agent_id: req.filling_agent_id.map(str::to_owned),
            claimed_agent_input: req.filling_agent_id.is_some(),
            generation: handle.generation,
        };
        inner
            .attributions
            .insert(handle.field_handle.clone(), attribution.clone());

        let owner_chrome_payload = OwnerChromeFillPayload {
            field_handle: handle.field_handle.clone(),
            view_id: handle.view_id.clone(),
            installation_id: handle.installation_id.clone(),
            generation: handle.generation,
            field_name: handle.field_name.clone(),
            secret_value: req.resolved_secret_value.to_string(),
            attribution: attribution.clone(),
        };
        let model_tool_result = ModelVisibleFillReceipt {
            inserted: true,
            field_handle: handle.field_handle,
            field_name: handle.field_name,
            masked_placeholder: VAULT_MASK_PLACEHOLDER.to_string(),
            claimed_agent_input: attribution.claimed_agent_input,
            filling_agent_id: attribution.filling_agent_id,
        };

        Ok(VaultFillDelivery {
            owner_chrome_payload,
            model_tool_result,
        })
    }

    /// Reads the recorded filling-agent attribution for an App backend submission handler.
    pub fn attribution_for_handle(&self, field_handle: &str) -> Option<FieldFillAttribution> {
        self.inner
            .lock()
            .expect("app view vault registry poisoned")
            .attributions
            .get(field_handle)
            .cloned()
    }

    /// Lists all active fill attributions for a view at a specific generation.
    pub fn attributions_for_view(&self, scope: &AppViewVaultScope) -> Vec<FieldFillAttribution> {
        let inner = self.inner.lock().expect("app view vault registry poisoned");
        let mut out: Vec<FieldFillAttribution> = inner
            .attributions
            .values()
            .filter(|attr| {
                inner.handles.get(&attr.field_handle).is_some_and(|h| {
                    h.owner_id == scope.owner_id
                        && h.installation_id == scope.installation_id
                        && h.view_id == scope.view_id
                        && h.generation == scope.generation
                })
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| a.field_handle.cmp(&b.field_handle));
        out
    }

    /// Extracts explicit Vault field provenance for an invocation whose input references
    /// Vault-filled handles, Vault placeholder tokens, exact filled secrets, or trusted
    /// Vault-fill metadata within `scope`. Ordinary manual inputs (e.g. `{"pin": "9999"}`)
    /// never activate an earlier Vault fill of the same field name.
    pub fn invocation_provenance_for_input(
        &self,
        scope: &VaultMaskScopeKey,
        input: &Value,
    ) -> InvocationVaultProvenance {
        let provenance = {
            let inner = self.inner.lock().expect("app view vault registry poisoned");
            inner.mask_provenance.get(scope).cloned()
        };
        let Some(provenance) = provenance else {
            return InvocationVaultProvenance::default();
        };
        invocation_provenance_from_value(&provenance, input)
    }

    /// Extracts explicit Vault field provenance for an invocation across active views of
    /// `(owner_id, installation_id)` (used when no single `view_id` owns the backend call).
    pub fn installation_invocation_provenance_for_input(
        &self,
        owner_id: &str,
        installation_id: &str,
        input: &Value,
    ) -> InvocationVaultProvenance {
        let provenance = self.installation_provenance(owner_id, installation_id);
        if provenance.is_empty() {
            return InvocationVaultProvenance::default();
        }
        invocation_provenance_from_value(&provenance, input)
    }

    /// Returns active Vault-filled field provenance for `scope` so unstructured `app_view_state`
    /// error messages on a view holding filled Vault secrets mask value-only echoes without
    /// affecting unrelated views or non-Vault invocations.
    pub fn view_error_provenance(&self, scope: &VaultMaskScopeKey) -> InvocationVaultProvenance {
        let records = {
            let inner = self.inner.lock().expect("app view vault registry poisoned");
            inner
                .mask_provenance
                .get(scope)
                .map(|p| p.records.clone())
                .unwrap_or_default()
        };
        InvocationVaultProvenance { records }
    }

    /// Returns active Vault-filled field provenance across active views of
    /// `(owner_id, installation_id)` for unstructured `app_view_state` error messages.
    pub fn installation_error_provenance(
        &self,
        owner_id: &str,
        installation_id: &str,
    ) -> InvocationVaultProvenance {
        let provenance = self.installation_provenance(owner_id, installation_id);
        InvocationVaultProvenance {
            records: provenance.records,
        }
    }

    /// Deterministically masks active non-trivial Vault-filled echoes (exact, JSON-escaped,
    /// URL-encoded, and base64-encoded forms for secrets >= `MIN_RAW_ECHO_MASK_BYTES`) AND
    /// provenance-linked short-secret echoes (when `text` references a filled field name or
    /// handle, such as a backend validation error `"Invalid value for pin: 4829"`).
    pub fn mask_vault_values_for_model(&self, scope: &VaultMaskScopeKey, text: &str) -> String {
        self.mask_invocation_text(scope, &InvocationVaultProvenance::default(), text)
    }

    /// Masks text returned from an invocation carrying explicit [`InvocationVaultProvenance`],
    /// so value-only errors (e.g. `"Rejected value: 4829"`) from an invocation touching a
    /// Vault-filled field mask that exact filled secret token without affecting non-Vault calls.
    pub fn mask_invocation_text(
        &self,
        scope: &VaultMaskScopeKey,
        invocation: &InvocationVaultProvenance,
        text: &str,
    ) -> String {
        let provenance = {
            let inner = self.inner.lock().expect("app view vault registry poisoned");
            inner
                .mask_provenance
                .get(scope)
                .cloned()
                .unwrap_or_default()
        };
        mask_text_with_provenance_and_invocation(text, &provenance, invocation)
    }

    /// Deterministically masks active non-trivial Vault-filled echoes and provenance-linked
    /// short-secret echoes across active views of `(owner_id, installation_id)` inside `text`.
    pub fn mask_text_for_installation(
        &self,
        owner_id: &str,
        installation_id: &str,
        text: &str,
    ) -> String {
        self.mask_invocation_text_for_installation(
            owner_id,
            installation_id,
            &InvocationVaultProvenance::default(),
            text,
        )
    }

    /// Installation-scoped text masking carrying explicit [`InvocationVaultProvenance`].
    pub fn mask_invocation_text_for_installation(
        &self,
        owner_id: &str,
        installation_id: &str,
        invocation: &InvocationVaultProvenance,
        text: &str,
    ) -> String {
        let provenance = self.installation_provenance(owner_id, installation_id);
        mask_text_with_provenance_and_invocation(text, &provenance, invocation)
    }

    /// Deterministically scrubs Vault-filled targets (by fill provenance: registered field
    /// handle, registered field name, or Vault-marked field metadata) and non-trivial Vault
    /// echoes inside a model-visible JSON payload (`view_snapshot`, tool results, history,
    /// logs, traces). Never rewrites JSON object keys or unrelated fields matching short secrets.
    pub fn mask_json_for_model(&self, scope: &VaultMaskScopeKey, value: &mut Value) {
        self.mask_invocation_json(scope, &InvocationVaultProvenance::default(), value);
    }

    /// View-scoped JSON masking carrying explicit [`InvocationVaultProvenance`].
    pub fn mask_invocation_json(
        &self,
        scope: &VaultMaskScopeKey,
        invocation: &InvocationVaultProvenance,
        value: &mut Value,
    ) {
        let provenance = {
            let inner = self.inner.lock().expect("app view vault registry poisoned");
            inner
                .mask_provenance
                .get(scope)
                .cloned()
                .unwrap_or_default()
        };
        let invocation_records: Vec<&FilledFieldRecord> = invocation.records.iter().collect();
        scrub_json_value_scoped(value, &provenance, &[], &invocation_records, true);
    }

    /// Provenance-scoped JSON masking across all active Desktop views of `(owner_id, installation_id)`.
    pub fn mask_json_for_installation(
        &self,
        owner_id: &str,
        installation_id: &str,
        value: &mut Value,
    ) {
        self.mask_invocation_json_for_installation(
            owner_id,
            installation_id,
            &InvocationVaultProvenance::default(),
            value,
        );
    }

    /// Installation-scoped JSON masking carrying explicit [`InvocationVaultProvenance`].
    pub fn mask_invocation_json_for_installation(
        &self,
        owner_id: &str,
        installation_id: &str,
        invocation: &InvocationVaultProvenance,
        value: &mut Value,
    ) {
        let provenance = self.installation_provenance(owner_id, installation_id);
        let invocation_records: Vec<&FilledFieldRecord> = invocation.records.iter().collect();
        scrub_json_value_scoped(value, &provenance, &[], &invocation_records, true);
    }

    fn installation_provenance(
        &self,
        owner_id: &str,
        installation_id: &str,
    ) -> VaultScopeProvenance {
        let inner = self.inner.lock().expect("app view vault registry poisoned");
        let mut merged = VaultScopeProvenance::default();
        for (scope, prov) in &inner.mask_provenance {
            if scope.owner_id == owner_id && scope.installation_id == installation_id {
                merged.merge_from(prov);
            }
        }
        merged
    }
}

fn validate_scope(scope: &AppViewVaultScope) -> Result<(), AppViewVaultError> {
    if scope.owner_id.trim().is_empty()
        || scope.installation_id.trim().is_empty()
        || scope.view_id.trim().is_empty()
    {
        return Err(AppViewVaultError::InvalidField(
            "owner_id, installation_id, and view_id must be non-empty".to_string(),
        ));
    }
    if scope.generation == 0 {
        return Err(AppViewVaultError::InvalidField(
            "generation must be >= 1".to_string(),
        ));
    }
    Ok(())
}

/// Computes exact, JSON-escaped, URL-percent-encoded, and base64-encoded forms of a secret
/// so none of those encodings can leak a Vault-filled value into model observations.
pub(crate) fn secret_mask_variants(secret: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |candidate: String| {
        if !candidate.is_empty() && !out.contains(&candidate) {
            out.push(candidate);
        }
    };

    push_unique(secret.to_string());

    // JSON-string-escaped form (strip surrounding quotes from serde_json::to_string).
    if let Ok(json_str) = serde_json::to_string(secret) {
        if json_str.len() >= 2 {
            let inner = &json_str[1..json_str.len() - 1];
            push_unique(inner.to_string());
            if inner.contains('/') {
                push_unique(inner.replace('/', "\\/"));
            }
        }
    }

    // URL percent-encoded forms (uppercase and lowercase hex).
    let (url_upper, url_lower) = percent_encode_both(secret.as_bytes());
    push_unique(url_upper);
    push_unique(url_lower);

    // Base64 standard padded and unpadded forms for secrets >= MIN_RAW_ECHO_MASK_BYTES.
    if secret.len() >= MIN_RAW_ECHO_MASK_BYTES {
        push_unique(base64::engine::general_purpose::STANDARD.encode(secret.as_bytes()));
        push_unique(base64::engine::general_purpose::STANDARD_NO_PAD.encode(secret.as_bytes()));
    }

    out.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    out
}

pub(crate) fn mask_text_with_variants(text: &str, variants: &[String]) -> String {
    if variants.is_empty() || text.is_empty() {
        return text.to_string();
    }
    let mut masked = text.to_string();
    for variant in variants {
        if !variant.is_empty() && masked.contains(variant.as_str()) {
            masked = masked.replace(variant.as_str(), VAULT_MASK_PLACEHOLDER);
        }
    }
    masked
}

fn is_ident_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

/// True when `haystack` contains `needle` as a standalone word/identifier (case-insensitive).
fn contains_field_reference(haystack: &str, field_name: &str) -> bool {
    if field_name.is_empty() {
        return false;
    }
    let lower_hay = haystack.to_ascii_lowercase();
    let lower_needle = field_name.to_ascii_lowercase();
    let mut offset = 0;
    while let Some(pos) = lower_hay[offset..].find(&lower_needle) {
        let start = offset + pos;
        let end = start + lower_needle.len();
        let before_ok = lower_hay[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_ident_char(c));
        let after_ok = lower_hay[end..]
            .chars()
            .next()
            .is_none_or(|c| !is_ident_char(c));
        if before_ok && after_ok {
            return true;
        }
        offset = start + lower_needle.len().max(1);
    }
    false
}

/// Replaces `secret` at non-identifier token boundaries inside `text` so e.g. `"4829"` in
/// `"Invalid value for pin: 4829 (code 48290)"` masks `"4829"` without touching `"48290"`.
fn replace_bounded_token(text: &str, secret: &str) -> String {
    if secret.is_empty() || text.is_empty() {
        return text.to_string();
    }
    let secret_starts_ident = secret.chars().next().is_some_and(is_ident_char);
    let secret_ends_ident = secret.chars().next_back().is_some_and(is_ident_char);
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    while let Some(rel) = text[cursor..].find(secret) {
        let start = cursor + rel;
        let end = start + secret.len();
        let before_ok = !secret_starts_ident
            || text[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !is_ident_char(c));
        let after_ok =
            !secret_ends_ident || text[end..].chars().next().is_none_or(|c| !is_ident_char(c));
        if before_ok && after_ok {
            out.push_str(&text[cursor..start]);
            out.push_str(VAULT_MASK_PLACEHOLDER);
            cursor = end;
        } else {
            out.push_str(&text[cursor..end]);
            cursor = end;
        }
    }
    out.push_str(&text[cursor..]);
    out
}

/// Replaces `secret` inside a matched field key/descriptor value even when immediately adjacent
/// to identifier characters (e.g. `"PIN4829"` -> `"PIN[masked:vault]"`). For all-digit secrets,
/// enforces non-digit boundaries so numeric superstrings like `"48290"` remain untouched.
fn replace_matched_field_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() || text.is_empty() {
        return text.to_string();
    }
    if !secret.bytes().all(|b| b.is_ascii_digit()) {
        return text.replace(secret, VAULT_MASK_PLACEHOLDER);
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    while let Some(rel) = text[cursor..].find(secret) {
        let start = cursor + rel;
        let end = start + secret.len();
        let before_ok = text[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_digit());
        let after_ok = text[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_digit());
        if before_ok && after_ok {
            out.push_str(&text[cursor..start]);
            out.push_str(VAULT_MASK_PLACEHOLDER);
            cursor = end;
        } else {
            out.push_str(&text[cursor..end]);
            cursor = end;
        }
    }
    out.push_str(&text[cursor..]);
    out
}

fn mask_text_with_provenance(text: &str, provenance: &VaultScopeProvenance) -> String {
    if text.is_empty() || provenance.is_empty() {
        return text.to_string();
    }
    let mut masked = mask_text_with_variants(text, &provenance.nontrivial_variants);
    for record in &provenance.records {
        if record.secret_value.len() >= MIN_RAW_ECHO_MASK_BYTES {
            continue;
        }
        let has_provenance_ref = masked.contains(&record.field_handle)
            || contains_field_reference(&masked, &record.field_name);
        if has_provenance_ref {
            masked = replace_bounded_token(&masked, &record.secret_value);
        }
    }
    masked
}

fn mask_text_with_provenance_and_invocation(
    text: &str,
    provenance: &VaultScopeProvenance,
    invocation: &InvocationVaultProvenance,
) -> String {
    if text.is_empty() || (provenance.is_empty() && invocation.is_empty()) {
        return text.to_string();
    }
    let mut masked = mask_text_with_provenance(text, provenance);
    for record in &invocation.records {
        if record.secret_value.len() >= MIN_RAW_ECHO_MASK_BYTES {
            let variants = secret_mask_variants(&record.secret_value);
            masked = mask_text_with_variants(&masked, &variants);
        }
        masked = replace_bounded_token(&masked, &record.secret_value);
    }
    masked
}

fn invocation_provenance_from_value(
    provenance: &VaultScopeProvenance,
    input: &Value,
) -> InvocationVaultProvenance {
    if provenance.records.is_empty() {
        return InvocationVaultProvenance::default();
    }
    let mut records = Vec::new();
    collect_invocation_provenance(input, provenance, &mut records);
    InvocationVaultProvenance { records }
}

fn push_unique_record(out: &mut Vec<FilledFieldRecord>, record: &FilledFieldRecord) {
    if !out.contains(record) {
        out.push(record.clone());
    }
}

fn object_has_explicit_vault_flag(map: &serde_json::Map<String, Value>) -> bool {
    map.get("__charioxVaultFilled")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || map
            .get("vaultFilled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        || map
            .get("vault_filled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
}

/// True only when `val` explicitly carries a Vault fill signal for `record` (the canonical
/// `[masked:vault]` placeholder, `record.field_handle`, the exact filled secret value, or an
/// object with explicit Vault-fill metadata). Ordinary manual inputs such as `"9999"` return false.
fn value_carries_vault_fill_for_record(val: &Value, record: &FilledFieldRecord) -> bool {
    match val {
        Value::String(text) => {
            text == VAULT_MASK_PLACEHOLDER
                || text.contains(&record.field_handle)
                || text == &record.secret_value
        }
        Value::Number(num) => num.to_string() == record.secret_value,
        Value::Object(child) => {
            if object_has_explicit_vault_flag(child) {
                return true;
            }
            let has_matching_handle = [
                "fieldHandle",
                "field_handle",
                "handle",
                "vaultHandle",
                "vault_handle",
            ]
            .iter()
            .filter_map(|k| child.get(*k).and_then(Value::as_str))
            .any(|h| h == record.field_handle);
            if has_matching_handle {
                return true;
            }
            ["value", "text"]
                .iter()
                .filter_map(|k| child.get(*k))
                .any(|v| value_carries_vault_fill_for_record(v, record))
        }
        _ => false,
    }
}

fn collect_invocation_provenance(
    value: &Value,
    provenance: &VaultScopeProvenance,
    out: &mut Vec<FilledFieldRecord>,
) {
    match value {
        Value::String(text) => {
            for record in &provenance.records {
                if text.contains(&record.field_handle) {
                    push_unique_record(out, record);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_invocation_provenance(item, provenance, out);
            }
        }
        Value::Object(map) => {
            let mut matched_on_obj = false;
            // 1. Explicit registered field handle on this object.
            for key in [
                "fieldHandle",
                "field_handle",
                "handle",
                "vaultHandle",
                "vault_handle",
            ] {
                if let Some(handle) = map.get(key).and_then(Value::as_str) {
                    for record in &provenance.records {
                        if record.field_handle == handle {
                            push_unique_record(out, record);
                            matched_on_obj = true;
                        }
                    }
                }
            }
            let explicit_flag = object_has_explicit_vault_flag(map);
            // 2. Field descriptor object (`{"name": "pin", ...}`): associate with `record` ONLY
            // when the descriptor carries explicit Vault-fill metadata or a Vault placeholder /
            // matching secret value — never for an ordinary manual value like `{"name":"pin","value":"9999"}`.
            for key in [
                "name",
                "field",
                "fieldName",
                "field_name",
                "targetField",
                "target_field",
            ] {
                if let Some(name) = map.get(key).and_then(Value::as_str) {
                    for record in &provenance.records {
                        if record.field_name == name {
                            let descriptor_vault_filled = explicit_flag
                                || ["value", "text"]
                                    .iter()
                                    .filter_map(|k| map.get(*k))
                                    .any(|v| value_carries_vault_fill_for_record(v, record));
                            if descriptor_vault_filled {
                                push_unique_record(out, record);
                                matched_on_obj = true;
                            }
                        }
                    }
                }
            }
            if explicit_flag && !matched_on_obj {
                for record in &provenance.records {
                    push_unique_record(out, record);
                }
            }
            for (key, val) in map {
                for record in &provenance.records {
                    if record.field_handle == *key
                        || (record.field_name == *key
                            && value_carries_vault_fill_for_record(val, record))
                    {
                        push_unique_record(out, record);
                    }
                }
                if matches!(key.as_str(), "vaultFields" | "vault_fields") {
                    if let Some(arr) = val.as_array() {
                        for elem in arr {
                            if let Some(name) = elem.as_str() {
                                for record in &provenance.records {
                                    if record.field_name == name || record.field_handle == name {
                                        push_unique_record(out, record);
                                    }
                                }
                            }
                        }
                    }
                }
                collect_invocation_provenance(val, provenance, out);
            }
        }
        _ => {}
    }
}

fn object_has_explicit_vault_marker_or_handle(
    map: &serde_json::Map<String, Value>,
    provenance: &VaultScopeProvenance,
) -> bool {
    let explicit_marker = object_has_explicit_vault_flag(map)
        || map.get("vaultHandle").and_then(Value::as_str).is_some()
        || map.get("vault_handle").and_then(Value::as_str).is_some();
    if explicit_marker {
        return true;
    }

    ["fieldHandle", "field_handle", "handle"]
        .iter()
        .filter_map(|k| map.get(*k).and_then(Value::as_str))
        .any(|h| provenance.records.iter().any(|r| r.field_handle == h))
}

fn object_descriptor_matches_filled_field<'a>(
    map: &serde_json::Map<String, Value>,
    provenance: &'a VaultScopeProvenance,
) -> Vec<&'a FilledFieldRecord> {
    let mut matches = Vec::new();
    for key in ["name", "field", "fieldName", "field_name"] {
        if let Some(name) = map.get(key).and_then(Value::as_str) {
            for record in &provenance.records {
                if record.field_name == name && !matches.contains(&record) {
                    matches.push(record);
                }
            }
        }
    }
    for key in [
        "fieldHandle",
        "field_handle",
        "handle",
        "vaultHandle",
        "vault_handle",
    ] {
        if let Some(handle) = map.get(key).and_then(Value::as_str) {
            for record in &provenance.records {
                if record.field_handle == handle && !matches.contains(&record) {
                    matches.push(record);
                }
            }
        }
    }
    matches
}

fn is_descriptor_identity_key(key: &str) -> bool {
    matches!(
        key,
        "name"
            | "field"
            | "fieldName"
            | "field_name"
            | "fieldHandle"
            | "field_handle"
            | "handle"
            | "vaultHandle"
            | "vault_handle"
    )
}

/// Keys that carry unstructured validation/diagnostic feedback inside structured JSON results
/// from a Vault-filled invocation (e.g. `{"detail": "Rejected value: 4829"}`). Ordinary data
/// keys such as `"order_id"` are excluded so unrelated fields are never blanketed.
fn is_diagnostic_text_key(key: &str) -> bool {
    matches!(
        key,
        "error"
            | "errors"
            | "message"
            | "detail"
            | "details"
            | "reason"
            | "errorMessage"
            | "error_message"
            | "validationError"
            | "validation_error"
            | "warning"
            | "warnings"
            | "diagnostic"
            | "diagnostics"
    )
}

fn scrub_json_value_scoped(
    value: &mut Value,
    provenance: &VaultScopeProvenance,
    field_records: &[&FilledFieldRecord],
    invocation_records: &[&FilledFieldRecord],
    allow_invocation_leaf: bool,
) {
    match value {
        Value::String(text) => {
            let mut scrubbed = mask_text_with_provenance(text, provenance);
            // Under an explicitly matched field key/descriptor, replace occurrences of that
            // field's exact filled secret even when immediately adjacent to identifier characters
            // (e.g. `"PIN4829"` -> `"PIN[masked:vault]"`), while keeping numeric superstrings
            // like `"48290"` and unrelated values like `"9999"` untouched.
            for record in field_records {
                if scrubbed == record.secret_value {
                    scrubbed = VAULT_MASK_PLACEHOLDER.to_string();
                    break;
                }
                if record.secret_value.len() >= MIN_RAW_ECHO_MASK_BYTES {
                    let variants = secret_mask_variants(&record.secret_value);
                    scrubbed = mask_text_with_variants(&scrubbed, &variants);
                }
                scrubbed = replace_matched_field_secret(&scrubbed, &record.secret_value);
            }
            if allow_invocation_leaf {
                for record in invocation_records {
                    if scrubbed == record.secret_value {
                        scrubbed = VAULT_MASK_PLACEHOLDER.to_string();
                        break;
                    }
                    if record.secret_value.len() >= MIN_RAW_ECHO_MASK_BYTES {
                        let variants = secret_mask_variants(&record.secret_value);
                        scrubbed = mask_text_with_variants(&scrubbed, &variants);
                    }
                    scrubbed = replace_bounded_token(&scrubbed, &record.secret_value);
                }
            }
            *text = scrubbed;
        }
        Value::Number(num) => {
            if !field_records.is_empty() {
                let rendered = num.to_string();
                if field_records.iter().any(|r| r.secret_value == rendered) {
                    *value = Value::String(VAULT_MASK_PLACEHOLDER.to_string());
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                scrub_json_value_scoped(
                    item,
                    provenance,
                    field_records,
                    invocation_records,
                    allow_invocation_leaf,
                );
            }
        }
        Value::Object(map) => {
            let explicit_vault_obj = object_has_explicit_vault_marker_or_handle(map, provenance);
            let descriptor_records = object_descriptor_matches_filled_field(map, provenance);
            // Mutate values in place; JSON object keys are NEVER rewritten so distinct keys
            // cannot collide and unrelated input keeps its exact structure.
            for (key, val) in map.iter_mut() {
                if explicit_vault_obj && (key == "value" || key == "text") {
                    *val = Value::String(VAULT_MASK_PLACEHOLDER.to_string());
                    continue;
                }

                let handle_records: Vec<&FilledFieldRecord> = provenance
                    .records
                    .iter()
                    .filter(|r| r.field_handle == *key)
                    .collect();
                if !handle_records.is_empty() {
                    match val {
                        Value::String(_) | Value::Number(_) => {
                            *val = Value::String(VAULT_MASK_PLACEHOLDER.to_string());
                        }
                        Value::Object(child) => {
                            if let Some(v) = child.get_mut("value") {
                                *v = Value::String(VAULT_MASK_PLACEHOLDER.to_string());
                            }
                            if let Some(t) = child.get_mut("text") {
                                *t = Value::String(VAULT_MASK_PLACEHOLDER.to_string());
                            }
                            let mut child_field = field_records.to_vec();
                            for rec in handle_records {
                                if !child_field.contains(&rec) {
                                    child_field.push(rec);
                                }
                            }
                            scrub_json_value_scoped(
                                val,
                                provenance,
                                &child_field,
                                invocation_records,
                                false,
                            );
                        }
                        _ => {
                            let mut child_field = field_records.to_vec();
                            for rec in handle_records {
                                if !child_field.contains(&rec) {
                                    child_field.push(rec);
                                }
                            }
                            scrub_json_value_scoped(
                                val,
                                provenance,
                                &child_field,
                                invocation_records,
                                false,
                            );
                        }
                    }
                    continue;
                }

                let mut child_field: Vec<&FilledFieldRecord> = field_records.to_vec();
                if !is_descriptor_identity_key(key) {
                    for rec in &descriptor_records {
                        if !child_field.contains(rec) {
                            child_field.push(*rec);
                        }
                    }
                }
                for rec in provenance.records.iter().filter(|r| r.field_name == *key) {
                    if !child_field.contains(&rec) {
                        child_field.push(rec);
                    }
                }
                // Only diagnostic/error text keys inherit invocation-level secret masking;
                // ordinary sibling fields like `"order_id"` are never blanketed.
                let child_allow_invocation = is_diagnostic_text_key(key);
                scrub_json_value_scoped(
                    val,
                    provenance,
                    &child_field,
                    invocation_records,
                    child_allow_invocation,
                );
            }
        }
        _ => {}
    }
}

fn percent_encode_both(bytes: &[u8]) -> (String, String) {
    let mut upper = String::with_capacity(bytes.len() * 3);
    let mut lower = String::with_capacity(bytes.len() * 3);
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            upper.push(b as char);
            lower.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut upper, "%{b:02X}");
            let _ = write!(&mut lower, "%{b:02x}");
        }
    }
    (upper, lower)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scope(generation: u64) -> AppViewVaultScope {
        AppViewVaultScope {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-payments".to_string(),
            view_id: "view-1".to_string(),
            generation,
        }
    }

    #[test]
    fn av6_field_handle_registration_and_generation_swap_fencing() {
        let registry = ClientAppViewVaultRegistry::new();
        let h1 = registry
            .register_field_handle(&scope(1), "api_key", VaultFieldKind::ApiToken)
            .unwrap();
        assert!(h1.field_handle.starts_with("avf_"));

        // Foreign owner cannot deliver a Vault fill into another owner's handle.
        let foreign_err = registry
            .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
                owner_id: "other-owner",
                field_handle: &h1.field_handle,
                vault_credential_id: "cred-1",
                resolved_secret_value: "secret-val-123",
                filling_agent_id: Some("agent-a"),
            })
            .unwrap_err();
        assert_eq!(foreign_err.code(), "FOREIGN_OWNER");

        // Generation swap fences all generation-1 handles immediately.
        registry.fence_generation("owner-1", "inst-payments", "view-1", 2);
        let stale_err = registry
            .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
                owner_id: "owner-1",
                field_handle: &h1.field_handle,
                vault_credential_id: "cred-1",
                resolved_secret_value: "secret-val-123",
                filling_agent_id: Some("agent-a"),
            })
            .unwrap_err();
        assert_eq!(stale_err.code(), "APP_VIEW_STALE");

        // Registering on an already-superseded generation also fails with APP_VIEW_STALE.
        let reg_stale = registry
            .register_field_handle(&scope(1), "old_field", VaultFieldKind::Password)
            .unwrap_err();
        assert_eq!(reg_stale.code(), "APP_VIEW_STALE");

        // Registering on generation 2 succeeds.
        let h2 = registry
            .register_field_handle(&scope(2), "api_key", VaultFieldKind::ApiToken)
            .unwrap();
        assert_eq!(h2.generation, 2);
    }

    #[test]
    fn av6_owner_delivery_records_agent_attribution_and_never_echoes_secret_to_model() {
        let registry = ClientAppViewVaultRegistry::new();
        let s = scope(1);
        let handle = registry
            .register_field_handle(&s, "password", VaultFieldKind::Password)
            .unwrap();
        let secret = "P@ssw0rd/\"line\\1";

        let delivery = registry
            .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
                owner_id: "owner-1",
                field_handle: &handle.field_handle,
                vault_credential_id: "cred-login-7",
                resolved_secret_value: secret,
                filling_agent_id: Some("agent-helper"),
            })
            .unwrap();

        // Owner chrome payload carries the real value for the owner's trusted view only,
        // while Debug formatting masks it so logs/traces cannot leak it.
        assert_eq!(delivery.owner_chrome_payload.secret_value(), secret);
        let debug_repr = format!("{:?}", delivery.owner_chrome_payload);
        assert!(!debug_repr.contains(secret));
        assert!(debug_repr.contains(VAULT_MASK_PLACEHOLDER));

        // Model-visible receipt NEVER echoes the secret and carries actor attribution.
        let receipt_json = serde_json::to_string(&delivery.model_tool_result).unwrap();
        assert!(!receipt_json.contains(secret));
        assert!(delivery.model_tool_result.inserted);
        assert_eq!(
            delivery.model_tool_result.masked_placeholder,
            VAULT_MASK_PLACEHOLDER
        );
        assert!(delivery.model_tool_result.claimed_agent_input);
        assert_eq!(
            delivery.model_tool_result.filling_agent_id.as_deref(),
            Some("agent-helper")
        );

        // App backend submission handler reads recorded filling-agent attribution.
        let attr = registry
            .attribution_for_handle(&handle.field_handle)
            .expect("attribution recorded");
        assert_eq!(attr.filling_agent_id.as_deref(), Some("agent-helper"));
        assert!(attr.claimed_agent_input);
        assert_eq!(attr.vault_credential_id, "cred-login-7");
        assert_eq!(registry.attributions_for_view(&s).len(), 1);
    }

    #[test]
    fn av6_model_observation_scrubber_masks_raw_json_url_and_base64_vault_values() {
        let registry = ClientAppViewVaultRegistry::new();
        let s = scope(1);
        let handle = registry
            .register_field_handle(&s, "token", VaultFieldKind::ApiToken)
            .unwrap();
        let secret = "vault/secret\"val\\42";
        registry
            .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
                owner_id: "owner-1",
                field_handle: &handle.field_handle,
                vault_credential_id: "cred-9",
                resolved_secret_value: secret,
                filling_agent_id: Some("agent-1"),
            })
            .unwrap();

        let mask_scope = s.mask_scope_key();
        let json_escaped = &serde_json::to_string(secret).unwrap();
        let json_inner = &json_escaped[1..json_escaped.len() - 1];
        let b64 = base64::engine::general_purpose::STANDARD.encode(secret.as_bytes());
        let (url_upper, url_lower) = percent_encode_both(secret.as_bytes());

        // Plain text scrubbing covers raw, JSON-escaped, URL-encoded, and base64 forms.
        let leaked_trace = format!(
            "raw={secret} json={json_inner} url1={url_upper} url2={url_lower} b64={b64} safe=hello"
        );
        let scrubbed = registry.mask_vault_values_for_model(&mask_scope, &leaked_trace);
        assert!(!scrubbed.contains(secret));
        assert!(!scrubbed.contains(json_inner));
        assert!(!scrubbed.contains(&url_upper));
        assert!(!scrubbed.contains(&url_lower));
        assert!(!scrubbed.contains(&b64));
        assert!(
            scrubbed.contains("safe=hello"),
            "non-Vault text must remain untouched"
        );

        // JSON view_snapshot scrubbing masks both explicit vault-marked fields and echoed strings.
        let mut snapshot = json!({
            "fields": {
                "email": "user@example.com",
                "secretField": { "__charioxVaultFilled": true, "value": "manual-field-echo" },
                "echoed": format!("Bearer {secret}"),
                "encoded": b64,
            }
        });
        registry.mask_json_for_model(&mask_scope, &mut snapshot);
        assert_eq!(snapshot["fields"]["email"], "user@example.com");
        assert_eq!(
            snapshot["fields"]["secretField"]["value"],
            VAULT_MASK_PLACEHOLDER
        );
        assert_eq!(
            snapshot["fields"]["echoed"],
            format!("Bearer {VAULT_MASK_PLACEHOLDER}")
        );
        assert_eq!(snapshot["fields"]["encoded"], VAULT_MASK_PLACEHOLDER);
    }

    #[test]
    fn av6_short_secret_masks_only_provenance_target_and_preserves_unrelated_fields_and_keys() {
        let registry = ClientAppViewVaultRegistry::new();
        let s = scope(1);
        let handle = registry
            .register_field_handle(&s, "pin", VaultFieldKind::PaymentSecret)
            .unwrap();
        let delivery = registry
            .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
                owner_id: "owner-1",
                field_handle: &handle.field_handle,
                vault_credential_id: "cred-pin",
                resolved_secret_value: "7",
                filling_agent_id: Some("agent-1"),
            })
            .unwrap();
        assert_eq!(delivery.owner_chrome_payload.secret_value(), "7");

        let mask_scope = s.mask_scope_key();
        let mut snapshot = json!({
            "pin": "7",
            "count": "7",
            "field_7": "ok",
            "note": "Order 7 confirmed",
            "inputs": [
                { "name": "pin", "value": "7" },
                { "fieldHandle": handle.field_handle, "value": "7" },
                { "name": "quantity", "value": "7" }
            ]
        });
        registry.mask_json_for_model(&mask_scope, &mut snapshot);

        // Vault-filled targets are masked by fill provenance even for a 1-character secret.
        assert_eq!(snapshot["pin"], VAULT_MASK_PLACEHOLDER);
        assert_eq!(snapshot["inputs"][0]["value"], VAULT_MASK_PLACEHOLDER);
        assert_eq!(snapshot["inputs"][1]["value"], VAULT_MASK_PLACEHOLDER);

        // Unrelated fields, user-entered text, and JSON object keys remain completely untouched.
        assert_eq!(snapshot["count"], "7");
        assert_eq!(snapshot["field_7"], "ok");
        assert_eq!(snapshot["note"], "Order 7 confirmed");
        assert_eq!(snapshot["inputs"][2]["value"], "7");
    }

    #[test]
    fn av6_short_pin_is_masked_in_provenance_linked_errors_and_preserves_unrelated_pin_values_across_views(
    ) {
        let registry = ClientAppViewVaultRegistry::new();
        let view1 = scope(1);
        let view2 = AppViewVaultScope {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-payments".to_string(),
            view_id: "view-2".to_string(),
            generation: 1,
        };
        let pin_handle = registry
            .register_field_handle(&view1, "pin", VaultFieldKind::PaymentSecret)
            .unwrap();
        registry
            .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
                owner_id: "owner-1",
                field_handle: &pin_handle.field_handle,
                vault_credential_id: "cred-pin-4829",
                resolved_secret_value: "4829",
                filling_agent_id: Some("agent-1"),
            })
            .unwrap();

        let scope1 = view1.mask_scope_key();
        let scope2 = view2.mask_scope_key();

        // Short PIN echoed in a validation error mentioning field name or handle is masked cleanly,
        // without corrupting superstring tokens ("48290") or unrelated messages.
        let field_err = "Invalid value for pin: 4829 (code 48290)";
        assert_eq!(
            registry.mask_vault_values_for_model(&scope1, field_err),
            "Invalid value for pin: [masked:vault] (code 48290)"
        );
        let handle_err = format!("Field {} rejected 4829", pin_handle.field_handle);
        assert_eq!(
            registry.mask_text_for_installation("owner-1", "inst-payments", &handle_err),
            format!("Field {} rejected [masked:vault]", pin_handle.field_handle)
        );
        assert_eq!(
            registry.mask_vault_values_for_model(&scope1, "Order 4829 confirmed"),
            "Order 4829 confirmed"
        );

        // Actual filled view masks `pin: "4829"`, while an unrelated `pin: "9999"` on the same view
        // OR on a different view (`view-2`) stays completely untouched.
        let mut view1_state = json!({
            "pin": "4829",
            "other_input": { "name": "pin", "value": "9999" },
            "filled_input": { "name": "pin", "value": "4829" },
        });
        registry.mask_json_for_model(&scope1, &mut view1_state);
        assert_eq!(view1_state["pin"], VAULT_MASK_PLACEHOLDER);
        assert_eq!(view1_state["filled_input"]["value"], VAULT_MASK_PLACEHOLDER);
        assert_eq!(view1_state["other_input"]["value"], "9999");

        let mut view2_state = json!({ "pin": "9999", "copied_pin": "4829" });
        registry.mask_json_for_model(&scope2, &mut view2_state);
        assert_eq!(view2_state["pin"], "9999");
        assert_eq!(view2_state["copied_pin"], "4829");

        // Even installation-wide masking never clobbers an unrelated `pin: "9999"`.
        let mut unrelated_inst_payload = json!({ "pin": "9999" });
        registry.mask_json_for_installation(
            "owner-1",
            "inst-payments",
            &mut unrelated_inst_payload,
        );
        assert_eq!(unrelated_inst_payload["pin"], "9999");
    }

    #[test]
    fn av6_invocation_provenance_masks_value_only_errors_and_formatted_descriptor_text() {
        let registry = ClientAppViewVaultRegistry::new();
        let view1 = scope(1);
        let view2 = AppViewVaultScope {
            owner_id: "owner-1".to_string(),
            installation_id: "inst-payments".to_string(),
            view_id: "view-2".to_string(),
            generation: 1,
        };
        let pin_handle = registry
            .register_field_handle(&view1, "pin", VaultFieldKind::PaymentSecret)
            .unwrap();
        registry
            .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
                owner_id: "owner-1",
                field_handle: &pin_handle.field_handle,
                vault_credential_id: "cred-pin-4829",
                resolved_secret_value: "4829",
                filling_agent_id: Some("agent-1"),
            })
            .unwrap();

        let scope1 = view1.mask_scope_key();
        let scope2 = view2.mask_scope_key();

        // (a) Value-only backend error (no field name/handle repeated) returned from an invocation
        // touching the Vault-filled field masks the exact 4-digit PIN token without touching superstrings
        // or unrelated numbers.
        let handle_inv = registry.invocation_provenance_for_input(
            &scope1,
            &json!({ "fieldHandle": pin_handle.field_handle }),
        );
        assert!(!handle_inv.is_empty());
        assert_eq!(
            registry.mask_invocation_text(
                &scope1,
                &handle_inv,
                "Rejected value: 4829 (code 48290)"
            ),
            "Rejected value: [masked:vault] (code 48290)"
        );
        assert_eq!(
            registry.mask_invocation_text(&scope1, &handle_inv, "Rejected value: 9999"),
            "Rejected value: 9999"
        );

        let key_inv = registry
            .invocation_provenance_for_input(&scope1, &json!({ "pin": VAULT_MASK_PLACEHOLDER }));
        assert!(!key_inv.is_empty());
        let mut value_only_result = json!({
            "detail": "Rejected value: 4829",
            "order_id": "4829",
            "code": 48290,
            "other": "9999"
        });
        registry.mask_invocation_json(&scope1, &key_inv, &mut value_only_result);
        assert_eq!(
            value_only_result["detail"],
            "Rejected value: [masked:vault]"
        );
        // Unrelated sibling keys such as `"order_id"` are never blanketed.
        assert_eq!(value_only_result["order_id"], "4829");
        assert_eq!(value_only_result["code"], 48290);
        assert_eq!(value_only_result["other"], "9999");

        // Same-view manual input `{"pin": "9999"}` must NEVER activate the earlier Vault fill
        // `"4829"` for `"pin"`, leaving both `"order_id": "4829"` and `"pin": "9999"` untouched.
        let manual_same_field_inv =
            registry.invocation_provenance_for_input(&scope1, &json!({ "pin": "9999" }));
        assert!(manual_same_field_inv.is_empty());
        let mut manual_result = json!({ "order_id": "4829", "pin": "9999" });
        registry.mask_invocation_json(&scope1, &manual_same_field_inv, &mut manual_result);
        assert_eq!(manual_result["order_id"], "4829");
        assert_eq!(manual_result["pin"], "9999");

        // Non-Vault invocation on the same view (even with free text mentioning "pin") carries
        // no invocation provenance, leaving `"Order 4829 failed"` untouched.
        let non_vault_inv = registry.invocation_provenance_for_input(
            &scope1,
            &json!({ "amount": 250, "memo": "pin 9999" }),
        );
        assert!(non_vault_inv.is_empty());
        assert_eq!(
            registry.mask_invocation_text(&scope1, &non_vault_inv, "Order 4829 failed"),
            "Order 4829 failed"
        );

        // Unrelated view (`view-2`) invoking `{"pin": "4829"}` has no Vault fill in `scope2`.
        let other_view_inv =
            registry.invocation_provenance_for_input(&scope2, &json!({ "pin": "4829" }));
        assert!(other_view_inv.is_empty());
        assert_eq!(
            registry.mask_invocation_text(&scope2, &other_view_inv, "Rejected value: 4829"),
            "Rejected value: 4829"
        );

        // View-scoped state error provenance masks value-only `app_view_state` errors on `view-1`
        // without affecting `view-2`.
        let state_err_prov1 = registry.view_error_provenance(&scope1);
        assert_eq!(
            registry.mask_invocation_text(
                &scope1,
                &state_err_prov1,
                "Invalid value: 4829 (code 48290)"
            ),
            "Invalid value: [masked:vault] (code 48290)"
        );
        let state_err_prov2 = registry.view_error_provenance(&scope2);
        assert!(state_err_prov2.is_empty());
        assert_eq!(
            registry.mask_invocation_text(&scope2, &state_err_prov2, "Order 4829 failed"),
            "Order 4829 failed"
        );

        // (b) Structured JSON results with formatted text under a matching key or field descriptor
        // scrub the exact filled PIN token (including adjacent-character formatting `"PIN4829"`)
        // while preserving unrelated values (`9999`, `48290`, `"order_id": "4829"`, and non-matching
        // field descriptors).
        let mut formatted = json!({
            "pin": "PIN 4829 rejected (code 48290)",
            "order_id": "4829",
            "fields": [
                { "name": "pin", "text": "Entered: 4829" },
                { "name": "pin", "text": "PIN4829" },
                { "name": "pin", "text": "Entered: 9999" },
                { "name": "order", "text": "Order 4829" }
            ]
        });
        registry.mask_json_for_model(&scope1, &mut formatted);
        assert_eq!(formatted["pin"], "PIN [masked:vault] rejected (code 48290)");
        assert_eq!(formatted["order_id"], "4829");
        assert_eq!(formatted["fields"][0]["text"], "Entered: [masked:vault]");
        assert_eq!(formatted["fields"][1]["text"], "PIN[masked:vault]");
        assert_eq!(formatted["fields"][2]["text"], "Entered: 9999");
        assert_eq!(formatted["fields"][3]["text"], "Order 4829");

        let mut adjacent_key = json!({ "pin": "PIN4829", "order_id": "4829" });
        registry.mask_json_for_model(&scope1, &mut adjacent_key);
        assert_eq!(adjacent_key["pin"], "PIN[masked:vault]");
        assert_eq!(adjacent_key["order_id"], "4829");
    }
}

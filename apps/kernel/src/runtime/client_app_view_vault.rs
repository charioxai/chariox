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

use std::collections::{BTreeSet, HashMap};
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

#[derive(Default, Clone)]
struct VaultScopeProvenance {
    /// Registered field names that received a Vault fill in this scope.
    filled_field_names: BTreeSet<String>,
    /// Opaque `avf_*` field handles that received a Vault fill in this scope.
    filled_field_handles: BTreeSet<String>,
    /// Echo variants (raw, JSON-escaped, URL-encoded, base64) ONLY for non-trivial secrets
    /// (`len >= MIN_RAW_ECHO_MASK_BYTES`).
    nontrivial_variants: Vec<String>,
}

impl VaultScopeProvenance {
    fn is_empty(&self) -> bool {
        self.filled_field_names.is_empty()
            && self.filled_field_handles.is_empty()
            && self.nontrivial_variants.is_empty()
    }

    fn merge_from(&mut self, other: &Self) {
        self.filled_field_names
            .extend(other.filled_field_names.iter().cloned());
        self.filled_field_handles
            .extend(other.filled_field_handles.iter().cloned());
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
        provenance
            .filled_field_names
            .insert(handle.field_name.clone());
        provenance
            .filled_field_handles
            .insert(handle.field_handle.clone());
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

    /// Deterministically masks active non-trivial Vault-filled values (exact, JSON-escaped,
    /// URL-encoded, and base64-encoded forms for secrets >= `MIN_RAW_ECHO_MASK_BYTES`) inside
    /// `text` before it reaches the model.
    pub fn mask_vault_values_for_model(&self, scope: &VaultMaskScopeKey, text: &str) -> String {
        let variants = {
            let inner = self.inner.lock().expect("app view vault registry poisoned");
            inner
                .mask_provenance
                .get(scope)
                .map(|p| p.nontrivial_variants.clone())
        };
        let Some(variants) = variants else {
            return text.to_string();
        };
        mask_text_with_variants(text, &variants)
    }

    /// Deterministically masks active non-trivial Vault-filled echoes across all active views
    /// of `(owner_id, installation_id)` inside `text` before it reaches the model.
    pub fn mask_text_for_installation(
        &self,
        owner_id: &str,
        installation_id: &str,
        text: &str,
    ) -> String {
        let provenance = self.installation_provenance(owner_id, installation_id);
        if provenance.nontrivial_variants.is_empty() {
            return text.to_string();
        }
        mask_text_with_variants(text, &provenance.nontrivial_variants)
    }

    /// Deterministically scrubs Vault-filled targets (by fill provenance: registered field
    /// handle, registered field name, or Vault-marked field metadata) and non-trivial Vault
    /// echoes inside a model-visible JSON payload (`view_snapshot`, tool results, history,
    /// logs, traces). Never rewrites JSON object keys or unrelated fields matching short secrets.
    pub fn mask_json_for_model(&self, scope: &VaultMaskScopeKey, value: &mut Value) {
        let provenance = {
            let inner = self.inner.lock().expect("app view vault registry poisoned");
            inner
                .mask_provenance
                .get(scope)
                .cloned()
                .unwrap_or_default()
        };
        scrub_json_value(value, &provenance);
    }

    /// Provenance-scoped JSON masking across all active Desktop views of `(owner_id, installation_id)`.
    pub fn mask_json_for_installation(
        &self,
        owner_id: &str,
        installation_id: &str,
        value: &mut Value,
    ) {
        let provenance = self.installation_provenance(owner_id, installation_id);
        scrub_json_value(value, &provenance);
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

fn object_has_vault_fill_provenance(
    map: &serde_json::Map<String, Value>,
    provenance: &VaultScopeProvenance,
) -> bool {
    let explicit_marker = map
        .get("__charioxVaultFilled")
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
        || map.get("vaultHandle").and_then(Value::as_str).is_some()
        || map.get("vault_handle").and_then(Value::as_str).is_some();
    if explicit_marker {
        return true;
    }

    let handle_match = ["fieldHandle", "field_handle", "handle"]
        .iter()
        .filter_map(|k| map.get(*k).and_then(Value::as_str))
        .any(|h| provenance.filled_field_handles.contains(h));
    if handle_match {
        return true;
    }

    ["name", "field", "fieldName", "field_name"]
        .iter()
        .filter_map(|k| map.get(*k).and_then(Value::as_str))
        .any(|name| provenance.filled_field_names.contains(name))
}

fn scrub_json_value(value: &mut Value, provenance: &VaultScopeProvenance) {
    match value {
        Value::String(text) => {
            if !provenance.nontrivial_variants.is_empty() {
                *text = mask_text_with_variants(text, &provenance.nontrivial_variants);
            }
        }
        Value::Array(items) => {
            for item in items {
                scrub_json_value(item, provenance);
            }
        }
        Value::Object(map) => {
            let is_vault_field_obj = object_has_vault_fill_provenance(map, provenance);
            // Mutate values in place; JSON object keys are NEVER rewritten so distinct keys
            // cannot collide and unrelated input keeps its exact structure.
            for (key, val) in map.iter_mut() {
                if is_vault_field_obj && (key == "value" || key == "text") {
                    *val = Value::String(VAULT_MASK_PLACEHOLDER.to_string());
                    continue;
                }
                let is_filled_field_key = !provenance.is_empty()
                    && (provenance.filled_field_names.contains(key)
                        || provenance.filled_field_handles.contains(key));
                if is_filled_field_key {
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
                            scrub_json_value(val, provenance);
                        }
                        _ => scrub_json_value(val, provenance),
                    }
                } else {
                    scrub_json_value(val, provenance);
                }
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
}

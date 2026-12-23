//! MP-08 / MP-09 / MP-10 / MP-11: plan and identity of an OpenCode Console account, from official
//! OpenCode account metadata.
use crate::account_profile::{ProviderAccountAuthState, ProviderAccountService};

/// Summarizes the authenticated OpenCode plans/services for display in account
/// lists (for example `OpenCode Go, OpenCode Zen`).
pub(super) fn opencode_plan_summary(services: &[ProviderAccountService]) -> Option<String> {
    let mut labels = Vec::new();
    let authenticated = |service_id: &str| {
        services
            .iter()
            .find(|service| {
                service.service_id == service_id
                    && service.auth_state == ProviderAccountAuthState::Authenticated
            })
            .map(|service| service.label.trim().to_string())
            .filter(|label| !label.is_empty())
    };
    if let Some(go) = authenticated("opencode-go") {
        labels.push(go);
    }
    if let Some(zen) = authenticated("opencode") {
        labels.push(zen);
    }
    let mut others = services
        .iter()
        .filter(|service| {
            service.auth_state == ProviderAccountAuthState::Authenticated
                && !matches!(service.service_id.as_str(), "opencode-go" | "opencode")
        })
        .map(|service| service.label.trim().to_string())
        .filter(|label| !label.is_empty())
        .collect::<Vec<_>>();
    others.sort();
    others.dedup();
    labels.extend(others);
    (!labels.is_empty()).then(|| labels.join(", "))
}

/// Extracts a real account identity (email and/or workspace/org name) from
/// official OpenCode OAuth metadata stored with the sign-in or returned in the
/// Go usage JSON payload. Returns `None` when OpenCode exposes no identity
/// (bare Console API keys), never a generic placeholder.
pub(super) fn opencode_identity_summary(
    auth_document: Option<&serde_json::Value>,
    go_usage_payload: Option<&serde_json::Value>,
) -> Option<String> {
    if let Some(identity) = auth_document.and_then(identity_from_auth_document) {
        return Some(identity);
    }
    go_usage_payload.and_then(identity_from_usage_payload)
}

fn identity_from_auth_document(document: &serde_json::Value) -> Option<String> {
    let entries = document.as_object()?;
    for service_id in ["opencode", "opencode-go"] {
        if let Some(entry) = entries.get(service_id) {
            if let Some(identity) = identity_from_metadata_object(entry.get("metadata")) {
                return Some(identity);
            }
            if let Some(identity) = identity_from_metadata_object(Some(entry)) {
                return Some(identity);
            }
        }
    }
    None
}

fn identity_from_usage_payload(value: &serde_json::Value) -> Option<String> {
    for candidate in [
        Some(value),
        value.get("account"),
        value.get("user"),
        value.get("workspace"),
        value.get("organization"),
        value.get("org"),
    ] {
        if let Some(identity) = identity_from_metadata_object(candidate) {
            return Some(identity);
        }
    }
    None
}

fn identity_from_metadata_object(value: Option<&serde_json::Value>) -> Option<String> {
    let object = value?.as_object()?;
    let email = first_nonempty_str(object, &["email", "userEmail", "user_email"]);
    let org = first_nonempty_str(
        object,
        &[
            "orgName",
            "org_name",
            "workspaceName",
            "workspace_name",
            "organizationName",
            "organization_name",
        ],
    );
    match (org, email) {
        (Some(org), Some(email)) if !org.eq_ignore_ascii_case(email) => {
            Some(format!("{org} ({email})"))
        }
        (None, Some(email)) | (Some(_), Some(email)) => Some(email.to_string()),
        (Some(org), None) => Some(org.to_string()),
        (None, None) => None,
    }
}

fn first_nonempty_str<'a>(
    object: &'a serde_json::Map<String, serde_json::Value>,
    keys: &[&str],
) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        object
            .get(*key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty() && !value.chars().any(char::is_control))
    })
}

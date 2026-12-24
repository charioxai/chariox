use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How long a home-directory provider-auth scan is reused before re-reading
/// the auth files. `relay_registration` calls the scan on every registration
/// and peer request while holding the app lock, so caching keeps that path
/// off the disk without meaningfully staling login state.
const HOME_PROVIDER_AUTH_CACHE_TTL: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SliceProviderAuthState {
    Unknown,
    NotConfigured,
    Configured,
    Authenticated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceProviderAuthSummary {
    pub provider: String,
    pub account_profile: String,
    pub state: SliceProviderAuthState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_type: Option<String>,
    pub source: String,
}

impl SliceProviderAuthSummary {
    pub fn identity(&self) -> Option<&str> {
        self.email.as_deref().or(self.account_id.as_deref())
    }
}

pub fn inspect_home_provider_auth(home_dir: &Path) -> Vec<SliceProviderAuthSummary> {
    let cache_key = home_dir.to_string_lossy().to_string();
    if let Some(cached) = cached_home_provider_auth(&cache_key) {
        return cached;
    }
    let summaries = read_home_provider_auth(home_dir);
    store_home_provider_auth(cache_key, &summaries);
    summaries
}

/// Uncached read of the home-directory provider-auth files.
pub fn read_home_provider_auth(home_dir: &Path) -> Vec<SliceProviderAuthSummary> {
    let mut summaries = Vec::new();
    if let Ok(text) = std::fs::read_to_string(home_dir.join(".codex").join("auth.json")) {
        if let Some(summary) = parse_codex_auth_json(&text) {
            summaries.push(summary);
        }
    }
    if let Ok(text) = std::fs::read_to_string(
        home_dir
            .join(".local/share")
            .join(crate::provider::OPENCODE_SIGN_INS_FILE),
    ) {
        summaries.extend(parse_opencode_sign_ins(&text));
    }
    if let Ok(text) = std::fs::read_to_string(home_dir.join(".claude.json")) {
        if let Some(summary) = parse_claude_settings_json(&text) {
            summaries.push(summary);
        }
    }
    if let Ok(text) = std::fs::read_to_string(home_dir.join(".claude").join("stats-cache.json")) {
        if let Some(summary) = parse_claude_status_cache_json(&text) {
            summaries.push(summary);
        }
    }
    if let Some(summary) = inspect_antigravity_home_auth(home_dir) {
        summaries.push(summary);
    }
    merge_provider_auth_summaries(summaries)
}

struct HomeProviderAuthCacheEntry {
    read_at: Instant,
    summaries: Vec<SliceProviderAuthSummary>,
}

fn home_provider_auth_cache() -> &'static Mutex<HashMap<String, HomeProviderAuthCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, HomeProviderAuthCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_home_provider_auth(cache_key: &str) -> Option<Vec<SliceProviderAuthSummary>> {
    let cache = home_provider_auth_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let entry = cache.get(cache_key)?;
    (entry.read_at.elapsed() < HOME_PROVIDER_AUTH_CACHE_TTL).then(|| entry.summaries.clone())
}

fn store_home_provider_auth(cache_key: String, summaries: &[SliceProviderAuthSummary]) {
    home_provider_auth_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(
            cache_key,
            HomeProviderAuthCacheEntry {
                read_at: Instant::now(),
                summaries: summaries.to_vec(),
            },
        );
}

/// Drop cached home-directory provider-auth scans so the next inspection
/// re-reads the auth files (used when auth is known to have just changed).
pub fn clear_home_provider_auth_cache() {
    home_provider_auth_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

pub fn parse_codex_auth_json(text: &str) -> Option<SliceProviderAuthSummary> {
    let value: Value = serde_json::from_str(text).ok()?;
    let account_id = value
        .pointer("/tokens/account_id")
        .and_then(Value::as_str)
        .or_else(|| value.get("account_id").and_then(Value::as_str))
        .map(str::to_string);
    let auth_type = value
        .get("auth_mode")
        .and_then(Value::as_str)
        .map(str::to_string);
    if account_id.is_none() && auth_type.is_none() && value.get("OPENAI_API_KEY").is_none() {
        return None;
    }
    Some(SliceProviderAuthSummary {
        provider: "codex".to_string(),
        account_profile: "default".to_string(),
        state: SliceProviderAuthState::Configured,
        auth_type,
        account_id,
        email: None,
        organization_id: None,
        organization_name: None,
        subscription_type: None,
        source: "home_codex_auth_json".to_string(),
    })
}

fn parse_opencode_sign_ins(text: &str) -> Vec<SliceProviderAuthSummary> {
    let Ok(sign_ins) = serde_json::from_str::<Vec<Value>>(text) else {
        return Vec::new();
    };
    sign_ins
        .iter()
        .filter(|sign_in| sign_in["active"] != false)
        .filter_map(|sign_in| {
            let provider = sign_in["integrationID"].as_str()?;
            let config = &sign_in["value"];
            let auth_type = config
                .get("type")
                .and_then(Value::as_str)
                .map(str::to_string);
            let account_id = config
                .pointer("/metadata/accountID")
                .or_else(|| config.get("accountId"))
                .or_else(|| config.get("account_id"))
                .and_then(Value::as_str)
                .map(str::to_string);
            if auth_type.is_none() && account_id.is_none() {
                return None;
            }
            Some(SliceProviderAuthSummary {
                provider: format!("opencode:{provider}"),
                account_profile: "default".to_string(),
                state: SliceProviderAuthState::Configured,
                auth_type,
                account_id,
                email: None,
                organization_id: None,
                organization_name: None,
                subscription_type: None,
                source: "home_opencode_sign_ins".to_string(),
            })
        })
        .collect()
}

pub fn parse_claude_status_json(text: &str) -> Option<SliceProviderAuthSummary> {
    let value: Value = serde_json::from_str(text).ok()?;
    parse_claude_status_value(&value)
}

pub fn parse_claude_status_cache_json(text: &str) -> Option<SliceProviderAuthSummary> {
    let value: Value = serde_json::from_str(text).ok()?;
    find_claude_status_value(&value)
}

fn find_claude_status_value(value: &Value) -> Option<SliceProviderAuthSummary> {
    if let Some(summary) = parse_claude_status_value(value) {
        return Some(summary);
    }
    match value {
        Value::Array(items) => items.iter().find_map(find_claude_status_value),
        Value::Object(object) => object.values().find_map(find_claude_status_value),
        _ => None,
    }
}

fn parse_claude_status_value(value: &Value) -> Option<SliceProviderAuthSummary> {
    if value.get("loggedIn").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    Some(SliceProviderAuthSummary {
        provider: "claude".to_string(),
        account_profile: "default".to_string(),
        state: SliceProviderAuthState::Authenticated,
        auth_type: value
            .get("authMethod")
            .and_then(Value::as_str)
            .map(str::to_string),
        account_id: None,
        email: value
            .get("email")
            .and_then(Value::as_str)
            .map(str::to_string),
        organization_id: value
            .get("orgId")
            .and_then(Value::as_str)
            .map(str::to_string),
        organization_name: value
            .get("orgName")
            .and_then(Value::as_str)
            .map(str::to_string),
        subscription_type: value
            .get("subscriptionType")
            .and_then(Value::as_str)
            .map(str::to_string),
        source: "claude_auth_status".to_string(),
    })
}

/// OAuth account identity belongs to the login; userID belongs to the installation.
pub(crate) fn claude_oauth_account_id(contents: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Settings {
        oauth_account: Option<OAuthAccount>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct OAuthAccount {
        account_uuid: Option<String>,
    }

    let settings: Settings = serde_json::from_slice(contents).ok()?;
    normalize_claude_oauth_account_id(settings.oauth_account?.account_uuid.as_deref()?)
}

pub(crate) fn normalize_claude_oauth_account_id(id: &str) -> Option<String> {
    (id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
        && id != "00000000-0000-0000-0000-000000000000")
        .then(|| id.to_ascii_lowercase())
}

pub fn parse_claude_settings_json(text: &str) -> Option<SliceProviderAuthSummary> {
    let value: Value = serde_json::from_str(text).ok()?;
    let oauth = value.get("oauthAccount");
    let account_id = value
        .get("userID")
        .and_then(Value::as_str)
        .or_else(|| {
            oauth
                .and_then(|oauth| oauth.get("accountUuid"))
                .and_then(Value::as_str)
        })
        .map(str::to_string);
    let organization_id = oauth
        .and_then(|oauth| oauth.get("organizationUuid"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let subscription_type = oauth
        .and_then(|oauth| oauth.get("billingType"))
        .or_else(|| oauth.and_then(|oauth| oauth.get("organizationType")))
        .and_then(Value::as_str)
        .map(str::to_string);
    if account_id.is_none() && organization_id.is_none() {
        return None;
    }
    Some(SliceProviderAuthSummary {
        provider: "claude".to_string(),
        account_profile: "default".to_string(),
        state: SliceProviderAuthState::Configured,
        auth_type: Some("claude.ai".to_string()),
        account_id,
        email: None,
        organization_id,
        organization_name: None,
        subscription_type,
        source: "home_claude_settings_json".to_string(),
    })
}

pub fn inspect_antigravity_home_auth(home_dir: &Path) -> Option<SliceProviderAuthSummary> {
    let token_path = home_dir
        .join(".gemini")
        .join("antigravity-acp")
        .join("antigravity-oauth-token");
    let metadata = std::fs::metadata(&token_path).ok()?;
    if !metadata.is_file() || metadata.len() == 0 {
        return None;
    }
    Some(SliceProviderAuthSummary {
        provider: "antigravity".to_string(),
        account_profile: "default".to_string(),
        state: SliceProviderAuthState::Configured,
        auth_type: Some("oauth".to_string()),
        account_id: None,
        email: None,
        organization_id: None,
        organization_name: None,
        subscription_type: None,
        source: "home_antigravity_oauth_token".to_string(),
    })
}

pub fn merge_provider_auth_summaries(
    summaries: Vec<SliceProviderAuthSummary>,
) -> Vec<SliceProviderAuthSummary> {
    let mut merged: Vec<SliceProviderAuthSummary> = Vec::new();
    for summary in summaries {
        if let Some(existing) = merged
            .iter_mut()
            .find(|existing| existing.provider == summary.provider)
        {
            merge_provider_auth_summary(existing, summary);
        } else {
            merged.push(summary);
        }
    }
    merged
}

fn merge_provider_auth_summary(
    existing: &mut SliceProviderAuthSummary,
    candidate: SliceProviderAuthSummary,
) {
    let candidate_is_better =
        provider_auth_summary_quality(&candidate) > provider_auth_summary_quality(existing);
    if candidate_is_better {
        let previous = existing.clone();
        *existing = candidate;
        fill_missing_provider_auth_fields(existing, previous);
    } else {
        fill_missing_provider_auth_fields(existing, candidate);
    }
}

fn fill_missing_provider_auth_fields(
    target: &mut SliceProviderAuthSummary,
    fallback: SliceProviderAuthSummary,
) {
    fill_missing(&mut target.auth_type, fallback.auth_type);
    fill_missing(&mut target.account_id, fallback.account_id);
    fill_missing(&mut target.email, fallback.email);
    fill_missing(&mut target.organization_id, fallback.organization_id);
    fill_missing(&mut target.organization_name, fallback.organization_name);
    fill_missing(&mut target.subscription_type, fallback.subscription_type);
    if !target.source.contains(&fallback.source) {
        target.source = format!("{}+{}", target.source, fallback.source);
    }
}

fn fill_missing(target: &mut Option<String>, fallback: Option<String>) {
    if target.is_none() {
        *target = fallback;
    }
}

fn provider_auth_summary_quality(summary: &SliceProviderAuthSummary) -> u8 {
    state_quality(&summary.state) + identity_quality(summary)
}

fn state_quality(state: &SliceProviderAuthState) -> u8 {
    match state {
        SliceProviderAuthState::Unknown => 0,
        SliceProviderAuthState::NotConfigured => 1,
        SliceProviderAuthState::Configured => 2,
        SliceProviderAuthState::Authenticated => 4,
    }
}

fn identity_quality(summary: &SliceProviderAuthSummary) -> u8 {
    [
        summary.email.as_ref(),
        summary.account_id.as_ref(),
        summary.organization_id.as_ref(),
        summary.organization_name.as_ref(),
        summary.subscription_type.as_ref(),
    ]
    .into_iter()
    .filter(|value| value.is_some())
    .count() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_parser_extracts_account_without_secret() {
        let summary = parse_codex_auth_json(
            r#"{"auth_mode":"chatgpt","OPENAI_API_KEY":"secret","tokens":{"account_id":"acct-1"}}"#,
        )
        .expect("codex auth should parse");

        assert_eq!(summary.provider, "codex");
        assert_eq!(summary.auth_type.as_deref(), Some("chatgpt"));
        assert_eq!(summary.account_id.as_deref(), Some("acct-1"));
        assert!(!serde_json::to_string(&summary).unwrap().contains("secret"));
    }

    #[test]
    fn opencode_parser_extracts_multiple_provider_accounts() {
        let summaries = parse_opencode_sign_ins(
            r#"[{"id":"cred_openai","integrationID":"openai","value":{"type":"oauth","accountId":"acct-1","accessToken":"secret-token"}},{"id":"cred_opencode","integrationID":"opencode","value":{"type":"key","apiKey":"secret-key"}}]"#,
        );

        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[0].provider, "opencode:openai");
        assert_eq!(summaries[0].account_id.as_deref(), Some("acct-1"));
        assert_eq!(summaries[1].provider, "opencode:opencode");
        assert_eq!(summaries[1].auth_type.as_deref(), Some("key"));
        let serialized = serde_json::to_string(&summaries).unwrap();
        assert!(!serialized.contains("secret-token"));
        assert!(!serialized.contains("secret-key"));
    }

    #[test]
    fn claude_status_parser_extracts_email_when_available() {
        let summary = parse_claude_status_json(
            r#"{"loggedIn":true,"authMethod":"claude.ai","email":"user@example.com","orgId":"org-1","orgName":"Example Org","subscriptionType":"pro"}"#,
        )
        .expect("claude status should parse");

        assert_eq!(summary.provider, "claude");
        assert_eq!(summary.state, SliceProviderAuthState::Authenticated);
        assert_eq!(summary.email.as_deref(), Some("user@example.com"));
        assert_eq!(summary.organization_id.as_deref(), Some("org-1"));
    }

    #[test]
    fn claude_settings_parser_extracts_account_when_cli_status_is_unavailable() {
        let summary = parse_claude_settings_json(
            r#"{"userID":"user-1","oauthAccount":{"accountUuid":"acct-1","organizationUuid":"org-1","billingType":"stripe_subscription","accessToken":"secret-token"}}"#,
        )
        .expect("claude settings should parse");

        assert_eq!(summary.provider, "claude");
        assert_eq!(summary.account_id.as_deref(), Some("user-1"));
        assert_eq!(summary.organization_id.as_deref(), Some("org-1"));
        assert!(!serde_json::to_string(&summary)
            .unwrap()
            .contains("secret-token"));
    }

    #[test]
    fn claude_status_cache_parser_finds_nested_authenticated_identity() {
        let summary = parse_claude_status_cache_json(
            r#"{"cache":{"auth":{"loggedIn":true,"authMethod":"claude.ai","email":"user@example.com","orgId":"org-1","orgName":"Example Org","subscriptionType":"team","refreshToken":"secret"}}}"#,
        )
        .expect("nested claude status cache should parse");

        assert_eq!(summary.provider, "claude");
        assert_eq!(summary.state, SliceProviderAuthState::Authenticated);
        assert_eq!(summary.email.as_deref(), Some("user@example.com"));
        assert_eq!(summary.organization_name.as_deref(), Some("Example Org"));
        assert!(!serde_json::to_string(&summary).unwrap().contains("secret"));
    }

    #[test]
    fn home_provider_auth_merges_claude_settings_with_status_cache() {
        let home = unique_test_home("slice-provider-auth-claude-merge");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(
            home.join(".claude.json"),
            r#"{"userID":"user-1","oauthAccount":{"organizationUuid":"org-1","billingType":"pro"}}"#,
        )
        .unwrap();
        std::fs::write(
            home.join(".claude").join("stats-cache.json"),
            r#"{"auth":{"loggedIn":true,"authMethod":"claude.ai","email":"user@example.com","orgName":"Example Org"}}"#,
        )
        .unwrap();

        let summaries = inspect_home_provider_auth(&home);
        let claude = summaries
            .iter()
            .find(|summary| summary.provider == "claude")
            .expect("claude summary should be present");

        assert_eq!(claude.state, SliceProviderAuthState::Authenticated);
        assert_eq!(claude.email.as_deref(), Some("user@example.com"));
        assert_eq!(claude.account_id.as_deref(), Some("user-1"));
        assert_eq!(claude.organization_id.as_deref(), Some("org-1"));
        assert_eq!(claude.organization_name.as_deref(), Some("Example Org"));

        let _ = std::fs::remove_dir_all(home);
    }

    fn unique_test_home(prefix: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn inspect_home_provider_auth_caches_until_explicitly_cleared() {
        let home = unique_test_home("slice-provider-auth-cache");
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::write(
            home.join(".codex").join("auth.json"),
            r#"{"auth_mode":"api_key","OPENAI_API_KEY":"sk-test"}"#,
        )
        .unwrap();

        let first = inspect_home_provider_auth(&home);
        assert!(first.iter().any(|summary| summary.provider == "codex"));

        // Removing the auth file does not change the cached result within TTL.
        std::fs::remove_file(home.join(".codex").join("auth.json")).unwrap();
        let cached = inspect_home_provider_auth(&home);
        assert_eq!(cached, first, "scan should be served from cache");

        // The uncached reader always reflects the current files.
        assert!(read_home_provider_auth(&home).is_empty());

        // Clearing the cache forces a fresh read that sees the removal.
        clear_home_provider_auth_cache();
        assert!(inspect_home_provider_auth(&home).is_empty());

        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn antigravity_home_auth_detects_non_empty_token_without_exposing_secret() {
        let home = unique_test_home("slice-provider-auth-antigravity");
        let auth_dir = home.join(".gemini").join("antigravity-acp");
        std::fs::create_dir_all(&auth_dir).unwrap();
        let token_path = auth_dir.join("antigravity-oauth-token");

        assert!(inspect_antigravity_home_auth(&home).is_none());

        std::fs::write(&token_path, "").unwrap();
        assert!(inspect_antigravity_home_auth(&home).is_none());

        std::fs::write(&token_path, "secret-antigravity-oauth-token").unwrap();
        let summaries = read_home_provider_auth(&home);
        let antigravity = summaries
            .iter()
            .find(|summary| summary.provider == "antigravity")
            .expect("antigravity summary should be present");
        assert_eq!(antigravity.state, SliceProviderAuthState::Configured);
        assert_eq!(antigravity.auth_type.as_deref(), Some("oauth"));
        assert_eq!(antigravity.source, "home_antigravity_oauth_token");
        assert!(!serde_json::to_string(&summaries)
            .unwrap()
            .contains("secret-antigravity-oauth-token"));

        let _ = std::fs::remove_dir_all(home);
    }
}

//! MP-08/MP-10/MP-11: classify official provider failures, never assistant prose.

pub(crate) fn renewal_failed(provider: &str, error: &str) -> bool {
    if super::provider_descriptor(provider).is_none() {
        return false;
    }
    let error = error.to_ascii_lowercase();
    // MP-08/MP-10: OpenCode may omit the OAuth response code. Recovery still
    // requires a renewable profile because this is not strong OAuth evidence.
    (provider == "claude" && claude_api_auth_failure(&error))
        || (provider == "opencode"
            && error.trim_end().ends_with("token refresh failed")
            && !error.contains("workspace service"))
        || oauth_renewal_evidence(&error)
        || error.contains("provider_authentication_failed")
        || error.contains("claude stopfailure [authentication_failed]")
        || (error.contains("401")
            && error.contains("unauthorized")
            && !error.contains("workspace service"))
}

/// A model/organization permission denial does not establish an invalid token.
pub(crate) fn claude_api_auth_failure(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    !error.contains("workspace service")
        && (error.contains("api error: 401")
            || (error.contains("api error: 403")
                && [
                    "authentication_error",
                    "invalid authentication",
                    "invalid credentials",
                    "authentication failed",
                    "not authenticated",
                    "token has expired",
                    "token is invalid",
                    "token revoked",
                ]
                .iter()
                .any(|marker| error.contains(marker))))
}

pub(crate) fn oauth_renewal_evidence(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    // Codex can report a refresh refusal as prose without the OAuth error code.
    (error.contains("your access token could not be refreshed")
        && error.contains("please log out and sign in again"))
        || error.contains("refresh token was already used")
        || error.contains("refresh token has expired")
        || error.contains("refresh token was revoked")
        || error.contains("refresh_token_reused")
        || error.contains("refresh_token_expired")
        || error.contains("refresh_token_invalidated")
        || ((error.contains("refresh") || error.contains("renew"))
            && (error.contains("401")
                || error.contains("unauthorized")
                || error.contains("invalid_grant")
                || error.contains("revoked")))
}

/// Official provider account-verification refusal (for example Google/Antigravity
/// "Verification Required / Please verify your account in your browser to continue").
pub(crate) fn account_verification_required(provider: &str, error: &str) -> bool {
    if super::provider_descriptor(provider).is_none() {
        return false;
    }
    let lower = error.to_ascii_lowercase();
    !lower.contains("workspace service")
        && (lower.contains("verification required") || lower.contains("verify your account"))
}

/// Extracts the first `https://` (or loopback `http://`) verification link from a provider error.
pub(crate) fn extract_verification_url(error: &str) -> Option<String> {
    error.split_whitespace().find_map(|token| {
        let candidate = token
            .trim_matches(|ch: char| matches!(ch, '"' | '\'' | '(' | ')' | '[' | ']' | '<' | '>'))
            .trim_end_matches(|ch: char| matches!(ch, '.' | ',' | ';' | ':' | '!' | '?'));
        let lower = candidate.to_ascii_lowercase();
        if (lower.starts_with("https://")
            || lower.starts_with("http://127.0.0.1")
            || lower.starts_with("http://localhost"))
            && candidate.len() <= 512
        {
            Some(candidate.to_string())
        } else {
            None
        }
    })
}

pub(crate) fn renewal_failure_reason(error: &str) -> &'static str {
    let error = error.to_ascii_lowercase();
    if error.contains("reused") || error.contains("already used") {
        "another machine renewed this login first"
    } else if error.contains("expired") {
        "the saved login expired"
    } else if error.contains("revoked") || error.contains("invalidated") {
        "the login was signed out elsewhere"
    } else {
        "the provider no longer accepts the saved login"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mp08_mp10_mp11_renewal_failure_codes_profile_gate_and_negative_cases() {
        {
            // Mp08 mp10 mp11 opencode generic refresh failure requires profile gate.
            assert!(renewal_failed("opencode", "Token refresh failed"));
            assert!(renewal_failed(
                "opencode",
                "provider protocol failure: Token refresh failed"
            ));
            // The receiving kernel must still establish a renewable login profile.
            assert!(!oauth_renewal_evidence("Token refresh failed"));
            for provider in ["codex", "claude", "dev-stub"] {
                assert!(!renewal_failed(provider, "Token refresh failed"));
            }
            assert!(!renewal_failed(
                "opencode",
                "Token refresh failed: network timeout"
            ));
            assert!(!renewal_failed(
                "opencode",
                "workspace service: Token refresh failed"
            ));
        }
        {
            // Mp08 mp10 mp11 renewal failure codes and negative cases.
            for provider in ["codex", "claude", "opencode"] {
                assert!(renewal_failed(provider, "refresh_token_reused"));
                assert!(renewal_failed(provider, "HTTP 401 Unauthorized"));
                assert!(renewal_failed(
                    provider,
                    "HTTP 401 Unauthorized after refresh"
                ));
                assert!(renewal_failed(
                    provider,
                    "OAuth refresh failed: invalid_grant"
                ));
                assert!(!renewal_failed(
                    provider,
                    "HTTP 401 from a workspace service"
                ));
                assert!(!renewal_failed(provider, "network timeout"));
                assert!(!renewal_failed(provider, "refresh failed: network timeout"));
            }
            assert!(!renewal_failed("dev-stub", "refresh_token_reused"));
            assert!(renewal_failed(
                "claude",
                "Claude StopFailure [authentication_failed]: login required"
            ));
        }
    }
}

#[cfg(test)]
mod setup_token_tests {
    #[test]
    fn mp08_mp10_mp11_claude_token_failure_enters_official_login_recovery() {
        for error in [
            "API Error: 401 {authentication_error: OAuth token has expired}",
            "API Error: 403 Invalid authentication credentials",
        ] {
            assert!(super::renewal_failed("claude", error), "{error}");
        }
        assert!(!super::renewal_failed(
            "claude",
            "workspace service: API Error: 401"
        ));
        assert!(!super::renewal_failed("claude", "network timeout"));
        assert!(!super::renewal_failed(
            "claude",
            "API Error: 403 permission_error: model access denied"
        ));
    }

    #[test]
    fn row_1184_account_verification_detection_and_url_extraction() {
        let banner = "Verification Required Please verify your account in your browser to continue: https://accounts.example.test/verify.";
        assert!(super::account_verification_required("antigravity", banner));
        assert_eq!(
            super::extract_verification_url(banner).as_deref(),
            Some("https://accounts.example.test/verify")
        );
        assert!(super::account_verification_required(
            "antigravity",
            "Please verify your account before continuing"
        ));
        assert!(!super::account_verification_required(
            "antigravity",
            "workspace service: Verification Required"
        ));
        assert!(!super::account_verification_required(
            "dev-stub",
            "Verification Required"
        ));
        assert!(!super::account_verification_required(
            "antigravity",
            "network timeout"
        ));
        assert_eq!(
            super::extract_verification_url("Verification Required without a link"),
            None
        );
    }
}

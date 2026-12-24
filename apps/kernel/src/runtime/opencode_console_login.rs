//! MP-08 / MP-09 / MP-10 / MP-11: OpenCode Console uses one API key for both
//! OpenCode Go (`opencode-go`) and paid OpenCode Zen (`opencode`), while
//! `opencode auth login` only stores one provider entry per invocation. After
//! a Console sign-in finishes cleanly, enroll the companion Console service
//! through the official `opencode auth import` CLI whenever the account has both.
use crate::local::provider_requests::{
    opencode_console_key_accepted_by_zen, opencode_console_key_fingerprints,
    opencode_console_key_has_go_subscription, opencode_provider_api_key,
};
use crate::runtime::state::{
    KernelRuntimeState, ProviderAuthProcessOperation, ProviderLoginProcessRecord,
};
use std::collections::BTreeMap;
use zeroize::Zeroizing;

enum CompanionTarget {
    /// Enroll paid Zen (`opencode`) using the Go key once both Go and Zen accept it.
    Zen { key: Zeroizing<String> },
    /// Enroll Go (`opencode-go`) using the Zen key only if the account has an active Go plan.
    Go { key: Zeroizing<String> },
}

pub(super) async fn sync_companion_service(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    record: &ProviderLoginProcessRecord,
) {
    if record.provider != "opencode" || record.operation != ProviderAuthProcessOperation::Login {
        return;
    }
    let Ok(environment) = runtime_state
        .provider_account_profile_registry()
        .resolve_environment(owner_user_id, "opencode", &record.account_profile)
    else {
        return;
    };
    let signed_in = environment.clone();
    let refreshed =
        tokio::task::spawn_blocking(move || crate::provider::refresh_opencode_sign_ins(&signed_in))
            .await;
    if !matches!(refreshed, Ok(Ok(()))) {
        // The account check that follows reads the sign-ins again and shows the reason.
        return;
    }
    let Some(target) = select_companion_target(
        &environment,
        record.login_method.as_deref(),
        record.opencode_console_before,
    ) else {
        return;
    };
    let (companion_provider, key) = match target {
        CompanionTarget::Zen { key } => {
            let probe_key = key.clone();
            let eligible = tokio::task::spawn_blocking(move || {
                opencode_console_key_has_go_subscription(&probe_key)
                    && opencode_console_key_accepted_by_zen(&probe_key)
            })
            .await
            .unwrap_or(false);
            if !eligible {
                return;
            }
            ("opencode", key)
        }
        CompanionTarget::Go { key } => {
            let probe_key = key.clone();
            let eligible = tokio::task::spawn_blocking(move || {
                opencode_console_key_has_go_subscription(&probe_key)
            })
            .await
            .unwrap_or(false);
            if !eligible {
                return;
            }
            ("opencode-go", key)
        }
    };
    let enroll_result = tokio::task::spawn_blocking(move || {
        crate::provider::add_opencode_key(&environment, companion_provider, &key)
    })
    .await
    .map_err(|error| {
        super::provider_auth_control::provider_login_error(format!(
            "companion OpenCode login task failed: {error}"
        ))
    })
    .and_then(|result| result);
    if let Err(error) = enroll_result {
        crate::logging::warn_with_fields(
            "provider.account",
            "OpenCode Console companion login did not finish",
            serde_json::json!({
                "account_profile": record.account_profile,
                "companion_provider": companion_provider,
                "error": error.to_string(),
            }),
        );
    }
}

fn select_companion_target(
    environment: &BTreeMap<String, String>,
    login_method: Option<&str>,
    before: Option<crate::runtime::state::OpenCodeConsoleKeyFingerprints>,
) -> Option<CompanionTarget> {
    let go_key = opencode_provider_api_key(environment, "opencode-go");
    let zen_key = opencode_provider_api_key(environment, "opencode");
    match login_method {
        Some("opencode_go_api_key") => {
            let key = go_key?;
            if zen_key
                .as_ref()
                .is_some_and(|existing| existing.as_str() == key.as_str())
            {
                return None;
            }
            Some(CompanionTarget::Zen { key })
        }
        Some("opencode_zen_api_key") => {
            let key = zen_key?;
            if go_key
                .as_ref()
                .is_some_and(|existing| existing.as_str() == key.as_str())
            {
                return None;
            }
            Some(CompanionTarget::Go { key })
        }
        Some("terminal") | None => {
            let (before_go, before_zen) = before?;
            let (after_go, after_zen) = opencode_console_key_fingerprints(environment);
            let go_changed = after_go.is_some() && after_go != before_go;
            let zen_changed = after_zen.is_some() && after_zen != before_zen;
            if go_changed && !zen_changed {
                let key = go_key?;
                if zen_key
                    .as_ref()
                    .is_some_and(|existing| existing.as_str() == key.as_str())
                {
                    return None;
                }
                Some(CompanionTarget::Zen { key })
            } else if zen_changed && !go_changed {
                let key = zen_key?;
                if go_key
                    .as_ref()
                    .is_some_and(|existing| existing.as_str() == key.as_str())
                {
                    return None;
                }
                Some(CompanionTarget::Go { key })
            } else {
                None
            }
        }
        _ => None,
    }
}

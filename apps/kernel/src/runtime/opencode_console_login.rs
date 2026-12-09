//! MP-08 / MP-09 / MP-10 / MP-11: OpenCode Console uses one API key for both
//! OpenCode Go (`opencode-go`) and paid OpenCode Zen (`opencode`), while
//! `opencode auth login` only stores one provider entry per invocation. After
//! a Console sign-in finishes cleanly, enroll the companion Console service
//! through the official `opencode auth login` CLI whenever the account has both.
use crate::local::provider_requests::{
    opencode_console_key_accepted_by_zen, opencode_console_key_fingerprints,
    opencode_console_key_has_go_subscription, opencode_provider_api_key,
};
use crate::pty::PtySpawnRequest;
use crate::runtime::state::{
    KernelRuntimeState, ProviderAuthProcessOperation, ProviderLoginProcessRecord,
};
use std::collections::BTreeMap;
use std::time::Duration;
use zeroize::Zeroizing;

const COMPANION_LOGIN_TIMEOUT: Duration = Duration::from_secs(15);
const COMPANION_POLL_INTERVAL: Duration = Duration::from_millis(50);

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
    let Some(target) = select_companion_target(
        &environment,
        record.login_method.as_deref(),
        record.opencode_console_before,
    ) else {
        return;
    };
    let (companion_method, key) = match target {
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
            ("opencode_zen_api_key", key)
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
            ("opencode_go_api_key", key)
        }
    };
    if let Err(error) = run_official_companion_login(
        runtime_state,
        &record.login_id,
        companion_method,
        environment,
        key,
    )
    .await
    {
        crate::logging::warn_with_fields(
            "provider.account",
            "OpenCode Console companion login did not finish",
            serde_json::json!({
                "account_profile": record.account_profile,
                "companion_method": companion_method,
                "error": error.to_string(),
            }),
        );
    }
}

fn select_companion_target(
    environment: &BTreeMap<String, String>,
    login_method: Option<&str>,
    before: Option<crate::runtime::state::provider_login_state::OpenCodeConsoleKeyFingerprints>,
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

async fn run_official_companion_login(
    runtime_state: &KernelRuntimeState,
    login_id: &str,
    companion_method: &str,
    mut environment: BTreeMap<String, String>,
    key: Zeroizing<String>,
) -> Result<(), crate::error::DaemonError> {
    environment.insert("OPENCODE_DISABLE_MODELS_FETCH".into(), "1".into());
    let launch = super::provider_login_terminal::launch(
        "opencode",
        ProviderAuthProcessOperation::Login,
        Some(companion_method),
        environment,
    )?;
    let mut env_remove = launch.pty_env_remove;
    env_remove.extend(
        crate::account_profile::provider_auth_env_vars("opencode")
            .iter()
            .map(|name| (*name).to_string()),
    );
    env_remove.sort();
    env_remove.dedup();
    let program = launch.pty_program.ok_or_else(|| {
        super::provider_auth_control::provider_login_error("companion login launch has no binary")
    })?;
    let process_key = format!("{login_id}:console-companion");
    runtime_state
        .with_app_side_effect(|app| {
            app.pty_mut()
                .spawn_with_output_filter(
                    PtySpawnRequest {
                        agent: None,
                        process_key: process_key.clone(),
                        provider_run_id: process_key.clone(),
                        program,
                        args: launch.pty_args,
                        env: launch.pty_env,
                        env_remove,
                        working_directory: launch.working_directory,
                        cols: 120,
                        rows: 40,
                    },
                    &crate::provider::ProviderCredentialEnvironment::default(),
                    true,
                    None,
                )
                .map(|_| ())
        })
        .await?;

    let deadline = tokio::time::Instant::now() + COMPANION_LOGIN_TIMEOUT;
    let mut screen = Zeroizing::new(Vec::<u8>::new());
    let mut sent = false;
    let outcome = loop {
        let polled = runtime_state
            .with_app_side_effect(|app| {
                let chunks = app.pty_mut().drain_output(&process_key)?;
                let state = app.pty_mut().poll_process_state(&process_key)?;
                Ok::<_, crate::error::DaemonError>((chunks, state))
            })
            .await;
        let (chunks, state) = match polled {
            Ok(pair) => pair,
            Err(error) => break Err(error),
        };
        for chunk in chunks {
            screen.extend_from_slice(&chunk.bytes);
        }
        if !sent && super::provider_login_vault_entry::asks_for_api_key(&screen) {
            let mut typed = Zeroizing::new(key.as_bytes().to_vec());
            typed.push(b'\r');
            if let Err(error) = runtime_state
                .with_app_side_effect(|app| app.pty_mut().write_input(&process_key, &typed))
                .await
            {
                break Err(error);
            }
            sent = true;
        }
        if state.is_exited() {
            if matches!(
                state,
                crate::pty::PtyProcessState::Exited {
                    exit_code: Some(0),
                    ..
                }
            ) {
                break Ok(());
            }
            break Err(super::provider_auth_control::provider_login_error(format!(
                "companion OpenCode login exited unsuccessfully: {state:?}"
            )));
        }
        if tokio::time::Instant::now() >= deadline {
            break Err(super::provider_auth_control::provider_login_error(
                "companion OpenCode login timed out",
            ));
        }
        tokio::time::sleep(COMPANION_POLL_INTERVAL).await;
    };
    let _ = runtime_state
        .retry_process_retirement({
            let key = process_key.clone();
            move |app| app.pty_mut().remove_process(&key)
        })
        .await;
    outcome
}

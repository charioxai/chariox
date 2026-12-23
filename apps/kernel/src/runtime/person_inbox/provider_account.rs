//! Account sign-in uses the existing Inbox notices and their read/snooze state.
use super::*;
use crate::account_profile::ProviderAccountProfile;
use crate::local::PersonInboxNoticeAction;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

const ORIGIN: &str = "provider-account:";
const TARGET: &str = "chariox://provider-sign-in/";

fn card_id(profile: &ProviderAccountProfile) -> String {
    format!(
        "{ORIGIN}{}:{}:{}",
        profile.owner_user_id, profile.provider, profile.profile_id
    )
}

/// The notice is the kernel's own sign-in request for a provider account.
pub(super) fn is_sign_in_notice(notice: &StoredNotice) -> bool {
    notice.agent_id.starts_with(ORIGIN)
}

/// Only kernel notices with the reserved origin may project an executable action.
/// An agent's ordinary link remains an ordinary link, even with the same URL.
pub(super) fn action(notice: &StoredNotice) -> Option<PersonInboxNoticeAction> {
    if !notice.session_id.is_empty() || !notice.agent_id.starts_with(ORIGIN) {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(notice.link.as_deref()?.strip_prefix(TARGET)?)
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Whether a profile currently requires owner sign-in recovery.
pub(super) fn profile_needs_sign_in(profile: &ProviderAccountProfile) -> bool {
    profile.auth_error.is_some()
        || matches!(
            profile.auth_state,
            crate::account_profile::ProviderAccountAuthState::Expired
                | crate::account_profile::ProviderAccountAuthState::Error
        )
}

/// Whether a Claude profile holds a Vault setup token nearing or past its one-year end date.
fn claude_token_expiry_warning(
    runtime_state: &KernelRuntimeState,
    profile: &ProviderAccountProfile,
    now_ms: u64,
) -> Option<crate::provider::ClaudeSetupTokenExpiryStatus> {
    if profile.provider != "claude"
        || profile.auth_state != crate::account_profile::ProviderAccountAuthState::Authenticated
    {
        return None;
    }
    let source = runtime_state
        .provider_account_profile_registry()
        .credential_source_profile_id(&profile.owner_user_id, "claude", &profile.profile_id)
        .unwrap_or_else(|_| profile.profile_id.clone());
    match crate::provider::claude_setup_token_expiry_status(&profile.owner_user_id, &source, now_ms)
        .ok()
        .flatten()
    {
        Some(
            status @ (crate::provider::ClaudeSetupTokenExpiryStatus::ExpiringSoon { .. }
            | crate::provider::ClaudeSetupTokenExpiryStatus::Expired { .. }),
        ) => Some(status),
        _ => None,
    }
}

/// Whether a stored provider sign-in notice still applies on this kernel.
/// Notices for removed accounts, already-authenticated accounts, or other kernels clear themselves.
pub(super) fn notice_still_applies(
    runtime_state: &KernelRuntimeState,
    notice: &StoredNotice,
) -> bool {
    let Some(PersonInboxNoticeAction::ProviderSignIn {
        kernel_id,
        provider,
        account_profile,
        ..
    }) = action(notice)
    else {
        return false;
    };
    if kernel_id != runtime_state.provider_login_kernel_id() {
        return false;
    }
    match runtime_state.provider_account_profile_registry().find(
        &notice.owner_user_id,
        &provider,
        &account_profile,
    ) {
        Ok(Some(profile)) => {
            profile_needs_sign_in(&profile)
                || claude_token_expiry_warning(runtime_state, &profile, unix_epoch_ms()).is_some()
        }
        Ok(None) => false,
        Err(_) => true,
    }
}

/// Ensures every authenticated Claude setup token nearing or past its one-year end date has an
/// up-to-date renewal notice in the owner's Inbox.
pub(crate) fn reconcile_claude_setup_token_expiry_notices(
    runtime_state: &KernelRuntimeState,
    config: &crate::config::DaemonConfig,
    owner_user_id: &str,
    now_ms: u64,
) {
    let Ok(profiles) = runtime_state
        .provider_account_profile_registry()
        .list(owner_user_id, Some("claude"))
    else {
        return;
    };
    for profile in profiles {
        if profile.auth_error.is_some() || profile_needs_sign_in(&profile) {
            continue;
        }
        if let Some(status) = claude_token_expiry_warning(runtime_state, &profile, now_ms) {
            let _ = upsert_claude_expiry_notice(runtime_state, config, &profile, status, now_ms);
        }
    }
}

struct SignInNoticeContent {
    title: String,
    body: String,
    action_label: String,
    priority: PersonInboxPriority,
    now_ms: u64,
}

fn upsert_provider_sign_in_notice(
    runtime_state: &KernelRuntimeState,
    config: &crate::config::DaemonConfig,
    profile: &ProviderAccountProfile,
    content: SignInNoticeContent,
) -> Result<(), DaemonError> {
    let SignInNoticeContent {
        title,
        body,
        action_label,
        priority,
        now_ms,
    } = content;
    let action = PersonInboxNoticeAction::ProviderSignIn {
        kernel_id: config.daemon_id.clone(),
        provider: profile.provider.clone(),
        account_profile: profile.profile_id.clone(),
        label: action_label,
    };
    let card_id = card_id(profile);
    let store = runtime_state.durable_state_store();
    if store
        .person_inbox_all_notices(&profile.owner_user_id, now_ms)?
        .iter()
        .any(|notice| {
            notice.card_id == card_id
                && notice.title == title
                && notice.body.as_ref() == Some(&body)
        })
    {
        return Ok(());
    }
    store.replace_person_notice(StoredNotice {
        card_id,
        owner_user_id: profile.owner_user_id.clone(),
        session_id: String::new(),
        agent_id: format!("{ORIGIN}{}", profile.profile_id),
        title,
        body: Some(body),
        link: Some(format!(
            "{TARGET}{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&action).map_err(|_| {
                refused(
                    "The account sign-in action could not be saved; refresh the account and try again",
                )
            })?)
        )),
        priority,
        created_at_ms: now_ms,
        read: false,
        seen_at_ms: None,
        folded: 0,
    })?;
    runtime_state.record_person_inbox_change();
    Ok(())
}

fn provider_sign_in_notice_copy(key: &str, vars: &[(&str, &str)]) -> String {
    let template = crate::session::runtime_card_copy("provider_sign_in_notice_origin_kernel", key)
        .unwrap_or_else(|| {
            panic!(
                "provider_sign_in_notice_origin_kernel copy `{key}` must be registered in docs/runtime-card-types.json"
            )
        });
    let mut rendered = template.to_string();
    for (name, value) in vars {
        rendered = rendered.replace(&format!("{{{name}}}"), value);
    }
    rendered
}

fn upsert_claude_expiry_notice(
    runtime_state: &KernelRuntimeState,
    config: &crate::config::DaemonConfig,
    profile: &ProviderAccountProfile,
    status: crate::provider::ClaudeSetupTokenExpiryStatus,
    now_ms: u64,
) -> Result<(), DaemonError> {
    let machine = config
        .machine_name()
        .unwrap_or_else(|| config.host_machine_id.clone());
    let (title, body, priority) = match status {
        crate::provider::ClaudeSetupTokenExpiryStatus::ExpiringSoon { expires_at_ms } => {
            // The text names the end date, not the days left: it stays the same from day to day,
            // so a reminder the owner dismissed stays dismissed.
            let end_date = i64::try_from(expires_at_ms)
                .ok()
                .and_then(chrono::DateTime::from_timestamp_millis)
                .map(|end| end.format("%-d %B %Y").to_string())
                .unwrap_or_default();
            (
                provider_sign_in_notice_copy(
                    "claude_setup_token_expiring_title",
                    &[("machine", &machine)],
                ),
                provider_sign_in_notice_copy(
                    "claude_setup_token_expiring_body",
                    &[
                        ("account", &profile.label),
                        ("machine", &machine),
                        ("end_date", &end_date),
                    ],
                ),
                PersonInboxPriority::High,
            )
        }
        crate::provider::ClaudeSetupTokenExpiryStatus::Expired { .. } => (
            provider_sign_in_notice_copy(
                "claude_setup_token_expired_title",
                &[("machine", &machine)],
            ),
            provider_sign_in_notice_copy(
                "claude_setup_token_expired_body",
                &[("account", &profile.label), ("machine", &machine)],
            ),
            PersonInboxPriority::High,
        ),
        crate::provider::ClaudeSetupTokenExpiryStatus::Valid { .. } => return Ok(()),
    };
    upsert_provider_sign_in_notice(
        runtime_state,
        config,
        profile,
        SignInNoticeContent {
            title,
            body,
            action_label: provider_sign_in_notice_copy(
                "claude_setup_token_renew_action",
                &[("machine", &machine)],
            ),
            priority,
            now_ms,
        },
    )
}

fn notice_matches_profile(notice: &StoredNotice, profile: &ProviderAccountProfile) -> bool {
    if notice.card_id == card_id(profile) {
        return true;
    }
    matches!(
        action(notice),
        Some(PersonInboxNoticeAction::ProviderSignIn {
            provider,
            account_profile,
            ..
        }) if provider == profile.provider && account_profile == profile.profile_id
    )
}

impl KernelRuntimeState {
    pub(crate) fn clear_provider_account_sign_in_notice(
        &self,
        profile: &ProviderAccountProfile,
    ) -> Result<(), DaemonError> {
        let store = self.durable_state_store();
        let matching: Vec<String> = store
            .person_inbox_all_notices(&profile.owner_user_id, unix_epoch_ms())?
            .into_iter()
            .filter(|notice| notice_matches_profile(notice, profile))
            .map(|notice| notice.card_id)
            .collect();
        if !matching.is_empty() {
            for id in matching {
                store.remove_person_notice(&profile.owner_user_id, &id)?;
            }
            self.record_person_inbox_change();
        }
        Ok(())
    }

    pub(crate) async fn reconcile_provider_account_sign_in_notice(
        &self,
        profile: &ProviderAccountProfile,
    ) -> Result<(), DaemonError> {
        if profile.auth_error.is_some() {
            return self.notify_provider_account_sign_in(profile).await;
        }
        if !profile_needs_sign_in(profile) {
            let now_ms = unix_epoch_ms();
            if let Some(status) = claude_token_expiry_warning(self, profile, now_ms) {
                let config = self.config_snapshot().await;
                return upsert_claude_expiry_notice(self, &config, profile, status, now_ms);
            }
            self.clear_provider_account_sign_in_notice(profile)?;
        }
        Ok(())
    }

    pub(crate) async fn notify_provider_account_sign_in(
        &self,
        profile: &ProviderAccountProfile,
    ) -> Result<(), DaemonError> {
        let config = self.config_snapshot().await;
        let machine = config
            .machine_name()
            .unwrap_or_else(|| config.host_machine_id.clone());
        let title = format!("Sign in again on {machine}");
        let body = profile
            .auth_error
            .clone()
            .unwrap_or_else(|| format!("Sign in again to {} on {machine}", profile.label));
        upsert_provider_sign_in_notice(
            self,
            &config,
            profile,
            SignInNoticeContent {
                title,
                body,
                action_label: format!("Sign in again on {machine}"),
                priority: PersonInboxPriority::High,
                now_ms: unix_epoch_ms(),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_agent_links_cannot_become_provider_sign_in_actions() {
        let expected = PersonInboxNoticeAction::ProviderSignIn {
            kernel_id: "target".into(),
            provider: "codex".into(),
            account_profile: "work".into(),
            label: "Sign in on target".into(),
        };
        let mut notice = StoredNotice {
            card_id: "test".into(),
            owner_user_id: "owner".into(),
            session_id: "room".into(),
            agent_id: "provider-account:work".into(),
            title: "Sign in".into(),
            body: None,
            link: Some(format!(
                "{TARGET}{}",
                URL_SAFE_NO_PAD.encode(serde_json::to_vec(&expected).unwrap())
            )),
            priority: PersonInboxPriority::High,
            created_at_ms: 1,
            read: false,
            seen_at_ms: None,
            folded: 0,
        };
        assert_eq!(action(&notice), None, "agent links always belong to a Room");
        notice.session_id.clear();
        notice.agent_id = "ordinary-agent".into();
        assert_eq!(action(&notice), None);
        notice.agent_id = "provider-account:work".into();
        assert_eq!(action(&notice), Some(expected));
        assert!(
            is_sign_in_notice(&notice),
            "the sign-in request is the kernel's own notice"
        );
        notice.agent_id = "ordinary-agent".into();
        assert!(!is_sign_in_notice(&notice));
    }
}

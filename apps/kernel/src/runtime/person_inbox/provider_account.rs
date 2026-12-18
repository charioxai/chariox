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
        Ok(Some(profile)) => profile_needs_sign_in(&profile),
        Ok(None) => false,
        Err(_) => true,
    }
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
        let action = PersonInboxNoticeAction::ProviderSignIn {
            kernel_id: config.daemon_id.clone(),
            provider: profile.provider.clone(),
            account_profile: profile.profile_id.clone(),
            label: format!("Sign in again on {machine}"),
        };
        let now = unix_epoch_ms();
        let card_id = card_id(profile);
        let store = self.durable_state_store();
        if store
            .person_inbox_all_notices(&profile.owner_user_id, now)?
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
            card_id, owner_user_id: profile.owner_user_id.clone(), session_id: String::new(),
            agent_id: format!("{ORIGIN}{}", profile.profile_id), title, body: Some(body),
            link: Some(format!("{TARGET}{}", URL_SAFE_NO_PAD.encode(serde_json::to_vec(&action)
                .map_err(|_| refused("The account sign-in action could not be saved; refresh the account and try again"))?))),
            priority: PersonInboxPriority::High,
            created_at_ms: now, read: false, seen_at_ms: None, folded: 0,
        })?;
        self.record_person_inbox_change();
        Ok(())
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

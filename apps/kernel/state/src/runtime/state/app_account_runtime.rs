//! The owner binds one of their Vault entries to a credentialed destination or
//! TCP/TLS endpoints an installation's signed manifest declares. Only the owner
//! can: there is no agent tool for it, and the App sees an account's label,
//! never its secret value.
use super::KernelRuntimeState;
use crate::durable_state::app_accounts::{
    AccountAuthKind, AccountBinding, AccountCommand, AccountEndpoint,
};
use crate::durable_state::app_active_release::ActiveReleaseError;
use crate::local::{
    AppAccountAuthKind, AppAccountEndpoint, AppAccountSummary, AppCredentialSummary,
    AppRequestErrorCode, LocalDaemonRequest, LocalDaemonResponse,
};
use chariox_app_package::Capabilities;

pub fn account_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn map_auth_kind_in(kind: AppAccountAuthKind) -> AccountAuthKind {
    match kind {
        AppAccountAuthKind::HttpBearer => AccountAuthKind::HttpBearer,
        AppAccountAuthKind::Secret => AccountAuthKind::Secret,
        AppAccountAuthKind::Oauth2 => AccountAuthKind::Oauth2,
    }
}

fn map_auth_kind_out(kind: AccountAuthKind) -> AppAccountAuthKind {
    match kind {
        AccountAuthKind::HttpBearer => AppAccountAuthKind::HttpBearer,
        AccountAuthKind::Secret => AppAccountAuthKind::Secret,
        AccountAuthKind::Oauth2 => AppAccountAuthKind::Oauth2,
    }
}

/// The Vault entry of a provider sign-in is connected as one, never as a plain password or key.
fn only_with_oauth2(made_by_sign_in: bool) -> Result<(), AppRequestErrorCode> {
    if made_by_sign_in {
        return Err(AppRequestErrorCode::InvalidRequest);
    }
    Ok(())
}

fn valid_endpoint(ep: &AppAccountEndpoint, allowed_ports: &[u16]) -> bool {
    let host = ep.host.trim();
    !host.is_empty()
        && host.len() <= 253
        && !host.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        && allowed_ports.contains(&ep.port)
}

impl KernelRuntimeState {
    /// Mail's manual setup reuses an existing app password. The owner chooses
    /// the DAV server, and the Vault must already authorize that destination.
    pub async fn mail_calendar_host(
        &self,
        owner: String,
        installation: String,
        input: serde_json::Value,
    ) -> Result<serde_json::Value, crate::local::AppViewChannelError> {
        use super::app_view_runtime::view_error;
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Setup {
            account: String,
            host: String,
            expected: Option<String>,
        }
        let Setup {
            account,
            host,
            expected,
        } = serde_json::from_value(input)
            .map_err(|_| view_error("INVALID_INPUT", "Choose an account and CalDAV server."))?;
        let host = host.trim().to_ascii_lowercase();
        if host.is_empty()
            || host.len() > 253
            || !host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
        {
            return Err(view_error(
                "INVALID_INPUT",
                "Enter a CalDAV server name without a path.",
            ));
        }
        let store = self.owned.durable_state_store.clone();
        let vault = self
            .home_runtime_secret_service()
            .map_err(|_| view_error("ACCOUNT_UNAVAILABLE", "Unlock Vault and try again."))?;
        let permit = self
            .app_control()
            .try_admit()
            .map_err(|_| view_error("BUSY", "Try again in a moment."))?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let denied = || {
                view_error(
                    "ACCOUNT_UNAVAILABLE",
                    "Connect the app password in Mail and allow the CalDAV server in Vault.",
                )
            };
            if !store
                .app_installation_is_kernel_pinned(&owner, &installation)
                .map_err(|_| denied())?
                || store
                    .get_app_installation(&owner, &installation)
                    .map_err(|_| denied())?
                    .app_id
                    != crate::local::BUILTIN_MAIL_APP_ID
            {
                return Err(denied());
            }
            let grant = store
                .app_account(&owner, &installation, &account)
                .map_err(|_| denied())?
                .ok_or_else(denied)?;
            if grant.auth_kind != AccountAuthKind::Secret
                || expected.is_some_and(|id| id != grant.vault_binding_id)
            {
                return Err(denied());
            }
            let allowed = vault
                .validate_app_tcp_account(&grant.vault_credential_id, &[(host.clone(), 443)])
                .map_err(|_| denied())?;
            if allowed.allowed_hosts.is_empty() {
                return Err(denied());
            }
            let revision = format!("vb-{:016x}", rand::random::<u64>());
            store
                .app_account_command(AccountCommand::Calendar {
                    owner: owner.clone(),
                    installation: installation.clone(),
                    account: account.clone(),
                    expected: grant.vault_binding_id,
                    host: Some(host),
                    revision: revision.clone(),
                })
                .map_err(|_| denied())?;
            crate::runtime::app_tcp::fence_account_streams(&owner, &installation, &account);
            Ok(serde_json::json!({"bindingId":revision}))
        })
        .await
        .map_err(|_| view_error("BUSY", "Try connecting Calendar again."))?
    }

    pub async fn app_account_request(
        &self,
        owner: String,
        installation: String,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        let capabilities = self.app_account_capabilities(&owner, &installation).await;
        let destinations = capabilities.as_ref().map(|caps| {
            caps.network
                .iter()
                .filter(|destination| destination.credential.is_some())
                .cloned()
                .collect::<Vec<_>>()
        });
        let command = match request {
            LocalDaemonRequest::GrantAppAccount(request) => {
                if !account_name(&request.account) {
                    return Err(AppRequestErrorCode::InvalidRequest);
                }
                let auth_kind = request
                    .auth_kind
                    .map(map_auth_kind_in)
                    .unwrap_or(AccountAuthKind::HttpBearer);
                let binding = match auth_kind {
                    AccountAuthKind::HttpBearer => {
                        let destination = destinations
                            .as_ref()
                            .map_err(|err| (*err).clone())?
                            .iter()
                            .find(|destination| {
                                destination.credential.as_deref()
                                    == Some(request.credential.as_str())
                            })
                            .ok_or(AppRequestErrorCode::InvalidRequest)?;
                        self.home_runtime_secret_service()
                            .and_then(|service| {
                                service
                                    .validate_app_account(
                                        &request.vault_credential_id,
                                        &destination.origin,
                                    )
                                    .map(crate::credential::made_by_sign_in)
                            })
                            .map_err(|_| AppRequestErrorCode::InvalidRequest)
                            .and_then(only_with_oauth2)?;
                        AccountBinding::http(
                            request.account.clone(),
                            request.credential,
                            request.vault_credential_id,
                            request.allow,
                            crate::session::unix_epoch_ms(),
                        )
                    }
                    AccountAuthKind::Secret | AccountAuthKind::Oauth2 => {
                        let caps = capabilities.as_ref().map_err(Clone::clone)?;
                        let tcp = caps
                            .tcp
                            .as_ref()
                            .ok_or(AppRequestErrorCode::InvalidRequest)?;
                        if request.tcp_endpoints.is_empty()
                            || !request
                                .tcp_endpoints
                                .iter()
                                .all(|ep| valid_endpoint(ep, &tcp.allowed_ports))
                        {
                            return Err(AppRequestErrorCode::InvalidRequest);
                        }
                        // A provider sign-in goes only where the signed package says.
                        if auth_kind == AccountAuthKind::Oauth2
                            && !caps.sign_in.iter().any(|sign_in| {
                                sign_in.credential == request.credential
                                    && request.tcp_endpoints.iter().all(|asked| {
                                        sign_in.endpoints.iter().any(|offered| {
                                            offered.host.eq_ignore_ascii_case(asked.host.trim())
                                                && offered.port == asked.port
                                                && offered.starttls == asked.starttls
                                        })
                                    })
                            })
                        {
                            return Err(AppRequestErrorCode::InvalidRequest);
                        }
                        let all_endpoints: Vec<(String, u16)> = request
                            .tcp_endpoints
                            .iter()
                            .map(|ep| (ep.host.trim().to_ascii_lowercase(), ep.port))
                            .collect();
                        self.home_runtime_secret_service()
                            .and_then(|service| {
                                service
                                    .validate_app_tcp_account(
                                        &request.vault_credential_id,
                                        &all_endpoints,
                                    )
                                    .map(crate::credential::made_by_sign_in)
                            })
                            .map_err(|_| AppRequestErrorCode::InvalidRequest)
                            .and_then(|sign_in| match auth_kind {
                                AccountAuthKind::Oauth2 => Ok(()),
                                _ => only_with_oauth2(sign_in),
                            })?;
                        AccountBinding {
                            account: request.account.clone(),
                            credential: request.credential,
                            vault_credential_id: request.vault_credential_id,
                            vault_binding_id: format!("vb-{:016x}", rand::random::<u64>()),
                            allow: request.allow,
                            auth_kind,
                            tcp_endpoints: request
                                .tcp_endpoints
                                .into_iter()
                                .map(|ep| AccountEndpoint {
                                    host: ep.host.trim().to_ascii_lowercase(),
                                    port: ep.port,
                                    starttls: ep.starttls,
                                })
                                .collect(),
                            bound_at_ms: crate::session::unix_epoch_ms(),
                        }
                    }
                };
                Some(AccountCommand::Bind {
                    owner: owner.clone(),
                    installation: installation.clone(),
                    binding,
                })
            }
            LocalDaemonRequest::RevokeAppAccount(request) => Some(AccountCommand::Revoke {
                owner: owner.clone(),
                installation: installation.clone(),
                account: request.account,
            }),
            LocalDaemonRequest::ListAppAccounts(_) => None,
            _ => return Err(AppRequestErrorCode::InvalidRequest),
        };
        let fence_target = match &command {
            Some(AccountCommand::Calendar {
                owner,
                installation,
                account,
                ..
            })
            | Some(AccountCommand::Revoke {
                owner,
                installation,
                account,
            }) => Some((owner.clone(), installation.clone(), account.clone())),
            Some(AccountCommand::Bind {
                owner,
                installation,
                binding,
            }) => Some((owner.clone(), installation.clone(), binding.account.clone())),
            None => None,
        };
        let store = self.owned.durable_state_store.clone();
        let permit = self.app_control().try_admit()?;
        let (list_owner, list_installation) = (owner.clone(), installation.clone());
        let accounts = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if let Some(command) = command {
                store.app_account_command(command)?;
            }
            store.app_accounts(&list_owner, &list_installation)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
        .map_err(|code| match code {
            "NOT_FOUND" => AppRequestErrorCode::NotFound,
            "LIMIT_EXCEEDED" => AppRequestErrorCode::LimitExceeded,
            _ => AppRequestErrorCode::StorageUnavailable,
        })?;
        if let Some((fence_owner, fence_installation, fence_account)) = fence_target {
            crate::runtime::app_tcp::fence_account_streams(
                &fence_owner,
                &fence_installation,
                &fence_account,
            );
        }
        Ok(LocalDaemonResponse::AppAccounts {
            installation_id: installation,
            credentials: destinations
                .unwrap_or_default()
                .iter()
                .filter_map(|destination| {
                    Some(AppCredentialSummary {
                        credential: destination.credential.clone()?,
                        origin: destination.origin.clone(),
                        routes: destination.routes.len() as u32,
                        safety: destination.routes.iter().map(|route| route.safety).max()?,
                    })
                })
                .collect(),
            accounts: accounts
                .into_iter()
                .map(|binding| AppAccountSummary {
                    account: binding.account,
                    credential: binding.credential,
                    vault_credential_id: binding.vault_credential_id,
                    allow: binding.allow,
                    bound_at_ms: binding.bound_at_ms,
                    vault_binding_id: (!binding.vault_binding_id.is_empty())
                        .then_some(binding.vault_binding_id),
                    auth_kind: (binding.auth_kind != AccountAuthKind::HttpBearer)
                        .then_some(map_auth_kind_out(binding.auth_kind)),
                    tcp_endpoints: binding
                        .tcp_endpoints
                        .into_iter()
                        .map(|ep| AppAccountEndpoint {
                            host: ep.host,
                            port: ep.port,
                            starttls: ep.starttls,
                        })
                        .collect(),
                })
                .collect(),
        })
    }

    pub async fn app_account_capabilities(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<Capabilities, AppRequestErrorCode> {
        let store = self.owned.durable_state_store.clone();
        let (owner, installation) = (owner.to_owned(), installation.to_owned());
        let permit = self.app_control().try_admit()?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store.active_app_connection_capabilities(&owner, &installation)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
        .map_err(|error| match error {
            ActiveReleaseError::NotActive => AppRequestErrorCode::NotFound,
            ActiveReleaseError::Untrusted
            | ActiveReleaseError::Invalid
            | ActiveReleaseError::IncompatibleContract => AppRequestErrorCode::Conflict,
            ActiveReleaseError::Unavailable | ActiveReleaseError::Storage => {
                AppRequestErrorCode::StorageUnavailable
            }
        })
    }
}

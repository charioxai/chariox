// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Calendar uses its own direct grants (`calendar-account`) or borrows an explicit
//! Mail grant (`mail-calendar`). Lookup, stream fencing and revocation stay on the
//! owning installation so no credential or grant is copied.
use super::{remote, AccountAuthKind, AccountBinding, AppTcpBroker, RemoteError};
use chariox_app_package::RouteSafety;
use serde_json::{json, Value};

fn allowed_calendar_binding(
    binding: &AccountBinding,
    expected_credential: &str,
    host: &str,
    port: u16,
) -> bool {
    binding.credential == expected_credential
        && binding.allow == RouteSafety::Write
        && port == 443
        && binding.matches_tcp_endpoint(host, port)
        && match binding.auth_kind {
            AccountAuthKind::Secret => true,
            AccountAuthKind::Oauth2 => matches!(host, "www.googleapis.com" | "graph.microsoft.com"),
            AccountAuthKind::HttpBearer => false,
        }
}

pub fn shared(binding: &AccountBinding, host: &str, port: u16) -> bool {
    allowed_calendar_binding(binding, "mail-calendar", host, port)
}

pub fn direct(binding: &AccountBinding, host: &str, port: u16) -> bool {
    allowed_calendar_binding(binding, "calendar-account", host, port)
}

pub fn allowed_for_source(
    binding: &AccountBinding,
    source_installation: &str,
    caller_installation: &str,
    host: &str,
    port: u16,
) -> bool {
    if source_installation == caller_installation {
        direct(binding, host, port)
    } else {
        shared(binding, host, port)
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarAccount {
    account: String,
    host: String,
    binding_id: String,
    auth_kind: &'static str,
    #[serde(skip)]
    installation: String,
}

fn unavailable() -> RemoteError {
    remote("STORAGE_UNAVAILABLE", "Cannot read calendar accounts")
}

impl AppTcpBroker {
    fn require_builtin(&self, app_id: &str) -> Result<(), RemoteError> {
        let inner = &self.inner;
        let app = inner
            .store
            .get_app_installation(&inner.owner, &inner.installation)
            .map_err(|_| unavailable())?;
        if app.app_id != app_id
            || !inner
                .store
                .app_installation_is_kernel_pinned(&inner.owner, &inner.installation)
                .map_err(|_| unavailable())?
        {
            return Err(remote(
                "CAPABILITY_DENIED",
                "Only the built-in App can manage its shared accounts",
            ));
        }
        Ok(())
    }

    fn list_calendars(&self) -> Result<Vec<CalendarAccount>, RemoteError> {
        self.require_builtin("com.chariox.calendar")?;
        let store = &self.inner.store;
        let owner = &self.inner.owner;
        let own_installation = &self.inner.installation;
        let mut accounts = Vec::new();
        for binding in store
            .app_accounts(owner, own_installation)
            .map_err(|_| unavailable())?
        {
            for endpoint in &binding.tcp_endpoints {
                if direct(&binding, &endpoint.host, endpoint.port) {
                    accounts.push(CalendarAccount {
                        account: binding.account.clone(),
                        host: endpoint.host.clone(),
                        binding_id: binding.vault_binding_id.clone(),
                        auth_kind: binding.auth_kind.as_str(),
                        installation: own_installation.clone(),
                    });
                }
            }
        }
        let mut cursor = None;
        loop {
            let page = store
                .list_app_installations(owner, cursor.as_deref(), 100)
                .map_err(|_| unavailable())?;
            for app in page.installations {
                let installation = app.installation_id;
                if app.app_id != crate::local::BUILTIN_MAIL_APP_ID
                    || app.active.is_none()
                    || !store
                        .app_installation_is_kernel_pinned(owner, &installation)
                        .map_err(|_| unavailable())?
                {
                    continue;
                }
                for binding in store
                    .app_accounts(owner, &installation)
                    .map_err(|_| unavailable())?
                {
                    for endpoint in &binding.tcp_endpoints {
                        if shared(&binding, &endpoint.host, endpoint.port) {
                            accounts.push(CalendarAccount {
                                account: binding.account.clone(),
                                host: endpoint.host.clone(),
                                binding_id: binding.vault_binding_id.clone(),
                                auth_kind: binding.auth_kind.as_str(),
                                installation: installation.clone(),
                            });
                        }
                    }
                }
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        Ok(accounts)
    }

    pub async fn calendar_accounts(&self) -> Result<Vec<CalendarAccount>, RemoteError> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.list_calendars())
            .await
            .map_err(|_| unavailable())?
    }

    pub async fn calendar_source(
        &self,
        label: &str,
        expected: Option<&str>,
        host: &str,
        port: u16,
    ) -> Result<String, RemoteError> {
        self.calendar_accounts()
            .await?
            .into_iter()
            .find(|a| {
                port == 443
                    && a.account == label
                    && Some(a.binding_id.as_str()) == expected
                    && a.host == host
            })
            .map(|a| a.installation)
            .ok_or_else(|| {
                remote(
                    "ACCOUNT_UNKNOWN",
                    "Reconnect the calendar account in Calendar or Mail",
                )
            })
    }

    pub async fn disconnect_calendar(&self, params: Value) -> Result<Value, RemoteError> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Params {
            account: String,
            expected: String,
        }
        let Params { account, expected } = super::parse_params(params)?;
        let this = self.clone();
        tokio::task::spawn_blocking(move || {
            this.require_builtin(crate::local::BUILTIN_MAIL_APP_ID)?;
            let inner = &this.inner;
            let grant = inner
                .store
                .app_account(&inner.owner, &inner.installation, &account)
                .map_err(|_| unavailable())?;
            if let Some(binding) =
                grant.filter(|b| b.credential == "mail-calendar" && b.vault_binding_id == expected)
            {
                inner
                    .store
                    .app_account_command(
                        crate::durable_state::app_accounts::AccountCommand::Calendar {
                            owner: inner.owner.clone(),
                            installation: inner.installation.clone(),
                            account: account.clone(),
                            expected: binding.vault_binding_id,
                            host: None,
                            revision: format!("vb-{:016x}", rand::random::<u64>()),
                        },
                    )
                    .map_err(|_| unavailable())?;
                super::fence_account_streams(&inner.owner, &inner.installation, &account);
            }
            Ok(json!({}))
        })
        .await
        .map_err(|_| unavailable())?
    }

    pub async fn revoke_account(&self, params: Value) -> Result<Value, RemoteError> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Params {
            account: String,
            expected: String,
        }
        let Params { account, expected } = super::parse_params(params)?;
        let this = self.clone();
        tokio::task::spawn_blocking(move || {
            this.require_builtin(crate::local::BUILTIN_MAIL_APP_ID)?;
            let inner = &this.inner;
            inner
                .store
                .app_account_command(
                    crate::durable_state::app_accounts::AccountCommand::RevokeChecked {
                        owner: inner.owner.clone(),
                        installation: inner.installation.clone(),
                        account: account.clone(),
                        expected_binding_id: expected,
                    },
                )
                .map_err(|_| unavailable())?;
            super::fence_account_streams(&inner.owner, &inner.installation, &account);
            Ok(json!({}))
        })
        .await
        .map_err(|_| unavailable())?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable_state::app_accounts::AccountEndpoint;

    #[test]
    fn calendar_requires_explicit_grant_and_https_endpoint() {
        let mut grant = AccountBinding::http(
            "work".into(),
            "mail-account".into(),
            "example".into(),
            RouteSafety::Write,
            1,
        );
        grant.auth_kind = AccountAuthKind::Oauth2;
        for (host, port) in [("www.googleapis.com", 443), ("smtp.gmail.com", 465)] {
            grant.tcp_endpoints.push(AccountEndpoint {
                host: host.into(),
                port,
                starttls: false,
            });
        }
        assert!(!shared(&grant, "www.googleapis.com", 443));
        grant.credential = "mail-calendar".into();
        assert!(shared(&grant, "www.googleapis.com", 443));
        assert!(!shared(&grant, "graph.microsoft.com", 443));
        assert!(!shared(&grant, "smtp.gmail.com", 465));
        assert!(!direct(&grant, "www.googleapis.com", 443));
        grant.credential = "calendar-account".into();
        assert!(direct(&grant, "www.googleapis.com", 443));
        assert!(!direct(&grant, "graph.microsoft.com", 443));
        assert!(!direct(&grant, "smtp.gmail.com", 465));
        let mut dav = AccountBinding::http(
            "dav".into(),
            "calendar-account".into(),
            "vault-dav".into(),
            RouteSafety::Write,
            2,
        );
        dav.auth_kind = AccountAuthKind::Secret;
        dav.tcp_endpoints.push(AccountEndpoint {
            host: "caldav.example.org".into(),
            port: 443,
            starttls: false,
        });
        assert!(direct(&dav, "caldav.example.org", 443));
        assert!(!direct(&dav, "caldav.example.org", 8443));
        assert!(!shared(&dav, "caldav.example.org", 443));
    }
}

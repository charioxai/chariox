//! The owner's accounts an installation may call a credentialed destination or
//! bound TCP/TLS endpoint with. A binding names a Vault entry and how much
//! authority the owner gives the App through it; the value stays in the Vault
//! and this table holds only the entry's id and allowed endpoints.
use super::{DurableKernelStateStore, DurableWriterRequest};
use chariox_app_package::RouteSafety;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::sync::mpsc;

/// Accounts per installation.
const MAX_ACCOUNTS: i64 = 16;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountEndpoint {
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub starttls: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountAuthKind {
    #[default]
    HttpBearer,
    Secret,
    Oauth2,
}

impl AccountAuthKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HttpBearer => "http_bearer",
            Self::Secret => "secret",
            Self::Oauth2 => "oauth2",
        }
    }

    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "http_bearer" => Some(Self::HttpBearer),
            "secret" => Some(Self::Secret),
            "oauth2" => Some(Self::Oauth2),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountBinding {
    pub account: String,
    /// The manifest's credential label this account answers to.
    pub credential: String,
    pub vault_credential_id: String,
    /// Immutable generation id minted on bind/rebind so stale grants & streams are fenced.
    pub vault_binding_id: String,
    pub auth_kind: AccountAuthKind,
    /// Allowed `(host, port)` TCP/TLS endpoints for Vault-backed App accounts.
    pub tcp_endpoints: Vec<AccountEndpoint>,
    pub allow: RouteSafety,
    pub bound_at_ms: u64,
}

impl AccountBinding {
    pub fn http(
        account: String,
        credential: String,
        vault_credential_id: String,
        allow: RouteSafety,
        bound_at_ms: u64,
    ) -> Self {
        Self {
            vault_binding_id: format!("vb-{bound_at_ms}-{vault_credential_id}"),
            account,
            credential,
            vault_credential_id,
            auth_kind: AccountAuthKind::HttpBearer,
            tcp_endpoints: Vec::new(),
            allow,
            bound_at_ms,
        }
    }

    pub fn matches_tcp_endpoint(&self, host: &str, port: u16) -> bool {
        let host_lower = host.trim_end_matches('.').to_ascii_lowercase();
        self.tcp_endpoints.iter().any(|ep| {
            ep.port == port
                && ep
                    .host
                    .trim_end_matches('.')
                    .eq_ignore_ascii_case(&host_lower)
        })
    }
}

pub enum AccountCommand {
    Calendar {
        owner: String,
        installation: String,
        account: String,
        expected: String,
        host: Option<String>,
        revision: String,
    },
    Bind {
        owner: String,
        installation: String,
        binding: AccountBinding,
    },
    BindChecked {
        owner: String,
        installation: String,
        binding: AccountBinding,
        /// When `Some("")`, the account label must not already have a binding.
        /// When `Some(id)`, an existing binding must have `vault_binding_id == id`.
        expected_binding_id: Option<String>,
    },
    Revoke {
        owner: String,
        installation: String,
        account: String,
    },
    RevokeChecked {
        owner: String,
        installation: String,
        account: String,
        expected_binding_id: String,
    },
}

pub struct AccountRequest {
    command: AccountCommand,
    response: mpsc::Sender<Result<(), &'static str>>,
}

impl std::fmt::Debug for AccountRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AccountRequest(..)")
    }
}

pub fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS app_account_bindings (
            owner_id TEXT NOT NULL,
            installation_id TEXT NOT NULL,
            account TEXT NOT NULL,
            credential TEXT NOT NULL,
            vault_credential_id TEXT NOT NULL,
            allow TEXT NOT NULL,
            bound_at_ms INTEGER NOT NULL,
            vault_binding_id TEXT NOT NULL DEFAULT '',
            auth_kind TEXT NOT NULL DEFAULT 'http_bearer',
            tcp_endpoints_json TEXT NOT NULL DEFAULT '[]',
            PRIMARY KEY (owner_id, installation_id, account)
        );",
    )?;
    for (col, ddl) in [
        ("vault_binding_id", "TEXT NOT NULL DEFAULT ''"),
        ("auth_kind", "TEXT NOT NULL DEFAULT 'http_bearer'"),
        ("tcp_endpoints_json", "TEXT NOT NULL DEFAULT '[]'"),
    ] {
        let has_col: bool = connection
            .prepare("PRAGMA table_info(app_account_bindings)")?
            .query_map([], |row| row.get::<_, String>(1))?
            .filter_map(Result::ok)
            .any(|name| name == col);
        if !has_col {
            connection.execute(
                &format!("ALTER TABLE app_account_bindings ADD COLUMN {col} {ddl}"),
                [],
            )?;
        }
    }
    Ok(())
}

fn allow_word(allow: RouteSafety) -> &'static str {
    match allow {
        RouteSafety::Read => "read",
        RouteSafety::Write => "write",
        RouteSafety::Destructive => "destructive",
    }
}

pub fn forget_inactive(
    connection: &Connection,
    owner: &str,
    installation: &str,
) -> rusqlite::Result<()> {
    connection.execute(
        "DELETE FROM app_account_bindings WHERE owner_id=?1 AND installation_id=?2
           AND NOT EXISTS (SELECT 1 FROM app_installations
                           WHERE installation_id=?2 AND active_json IS NOT NULL)",
        params![owner, installation],
    )?;
    Ok(())
}

fn parse_allow(word: &str) -> Option<RouteSafety> {
    match word {
        "read" => Some(RouteSafety::Read),
        "write" => Some(RouteSafety::Write),
        "destructive" => Some(RouteSafety::Destructive),
        _ => None,
    }
}

fn row_to_binding(row: &rusqlite::Row<'_>) -> rusqlite::Result<AccountBinding> {
    let allow_str: String = row.get(3)?;
    let allow = parse_allow(&allow_str).ok_or(rusqlite::Error::InvalidQuery)?;
    let bound_at_ms: i64 = row.get(4)?;
    let account: String = row.get(0)?;
    let credential: String = row.get(1)?;
    let vault_credential_id: String = row.get(2)?;
    let stored_binding_id: String = row.get(5)?;
    let auth_kind_str: String = row.get(6)?;
    let tcp_json: String = row.get(7)?;
    let auth_kind = AccountAuthKind::parse(&auth_kind_str).unwrap_or(AccountAuthKind::HttpBearer);
    let tcp_endpoints: Vec<AccountEndpoint> = serde_json::from_str(&tcp_json).unwrap_or_default();
    let vault_binding_id = if stored_binding_id.is_empty() {
        format!("vb-{bound_at_ms}-{vault_credential_id}")
    } else {
        stored_binding_id
    };
    Ok(AccountBinding {
        account,
        credential,
        vault_credential_id,
        vault_binding_id,
        auth_kind,
        tcp_endpoints,
        allow,
        bound_at_ms: bound_at_ms as u64,
    })
}

impl DurableKernelStateStore {
    pub fn app_account_command(&self, command: AccountCommand) -> Result<(), &'static str> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::AppAccount(Box::new(AccountRequest {
                command,
                response,
            })))
            .map_err(|_| "STORAGE_UNAVAILABLE")?;
        crate::durable_state::await_writer_response(receiver).map_err(|_| "STORAGE_UNAVAILABLE")?
    }

    pub fn app_accounts(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<Vec<AccountBinding>, &'static str> {
        let connection = self
            .lock_connection("durable_state.app_accounts")
            .map_err(|_| "STORAGE_UNAVAILABLE")?;
        let mut stmt = connection
            .prepare(
                "SELECT account, credential, vault_credential_id, allow, bound_at_ms,
                        vault_binding_id, auth_kind, tcp_endpoints_json
                 FROM app_account_bindings
                 WHERE owner_id=?1 AND installation_id=?2
                 ORDER BY account ASC",
            )
            .map_err(|_| "STORAGE_UNAVAILABLE")?;
        let rows = stmt
            .query_map(params![owner, installation], row_to_binding)
            .map_err(|_| "STORAGE_UNAVAILABLE")?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|_| "STORAGE_UNAVAILABLE")
    }

    pub fn app_account(
        &self,
        owner: &str,
        installation: &str,
        account: &str,
    ) -> Result<Option<AccountBinding>, &'static str> {
        let connection = self
            .lock_connection("durable_state.app_account")
            .map_err(|_| "STORAGE_UNAVAILABLE")?;
        connection
            .query_row(
                "SELECT account, credential, vault_credential_id, allow, bound_at_ms,
                        vault_binding_id, auth_kind, tcp_endpoints_json
                 FROM app_account_bindings
                 WHERE owner_id=?1 AND installation_id=?2 AND account=?3",
                params![owner, installation, account],
                row_to_binding,
            )
            .optional()
            .map_err(|_| "STORAGE_UNAVAILABLE")
    }
}

pub fn execute(connection: &mut Connection, request: AccountRequest) {
    let result = apply(connection, request.command);
    let _ = request.response.send(result);
}

fn storage<E>(_: E) -> &'static str {
    "STORAGE_UNAVAILABLE"
}

fn apply(connection: &mut Connection, command: AccountCommand) -> Result<(), &'static str> {
    let transaction = connection.transaction().map_err(storage)?;
    match command {
        AccountCommand::Calendar {
            owner,
            installation,
            account,
            expected,
            host,
            revision,
        } => {
            // A concurrent revoke or rebind must never be undone by stale setup.
            let (kind,json):(String,String)=transaction.query_row(
                "SELECT auth_kind,tcp_endpoints_json FROM app_account_bindings
                 WHERE owner_id=?1 AND installation_id=?2 AND account=?3 AND vault_binding_id=?4 AND allow='write'",
                params![owner,installation,account,expected],|r|Ok((r.get(0)?,r.get(1)?)))
                .optional().map_err(storage)?.ok_or("NOT_FOUND")?;
            let mut endpoints: Vec<AccountEndpoint> =
                serde_json::from_str(&json).map_err(storage)?;
            endpoints.retain(|e| e.port != 443);
            let credential = if let Some(host) = host {
                if kind != "secret" {
                    return Err("INVALID_REQUEST");
                }
                endpoints.push(AccountEndpoint {
                    host,
                    port: 443,
                    starttls: false,
                });
                "mail-calendar"
            } else {
                "mail-account"
            };
            transaction.execute(
                "UPDATE app_account_bindings SET credential=?1,tcp_endpoints_json=?2,vault_binding_id=?3
                 WHERE owner_id=?4 AND installation_id=?5 AND account=?6",
                params![credential,serde_json::to_string(&endpoints).map_err(storage)?,revision,owner,installation,account]
            ).map_err(storage)?;
            super::app_agent_rules::forget_account(&transaction, &owner, &installation, &account)
                .map_err(storage)?;
        }
        AccountCommand::Bind {
            owner,
            installation,
            binding,
        } => {
            apply_bind(&transaction, &owner, &installation, &binding, None)?;
        }
        AccountCommand::BindChecked {
            owner,
            installation,
            binding,
            expected_binding_id,
        } => {
            apply_bind(
                &transaction,
                &owner,
                &installation,
                &binding,
                expected_binding_id.as_deref(),
            )?;
        }
        AccountCommand::Revoke {
            owner,
            installation,
            account,
        } => {
            let removed = transaction
                .execute(
                    "DELETE FROM app_account_bindings
                     WHERE owner_id=?1 AND installation_id=?2 AND account=?3",
                    params![owner, installation, account],
                )
                .map_err(storage)?;
            if removed == 0 {
                return Err("NOT_FOUND");
            }
            super::app_agent_rules::forget_account(&transaction, &owner, &installation, &account)
                .map_err(storage)?;
        }
        AccountCommand::RevokeChecked {
            owner,
            installation,
            account,
            expected_binding_id,
        } => {
            let removed = transaction
                .execute(
                    "DELETE FROM app_account_bindings
                     WHERE owner_id=?1 AND installation_id=?2 AND account=?3 AND vault_binding_id=?4",
                    params![owner, installation, account, expected_binding_id],
                )
                .map_err(storage)?;
            if removed > 0 {
                super::app_agent_rules::forget_account(
                    &transaction,
                    &owner,
                    &installation,
                    &account,
                )
                .map_err(storage)?;
            }
        }
    }
    transaction.commit().map_err(storage)
}

fn apply_bind(
    transaction: &rusqlite::Transaction<'_>,
    owner: &str,
    installation: &str,
    binding: &AccountBinding,
    expected_binding_id: Option<&str>,
) -> Result<(), &'static str> {
    let storage = |_: rusqlite::Error| "STORAGE_UNAVAILABLE";
    let count: i64 = transaction
        .query_row(
            "SELECT COUNT(*) FROM app_account_bindings
             WHERE owner_id=?1 AND installation_id=?2 AND account!=?3",
            params![owner, installation, binding.account],
            |row| row.get(0),
        )
        .map_err(storage)?;
    if count >= MAX_ACCOUNTS {
        return Err("LIMIT_EXCEEDED");
    }
    let prev: Option<(String, String, String, String, String)> = transaction
        .query_row(
            "SELECT vault_binding_id, vault_credential_id, credential, auth_kind, tcp_endpoints_json
             FROM app_account_bindings
             WHERE owner_id=?1 AND installation_id=?2 AND account=?3",
            params![owner, installation, binding.account],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()
        .map_err(storage)?;
    if let Some(expected) = expected_binding_id {
        if expected.is_empty() {
            if prev.is_some() {
                return Err("LABEL_IN_USE");
            }
        } else if prev
            .as_ref()
            .is_some_and(|(prev_binding_id, _, _, _, _)| prev_binding_id != expected)
        {
            return Err("LABEL_IN_USE");
        }
    }
    let mut effective_credential = binding.credential.clone();
    let mut effective_endpoints = binding.tcp_endpoints.clone();
    let mut next_binding_id = binding.vault_binding_id.clone();
    if let Some((prev_binding_id, prev_cred_id, prev_credential, prev_auth_kind, prev_tcp)) = prev {
        let prev_endpoints: Vec<AccountEndpoint> =
            serde_json::from_str(&prev_tcp).unwrap_or_default();
        let same_vault_entry = prev_cred_id == binding.vault_credential_id
            && prev_auth_kind == binding.auth_kind.as_str();
        let binding_has_calendar = effective_endpoints.iter().any(|ep| ep.port == 443);
        let prev_calendar_endpoints: Vec<AccountEndpoint> = prev_endpoints
            .iter()
            .filter(|ep| ep.port == 443)
            .cloned()
            .collect();
        // Saving again with the same Vault entry preserves an already-connected Calendar
        // endpoint and `mail-calendar` credential instead of wiping it.
        if same_vault_entry
            && !binding_has_calendar
            && effective_credential == "mail-account"
            && prev_credential == "mail-calendar"
            && !prev_calendar_endpoints.is_empty()
        {
            effective_credential = "mail-calendar".into();
            effective_endpoints.extend(prev_calendar_endpoints.iter().cloned());
        }
        let prev_mail_endpoints: Vec<&AccountEndpoint> =
            prev_endpoints.iter().filter(|ep| ep.port != 443).collect();
        let next_mail_endpoints: Vec<&AccountEndpoint> = effective_endpoints
            .iter()
            .filter(|ep| ep.port != 443)
            .collect();
        let next_calendar_endpoints: Vec<&AccountEndpoint> = effective_endpoints
            .iter()
            .filter(|ep| ep.port == 443)
            .collect();
        let prev_calendar_refs: Vec<&AccountEndpoint> =
            prev_endpoints.iter().filter(|ep| ep.port == 443).collect();
        let changed = !same_vault_entry
            || prev_credential != effective_credential
            || prev_mail_endpoints != next_mail_endpoints
            || prev_calendar_refs != next_calendar_endpoints;
        if changed {
            super::app_agent_rules::forget_account(
                transaction,
                owner,
                installation,
                &binding.account,
            )
            .map_err(storage)?;
            if next_binding_id.is_empty() || next_binding_id == prev_binding_id {
                next_binding_id =
                    format!("vb-{}-{:016x}", binding.bound_at_ms, rand::random::<u64>());
            }
        } else {
            next_binding_id = prev_binding_id;
        }
    }
    let tcp_json =
        serde_json::to_string(&effective_endpoints).map_err(|_| "STORAGE_UNAVAILABLE")?;
    if next_binding_id.is_empty() {
        next_binding_id = format!("vb-{}-{:016x}", binding.bound_at_ms, rand::random::<u64>());
    }
    transaction
        .execute(
            "INSERT OR REPLACE INTO app_account_bindings
               (owner_id, installation_id, account, credential,
                vault_credential_id, allow, bound_at_ms,
                vault_binding_id, auth_kind, tcp_endpoints_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                owner,
                installation,
                binding.account,
                effective_credential,
                binding.vault_credential_id,
                allow_word(binding.allow),
                binding.bound_at_ms as i64,
                next_binding_id,
                binding.auth_kind.as_str(),
                tcp_json,
            ],
        )
        .map_err(storage)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(account: &str, allow: RouteSafety) -> AccountBinding {
        AccountBinding::http(
            account.into(),
            "github".into(),
            format!("entry-{account}"),
            allow,
            5,
        )
    }

    #[test]
    fn calendar_share_cannot_restore_revoked_or_replaced_password() {
        let mut db = Connection::open_in_memory().unwrap();
        initialize(&db).unwrap();
        super::super::app_agent_rules::initialize(&db).unwrap();
        let mut grant = binding("work", RouteSafety::Write);
        grant.auth_kind = AccountAuthKind::Secret;
        let expected = grant.vault_binding_id.clone();
        apply(
            &mut db,
            AccountCommand::Bind {
                owner: "owner".into(),
                installation: "mail".into(),
                binding: grant,
            },
        )
        .unwrap();
        let share = || AccountCommand::Calendar {
            owner: "owner".into(),
            installation: "mail".into(),
            account: "work".into(),
            expected: expected.clone(),
            host: Some("dav.example.org".into()),
            revision: "next".into(),
        };
        apply(&mut db, share()).unwrap();
        assert_eq!(apply(&mut db, share()), Err("NOT_FOUND"));
    }

    #[test]
    fn bindings_are_per_installation_replaceable_bounded_and_revocable() {
        let root = std::env::temp_dir().join(format!(
            "chariox-app-accounts-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir(&root).unwrap();
        let store = DurableKernelStateStore::open_owned(root.join("kernel.sqlite")).unwrap();
        let bind = |installation: &str, account: &str, allow| {
            store.app_account_command(AccountCommand::Bind {
                owner: "alice".into(),
                installation: installation.into(),
                binding: binding(account, allow),
            })
        };
        bind("github", "work", RouteSafety::Read).unwrap();
        let first_list = store.app_accounts("alice", "github").unwrap();
        assert_eq!(first_list.len(), 1);
        let initial_binding_id = first_list[0].vault_binding_id.clone();
        assert!(!initial_binding_id.is_empty());

        // Identical credential + endpoints re-grant preserves vault_binding_id.
        bind("github", "work", RouteSafety::Write).unwrap();
        let mut expected = binding("work", RouteSafety::Write);
        expected.vault_binding_id = initial_binding_id.clone();
        assert_eq!(
            store.app_accounts("alice", "github").unwrap(),
            vec![expected]
        );
        assert!(store.app_accounts("alice", "todo").unwrap().is_empty());
        assert!(store.app_accounts("bob", "github").unwrap().is_empty());

        // Changing credential rotates vault_binding_id.
        let mut rotated = binding("work", RouteSafety::Write);
        rotated.vault_credential_id = "entry-work-v2".into();
        store
            .app_account_command(AccountCommand::Bind {
                owner: "alice".into(),
                installation: "github".into(),
                binding: rotated,
            })
            .unwrap();
        let after_rotate = store.app_accounts("alice", "github").unwrap();
        assert_ne!(after_rotate[0].vault_binding_id, initial_binding_id);

        for index in 1..MAX_ACCOUNTS {
            bind("github", &format!("extra-{index}"), RouteSafety::Read).unwrap();
        }
        assert_eq!(
            bind("github", "one-too-many", RouteSafety::Read),
            Err("LIMIT_EXCEEDED")
        );
        // Changing an existing account is not a new one.
        bind("github", "work", RouteSafety::Destructive).unwrap();
        let revoke = |account: &str| {
            store.app_account_command(AccountCommand::Revoke {
                owner: "alice".into(),
                installation: "github".into(),
                account: account.into(),
            })
        };
        revoke("work").unwrap();
        assert_eq!(revoke("work"), Err("NOT_FOUND"));
        // Bindings end with the active release.
        let connection = rusqlite::Connection::open(store.path()).unwrap();
        connection
            .execute_batch(
                "INSERT INTO app_installations(installation_id,app_id,owner_id,generation,allocated_generation,active_json)
                 VALUES('github','com.chariox.github','alice',1,1,'{}')",
            )
            .unwrap();
        forget_inactive(&connection, "alice", "github").unwrap();
        assert!(!store.app_accounts("alice", "github").unwrap().is_empty());
        connection
            .execute_batch("UPDATE app_installations SET active_json=NULL")
            .unwrap();
        forget_inactive(&connection, "alice", "github").unwrap();
        assert!(store.app_accounts("alice", "github").unwrap().is_empty());
        let _ = std::fs::remove_dir_all(root);
    }
}

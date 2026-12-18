//! An owner's account for a credentialed destination: the Vault entry's
//! `Authorization` value is read here, inside the kernel, when the request is
//! admitted. The App never receives it, and it is scrubbed from the answer.
use super::{HttpError, Result};
use crate::runtime::app_lifecycle::EventConfig;
use chariox_app_package::GraphqlRoute;
use std::sync::Arc;
use zeroize::Zeroizing;

pub(crate) trait AccountVault: Send + Sync {
    /// The `Authorization` header value of the Vault entry `credential_id`,
    /// which must be bound to HTTP use at exactly `origin`.
    fn authorization(&self, credential_id: &str, origin: &str) -> Result<Zeroizing<String>>;
}

/// Reads the kernel's own Vault through its configuration.
pub(crate) struct KernelAccountVault(pub(crate) EventConfig);

impl KernelAccountVault {
    fn service(&self) -> Result<crate::secret::RuntimeSecretService> {
        let config = self.0.get().ok_or(HttpError::AccountUnavailable)?;
        crate::secret::RuntimeSecretService::with_vault_config(
            crate::credential::load_user_credentials()
                .map_err(|_| HttpError::AccountUnavailable)?,
            &config.snapshot().user_config.credential_vault,
        )
        .map_err(|_| HttpError::AccountUnavailable)
    }

    /// The bare token of the entry `credential_id`, for `git push` to the
    /// repositories of `origin`'s provider (see `app_account_token`).
    pub(crate) fn token(&self, credential_id: &str, origin: &str) -> Result<Zeroizing<String>> {
        self.service()?
            .app_account_token(credential_id, origin)
            .map_err(|_| HttpError::AccountUnavailable)
    }
}

impl AccountVault for KernelAccountVault {
    fn authorization(&self, credential_id: &str, origin: &str) -> Result<Zeroizing<String>> {
        self.service()?
            .app_account_authorization(credential_id, origin)
            .map_err(|_| HttpError::AccountUnavailable)
    }
}

/// The owner's accounts for one installation, read when a request is admitted.
pub(super) struct Accounts<'a> {
    pub(super) store: &'a crate::durable_state::DurableKernelStateStore,
    pub(super) owner: &'a str,
    pub(super) installation: &'a str,
    pub(super) vault: Arc<dyn AccountVault>,
}

/// Deferred account authorization for a GraphQL `POST` route whose required
/// safety depends on the parsed request body. Neither the Vault credential nor
/// any network connection is touched until `authorize` succeeds on the full
/// buffered body.
pub(super) struct DeferredAccountAuth {
    store: crate::durable_state::DurableKernelStateStore,
    owner: String,
    installation: String,
    vault: Arc<dyn AccountVault>,
    label: String,
    credential: String,
    origin: String,
    graphql: GraphqlRoute,
}

impl DeferredAccountAuth {
    /// Parses the buffered GraphQL body, verifies every executed root field is
    /// declared, re-checks the owner's current account binding ceiling, and
    /// only then reads the Vault `Authorization` value.
    pub(super) fn authorize(self, body: &[u8]) -> Result<Zeroizing<String>> {
        let required = super::graphql::required_safety(body, &self.graphql)?;
        let binding = self
            .store
            .app_account(&self.owner, &self.installation, &self.label)
            .map_err(|_| HttpError::Busy)?
            .filter(|binding| binding.credential == self.credential)
            .ok_or(HttpError::AccountUnknown)?;
        if binding.allow < required {
            return Err(HttpError::AccountNotAllowed);
        }
        self.vault
            .authorization(&binding.vault_credential_id, &self.origin)
    }
}

impl Accounts<'_> {
    /// A call as `account:<label>`: the signed route table decides what it is,
    /// the owner's binding decides whether it may be made, and only then is
    /// the Vault value read and attached.
    #[cfg(test)]
    pub(super) fn target(
        &self,
        policy: &super::policy::AppHttpPolicy,
        connection: &str,
        url: &str,
        method: &str,
        headers: &[(String, String)],
    ) -> Result<super::policy::ApprovedTarget> {
        let (target, deferred) = self.prepare(policy, connection, url, method, headers, false)?;
        debug_assert!(deferred.is_none());
        Ok(target)
    }

    /// Prepares an account call. REST routes authorize and attach the Vault
    /// credential immediately; GraphQL routes validate the route, JSON
    /// `Content-Type`, non-empty `has_body`, and binding existence here, then
    /// return `DeferredAccountAuth` so the full body is parsed and authorized
    /// before reading the Vault entry or connecting.
    pub(super) fn prepare(
        &self,
        policy: &super::policy::AppHttpPolicy,
        connection: &str,
        url: &str,
        method: &str,
        headers: &[(String, String)],
        has_body: bool,
    ) -> Result<(super::policy::ApprovedTarget, Option<DeferredAccountAuth>)> {
        let label = connection
            .strip_prefix("account:")
            .filter(|label| !label.is_empty())
            .ok_or(HttpError::ConnectionAuthority)?;
        let call = policy.account_target(url, method, headers)?;
        let binding = self
            .store
            .app_account(self.owner, self.installation, label)
            .map_err(|_| HttpError::Busy)?
            .filter(|binding| binding.credential == call.credential)
            .ok_or(HttpError::AccountUnknown)?;
        if let Some(graphql) = call.graphql {
            if !has_body {
                return Err(HttpError::Invalid);
            }
            return Ok((
                call.target,
                Some(DeferredAccountAuth {
                    store: self.store.clone(),
                    owner: self.owner.to_owned(),
                    installation: self.installation.to_owned(),
                    vault: Arc::clone(&self.vault),
                    label: label.to_owned(),
                    credential: call.credential,
                    origin: call.origin,
                    graphql,
                }),
            ));
        }
        if binding.allow < call.safety {
            return Err(HttpError::AccountNotAllowed);
        }
        let authorization = self
            .vault
            .authorization(&binding.vault_credential_id, &call.origin)?;
        Ok((call.target.with_authorization(authorization), None))
    }
}

/// A Vault holding at most one entry's value, for tests.
#[cfg(test)]
pub(crate) struct FixtureVault(pub(crate) Option<String>);
#[cfg(test)]
impl AccountVault for FixtureVault {
    fn authorization(&self, _: &str, _: &str) -> Result<Zeroizing<String>> {
        self.0
            .clone()
            .map(Zeroizing::new)
            .ok_or(HttpError::AccountUnavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable_state::app_accounts::{AccountBinding, AccountCommand};
    use crate::durable_state::DurableKernelStateStore;
    use chariox_app_package::RouteSafety;

    const PULL: &str = "https://api.github.com/repos/o/r/pulls/7";
    const MERGE: &str = "https://api.github.com/repos/o/r/pulls/7/merge";

    #[test]
    fn a_call_needs_a_route_the_owners_binding_and_a_readable_entry_in_that_order() {
        let root =
            std::env::temp_dir().join(format!("chariox-accounts-{:016x}", rand::random::<u64>()));
        std::fs::create_dir(&root).unwrap();
        let store = DurableKernelStateStore::open_owned(root.join("kernel.sqlite")).unwrap();
        let policy = super::super::policy::fixture_account_policy(
            crate::durable_state::app_state::fixture_http_catalog(&store)
                .app_catalog()
                .clone(),
        );
        let bind = |account: &str, credential: &str, allow| {
            store
                .app_account_command(AccountCommand::Bind {
                    owner: "alice".into(),
                    installation: "github".into(),
                    binding: AccountBinding::http(
                        account.into(),
                        credential.into(),
                        format!("entry-{account}"),
                        allow,
                        1,
                    ),
                })
                .unwrap()
        };
        let call = |vault: &Arc<FixtureVault>, connection: &str, url: &str, method: &str| {
            Accounts {
                store: &store,
                owner: "alice",
                installation: "github",
                vault: Arc::clone(vault) as Arc<dyn AccountVault>,
            }
            .target(&policy, connection, url, method, &[])
            .map(|target| target.authorization().map(str::to_owned))
        };
        let vault = Arc::new(FixtureVault(Some("Bearer ghp_X".into())));

        // No binding yet, then one for another credential label: unknown.
        assert_eq!(
            call(&vault, "account:work", PULL, "GET"),
            Err(HttpError::AccountUnknown)
        );
        bind("work", "gitlab", RouteSafety::Destructive);
        assert_eq!(
            call(&vault, "account:work", PULL, "GET"),
            Err(HttpError::AccountUnknown)
        );
        // A read binding reads, and is refused the destructive route.
        bind("work", "github", RouteSafety::Read);
        assert_eq!(
            call(&vault, "account:work", PULL, "GET"),
            Ok(Some("Bearer ghp_X".into()))
        );
        assert_eq!(
            call(&vault, "account:work", MERGE, "PUT"),
            Err(HttpError::AccountNotAllowed)
        );
        bind("work", "github", RouteSafety::Destructive);
        assert!(call(&vault, "account:work", MERGE, "PUT").is_ok());
        // Another account of the same installation is its own binding.
        assert_eq!(
            call(&vault, "account:home", PULL, "GET"),
            Err(HttpError::AccountUnknown)
        );
        // The route table is checked before anything is read from the Vault.
        let empty = Arc::new(FixtureVault(None));
        assert_eq!(
            call(&empty, "account:work", "https://api.github.com/user", "GET"),
            Err(HttpError::RouteNotDeclared)
        );
        assert_eq!(
            call(&empty, "account:work", PULL, "GET"),
            Err(HttpError::AccountUnavailable)
        );
        // Only `account:<label>` names an account.
        for connection in ["work", "slack-1", "account:", "Account:work"] {
            assert_eq!(
                call(&vault, connection, PULL, "GET"),
                Err(HttpError::ConnectionAuthority),
                "{connection}"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn graphql_route_enforces_per_root_field_safety_before_reading_vault() {
        use serde_json::json;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingVault {
            reads: AtomicUsize,
        }
        impl AccountVault for CountingVault {
            fn authorization(&self, _: &str, _: &str) -> Result<Zeroizing<String>> {
                self.reads.fetch_add(1, Ordering::AcqRel);
                Ok(Zeroizing::new("Bearer ghp_GraphQL".into()))
            }
        }

        let root = std::env::temp_dir().join(format!(
            "chariox-accounts-gql-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir(&root).unwrap();
        let store = DurableKernelStateStore::open_owned(root.join("kernel.sqlite")).unwrap();
        let policy = super::super::policy::fixture_graphql_account_policy(
            crate::durable_state::app_state::fixture_http_catalog(&store)
                .app_catalog()
                .clone(),
        );
        let bind = |allow| {
            store
                .app_account_command(AccountCommand::Bind {
                    owner: "alice".into(),
                    installation: "github".into(),
                    binding: AccountBinding::http(
                        "work".into(),
                        "github".into(),
                        "entry-work".into(),
                        allow,
                        1,
                    ),
                })
                .unwrap()
        };
        let vault = Arc::new(CountingVault {
            reads: AtomicUsize::new(0),
        });
        let graphql_url = "https://api.github.com/graphql";
        let json_headers = vec![("content-type".to_owned(), "application/json".to_owned())];
        let run = |payload: &[u8]| {
            let (target, deferred) = Accounts {
                store: &store,
                owner: "alice",
                installation: "github",
                vault: Arc::clone(&vault) as Arc<dyn AccountVault>,
            }
            .prepare(
                &policy,
                "account:work",
                graphql_url,
                "POST",
                &json_headers,
                true,
            )?;
            assert!(
                target.authorization().is_none(),
                "Vault must not be read before body inspection"
            );
            let deferred = deferred.expect("graphql route uses deferred body authorization");
            deferred
                .authorize(payload)
                .map(|auth| auth.as_str().to_owned())
        };

        // Missing hasBody or non-JSON content-type refused at open before any Vault read.
        bind(RouteSafety::Destructive);
        assert_eq!(
            Accounts {
                store: &store,
                owner: "alice",
                installation: "github",
                vault: Arc::clone(&vault) as Arc<dyn AccountVault>,
            }
            .prepare(
                &policy,
                "account:work",
                graphql_url,
                "POST",
                &json_headers,
                false,
            )
            .err(),
            Some(HttpError::Invalid)
        );
        assert_eq!(
            Accounts {
                store: &store,
                owner: "alice",
                installation: "github",
                vault: Arc::clone(&vault) as Arc<dyn AccountVault>,
            }
            .prepare(
                &policy,
                "account:work",
                graphql_url,
                "POST",
                &[("content-type".into(), "application/graphql".into())],
                true,
            )
            .err(),
            Some(HttpError::Invalid)
        );
        assert_eq!(vault.reads.load(Ordering::Acquire), 0);

        let read_query = serde_json::to_vec(&json!({
            "query": "query { repository(owner: \"o\", name: \"r\") { id } }"
        }))
        .unwrap();
        let write_mutation = serde_json::to_vec(&json!({
            "query": "mutation { removeLabelsFromLabelable(input: {}) { clientMutationId } }"
        }))
        .unwrap();
        let delete_mutation = serde_json::to_vec(&json!({
            "query": "mutation { updateRefs(input: {}) { clientMutationId } }"
        }))
        .unwrap();
        let aliased_delete = serde_json::to_vec(&json!({
            "query": "mutation { removeLabelsFromLabelable: updateRefs(input: {}) { clientMutationId } }"
        }))
        .unwrap();
        let fragment_delete = serde_json::to_vec(&json!({
            "query": "mutation { ...F } fragment F on Mutation { updateRefs(input: {}) { clientMutationId } }"
        }))
        .unwrap();
        let mixed_mutation = serde_json::to_vec(&json!({
            "query": "mutation { removeLabelsFromLabelable(input: {}) { clientMutationId } updateRefs(input: {}) { clientMutationId } }"
        }))
        .unwrap();
        let two_ops_no_name = serde_json::to_vec(&json!({
            "query": "query A { viewer { login } } mutation B { updateRefs(input: {}) { clientMutationId } }"
        }))
        .unwrap();
        let unlisted = serde_json::to_vec(&json!({
            "query": "mutation { deleteRepository(input: {}) { clientMutationId } }"
        }))
        .unwrap();

        // 1. Write-only grant: ordinary query & write mutation pass; ALL updateRefs paths refused with 0 Vault reads.
        bind(RouteSafety::Write);
        assert_eq!(run(&read_query), Ok("Bearer ghp_GraphQL".into()));
        assert_eq!(run(&write_mutation), Ok("Bearer ghp_GraphQL".into()));
        let reads_before_refusals = vault.reads.load(Ordering::Acquire);
        assert_eq!(reads_before_refusals, 2);
        for refused in [
            &delete_mutation,
            &aliased_delete,
            &fragment_delete,
            &mixed_mutation,
        ] {
            assert_eq!(run(refused), Err(HttpError::AccountNotAllowed));
        }
        assert_eq!(run(&two_ops_no_name), Err(HttpError::Invalid));
        assert_eq!(run(b"{broken"), Err(HttpError::Invalid));
        assert_eq!(run(&unlisted), Err(HttpError::RouteNotDeclared));
        assert_eq!(
            vault.reads.load(Ordering::Acquire),
            reads_before_refusals,
            "refused GraphQL calls must never read the Vault"
        );

        // 2. Read-only grant: plain query still works; write & destructive refused.
        bind(RouteSafety::Read);
        assert_eq!(run(&read_query), Ok("Bearer ghp_GraphQL".into()));
        assert_eq!(run(&write_mutation), Err(HttpError::AccountNotAllowed));
        assert_eq!(run(&delete_mutation), Err(HttpError::AccountNotAllowed));

        // 3. Destructive grant: updateRefs passes.
        bind(RouteSafety::Destructive);
        assert_eq!(run(&delete_mutation), Ok("Bearer ghp_GraphQL".into()));

        // 4. Binding downgraded between open (prepare) and body completion (authorize) is refused!
        let (_, deferred) = Accounts {
            store: &store,
            owner: "alice",
            installation: "github",
            vault: Arc::clone(&vault) as Arc<dyn AccountVault>,
        }
        .prepare(
            &policy,
            "account:work",
            graphql_url,
            "POST",
            &json_headers,
            true,
        )
        .unwrap();
        bind(RouteSafety::Write);
        assert_eq!(
            deferred.unwrap().authorize(&delete_mutation),
            Err(HttpError::AccountNotAllowed)
        );

        let _ = std::fs::remove_dir_all(root);
    }
}

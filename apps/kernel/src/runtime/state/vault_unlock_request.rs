//! The owner's session-less Vault unlock, and the one counted check every way
//! of presenting the Vault passphrase goes through.
use super::runtime_vault_unlock_state::{expand_vault_path, vault_unlock_request_lock};
use super::vault_unlock_requests::notify_vault_unlocked;
use super::*;
use crate::config::{CredentialVaultBackend, CredentialVaultUnlockPolicy};

// Everything the owner reads about an unlock that did not happen lives here.
pub(crate) mod wording {
    pub(super) const WRONG_PASSPHRASE: &str = "That is not the Vault passphrase. Try again.";
    pub(super) const AWAITING_PASSPHRASE: &str =
        "This machine's Vault has no passphrase yet. Choose one to create it.";
    pub(super) const LOCKED: &str = "The Vault is locked. Unlock it, then try again.";
    pub(super) const OWNER_ONLY: &str = "Only the owner of this machine can unlock its Vault.";
    pub(crate) const EXISTS: &str =
        "This machine already has a Vault. Unlock it with its own passphrase.";
    pub(crate) const NOT_CHARIOX_ENCRYPTED: &str =
        "This machine keeps its secrets outside a Chariox Vault.";
    pub(super) const CARD_SURFACE: &str =
        "An unlock card is answered in the card; this request names the window it came from.";

    pub(super) fn rate_limited(seconds: u64) -> String {
        format!("Too many wrong passphrases. Try again in {seconds} seconds.")
    }
}

const WRONG_PASSPHRASE: &str = "vault_passphrase_wrong";
const RATE_LIMITED: &str = "vault_unlock_rate_limited";
const AWAITING_PASSPHRASE: &str = "vault_awaiting_passphrase";
const LOCKED: &str = "vault_locked";
const OWNER_ONLY: &str = "vault_unlock_owner_only";
pub(crate) const EXISTS: &str = "vault_exists";
pub(crate) const NOT_CHARIOX_ENCRYPTED: &str = "vault_not_chariox_encrypted";
const CARD_SURFACE: &str = "vault_unlock_card_surface";

pub(super) fn refusal(
    code: &'static str,
    message: impl Into<String>,
    retryable: bool,
) -> DaemonError {
    DaemonError::VaultUnlock {
        code,
        message: message.into(),
        retryable,
    }
}

/// A session-less operation that needs the Vault while it is locked: the
/// client unlocks it, then repeats the same operation. Names why the Vault
/// locked when it was previously unlocked in this kernel process.
pub(crate) fn vault_locked_error_for_path(path: &Path) -> DaemonError {
    let message = match crate::secret::chariox_vault_lock_reason(path) {
        Some(crate::secret::VaultLockReason::TtlExpired { .. }) => {
            "The Vault is locked because its previous unlock expired. Unlock it, then try again."
        }
        Some(crate::secret::VaultLockReason::SingleUseConsumed) => {
            "The Vault is locked because its single-use unlock finished. Unlock it, then try again."
        }
        Some(crate::secret::VaultLockReason::ManualLock) => {
            "The Vault is locked because it was locked manually. Unlock it, then try again."
        }
        Some(crate::secret::VaultLockReason::KernelRestarted) => {
            "The Vault is locked because the machine restarted. Unlock it, then try again."
        }
        None => wording::LOCKED,
    };
    refusal(LOCKED, message, true)
}

/// Whether `lease` strictly extends an already-unlocked Vault status (e.g. upgrading an unclaimed
/// or actively claimed single-use unlock to timed/persistent, extending a timed lease by more than
/// a brief repeat margin, or upgrading to `UntilKernelStops`). Shorter or immediate repeat
/// requests keep the existing lease.
fn vault_lease_extends(
    status: &crate::secret::CharioxVaultUnlockStatus,
    single_use_scoped: bool,
    lease: crate::secret::VaultUnlockLease,
    requests_unlock_at_start: bool,
    now_ms: u64,
) -> bool {
    use crate::secret::VaultUnlockLease;
    if !status.unlocked {
        return true;
    }
    if requests_unlock_at_start && !status.unlock_at_start {
        return true;
    }
    if status.expires_at_ms.is_none() && !single_use_scoped {
        return false;
    }
    match lease {
        VaultUnlockLease::KernelShutdown => true,
        VaultUnlockLease::TtlMinutes(minutes) => {
            if single_use_scoped {
                return true;
            }
            let requested_expires_at_ms = now_ms.saturating_add(minutes.saturating_mul(60_000));
            status
                .expires_at_ms
                .is_some_and(|existing| requested_expires_at_ms > existing.saturating_add(15_000))
        }
        VaultUnlockLease::SingleUse => !status.single_use && single_use_scoped,
        VaultUnlockLease::Operation => false,
    }
}

/// Where the owner's own client leaves the Vault open afterwards: the policy's
/// lease, and under "ask every time" just the next operation.
pub(crate) fn owner_client_lease(
    config: &crate::config::UserCredentialVaultConfig,
) -> crate::secret::VaultUnlockLease {
    match config.unlock_policy {
        CredentialVaultUnlockPolicy::Always => crate::secret::VaultUnlockLease::SingleUse,
        CredentialVaultUnlockPolicy::KernelInit => crate::secret::VaultUnlockLease::KernelShutdown,
        CredentialVaultUnlockPolicy::Ttl => crate::secret::VaultUnlockLease::TtlMinutes(
            config
                .default_ttl_minutes
                .min(config.max_ttl_minutes)
                .max(1),
        ),
    }
}

impl KernelRuntimeState {
    /// The kernel owner's own client: a terminal (local token or relay client
    /// with a user id), not an agent, and the owner's user id. A member of a
    /// shared session is a terminal too, but not the owner.
    pub(crate) fn owner_client_user_id(
        &self,
        command: &crate::runtime::command::KernelCommand,
    ) -> Result<String, DaemonError> {
        let caller = crate::runtime::command::command_caller_user_id(command);
        let owner = self.owned.config_projection.local_owner_user_id();
        if command.is_terminal_caller()
            && [crate::session::DEFAULT_LOCAL_USER_ID, owner.as_str()].contains(&caller.as_str())
        {
            return Ok(caller);
        }
        Err(refusal(OWNER_ONLY, wording::OWNER_ONLY, false))
    }

    /// The Vault menu opens on an open Vault. A locked one is unlocked by the
    /// client first (`UnlockCredentialVault`), not through an agent's prompt;
    /// a kernel with no Vault yet is refused the same way, and its owner's
    /// client creates the Vault (`CreateCredentialVault`).
    pub(crate) fn require_unlocked_vault(&self) -> Result<(), DaemonError> {
        let config = self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault;
        let path = expand_vault_path(&config.path);
        if config.backend == CredentialVaultBackend::CharioxEncrypted
            && !crate::secret::chariox_encrypted_vault_status(&path)?.unlocked
        {
            return Err(vault_locked_error_for_path(&path));
        }
        Ok(())
    }

    /// `UnlockCredentialVault`: unlocks the existing Vault for the owner's
    /// own client. It never creates a Vault; a kernel that has none asks for
    /// a passphrase, which `CreateCredentialVault` takes.
    pub(crate) async fn unlock_credential_vault_for_owner(
        &self,
        owner: &str,
        request: crate::local::UnlockCredentialVaultRequest,
    ) -> Result<(crate::secret::CharioxVaultUnlockStatus, &'static str), DaemonError> {
        let user_config = self.owned.config_projection.snapshot().user_config;
        let config = user_config.credential_vault;
        let path = expand_vault_path(&config.path);
        if config.backend != CredentialVaultBackend::CharioxEncrypted {
            return Ok((
                crate::secret::process_memory_vault_status(&path),
                "not_required",
            ));
        }
        if request.surface == crate::local::VaultUnlockSurface::Card {
            return Err(refusal(CARD_SURFACE, wording::CARD_SURFACE, false));
        }
        let _mutation = vault_unlock_request_lock(&path).lock_owned().await;
        let requests_unlock_at_start =
            request.duration == crate::local::VaultUnlockDuration::UnlockAtKernelStart;
        let lease = request.duration.lease(&config, false);
        let (status, single_use_scoped) =
            crate::secret::chariox_encrypted_vault_unlock_snapshot(&path)?;
        let now_ms = crate::session::unix_epoch_ms();
        if status.unlocked
            && !vault_lease_extends(
                &status,
                single_use_scoped,
                lease,
                requests_unlock_at_start,
                now_ms,
            )
        {
            return Ok((status, "already_unlocked"));
        }
        let was_unlocked = status.unlocked;
        let mut status = self
            .unlock_vault_counted(
                owner,
                &path,
                request.passphrase.expose_secret(),
                lease,
                false,
            )
            .await?;
        if requests_unlock_at_start {
            let kernel = self.owned.config_projection.snapshot();
            crate::secret::seal_vault_unlock_at_start(
                &path,
                &kernel.daemon_id,
                &kernel.relay_private_key,
            )?;
            status = crate::secret::chariox_encrypted_vault_status(&path)?;
        }
        // Every open unlock card closes, whatever lease the owner chose.
        notify_vault_unlocked(&path, request.surface);
        self.vault_opened_for_call_texts();
        Ok((status, if was_unlocked { "extended" } else { "unlocked" }))
    }

    /// `SetCredentialVaultUnlockAtStart`: enables (sealing the currently unlocked Vault key to
    /// this kernel) or disables (removing the sealed envelope without locking) automatic Vault
    /// unlock on cold kernel start. Owner client only.
    pub(crate) async fn set_credential_vault_unlock_at_start_for_owner(
        &self,
        request: crate::local::SetCredentialVaultUnlockAtStartRequest,
    ) -> Result<crate::secret::CharioxVaultUnlockStatus, DaemonError> {
        let config = self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault;
        if config.backend != CredentialVaultBackend::CharioxEncrypted {
            return Err(refusal(
                NOT_CHARIOX_ENCRYPTED,
                wording::NOT_CHARIOX_ENCRYPTED,
                false,
            ));
        }
        let path = expand_vault_path(&config.path);
        let _mutation = vault_unlock_request_lock(&path).lock_owned().await;
        if request.enabled {
            let kernel = self.owned.config_projection.snapshot();
            crate::secret::seal_vault_unlock_at_start(
                &path,
                &kernel.daemon_id,
                &kernel.relay_private_key,
            )
            .map_err(|error| {
                if crate::secret::is_chariox_vault_locked_error(&error) {
                    vault_locked_error_for_path(&path)
                } else {
                    error
                }
            })?;
        } else {
            crate::secret::clear_vault_unlock_at_start(&path)?;
        }
        crate::secret::chariox_encrypted_vault_status(&path)
    }

    /// Checks `passphrase` against the Vault at `path`, one check at a time
    /// and inside the owner's shared wrong-answer budget (the passkey is this
    /// same passphrase). `create` allows the first-time interaction to make
    /// the Vault; the owner's own request never does.
    pub(super) async fn unlock_vault_counted(
        &self,
        owner: &str,
        path: &Path,
        passphrase: &str,
        lease: crate::secret::VaultUnlockLease,
        create: bool,
    ) -> Result<crate::secret::CharioxVaultUnlockStatus, DaemonError> {
        let attempts = &self.owned.critical_approval_passkeys;
        let _turn = attempts.verifying.clone().lock_owned().await;
        if let Some(remaining) = attempts.locked_for(owner, Instant::now()) {
            log_outcome(owner, path, "rate_limited");
            return Err(refusal(
                RATE_LIMITED,
                wording::rate_limited(remaining.as_secs().max(1)),
                true,
            ));
        }
        if !create && !path.exists() {
            log_outcome(owner, path, "awaiting_passphrase");
            return Err(refusal(
                AWAITING_PASSPHRASE,
                wording::AWAITING_PASSPHRASE,
                false,
            ));
        }
        let (check_path, secret) = (
            path.to_owned(),
            zeroize::Zeroizing::new(passphrase.to_owned()),
        );
        let unlocked = tokio::task::spawn_blocking(move || {
            if create && !check_path.exists() {
                return crate::secret::unlock_chariox_encrypted_vault(&check_path, &secret, lease)
                    .map(Some);
            }
            crate::secret::unlock_existing_chariox_encrypted_vault(&check_path, &secret, lease)
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "unlock vault",
            message: format!("Vault passphrase check stopped: {error}"),
        })??;
        let Some(status) = unlocked else {
            attempts.record_failure(owner, Instant::now());
            log_outcome(owner, path, "wrong");
            return Err(refusal(WRONG_PASSPHRASE, wording::WRONG_PASSPHRASE, true));
        };
        attempts.record_success(owner, Instant::now(), None);
        if let Err(error) = self.pin_critical_approval_verifier_after_unlock(path) {
            crate::secret::lock_chariox_encrypted_vault(path)?;
            crate::secret::clear_vault_secret_process_cache()?;
            return Err(error);
        }
        log_outcome(owner, path, "unlocked");
        Ok(status)
    }
}

fn log_outcome(owner: &str, path: &Path, outcome: &str) {
    crate::logging::info_with_fields(
        "credential_vault",
        "Chariox vault unlock attempt",
        serde_json::json!({
            "owner": owner,
            "path": path.display().to_string(),
            "outcome": outcome,
        }),
    );
}

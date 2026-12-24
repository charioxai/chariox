//! Rows 1802 and 1968: the kernel's side of the locked texts of calls and messages. The store writes them, the Vault holds what opens them.
use super::KernelRuntimeState;
use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::secret::private_text;

/// Lets the store ask the Vault of the present configuration when it reads a locked text.
pub(super) fn connect(store: &DurableKernelStateStore, config: &DaemonConfigProjectionStore) {
    let config = config.clone();
    store.set_text_keys(std::sync::Arc::new(move |name: &str| {
        private_text::read_key(&config.snapshot().user_config.credential_vault, name)
    }));
}

impl KernelRuntimeState {
    /// Whether kept call texts cannot be read because the Vault is closed.
    pub(super) fn call_texts_locked(&self) -> bool {
        self.owned.durable_state_store.text_public_key().is_some()
            && !private_text::vault_is_open(
                &self
                    .owned
                    .config_projection
                    .snapshot()
                    .user_config
                    .credential_vault,
            )
    }

    /// Makes the key for the texts once the Vault is open, or takes a new one when this is another Vault, and
    /// locks what is still readable. Only on a kernel with a phone: a Vault elsewhere is not written to.
    pub(super) fn prepare_call_texts(&self) -> Result<(), DaemonError> {
        let store = &self.owned.durable_state_store;
        let has_phone = self.owned.calls.modem_state() != crate::local::CallModemState::NoModem;
        if !has_phone && !store.holds_private_texts()? {
            return Ok(());
        }
        // Two unlocks at the same moment make one key.
        static PREPARING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = PREPARING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let vault = self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault;
        let current = store.text_public_key();
        match private_text::key_to_write_with(&vault, current.as_deref())? {
            Some(key) if current.as_ref() != Some(&key) => store.lock_texts_with(&key),
            _ => Ok(()),
        }
    }

    /// Writing the state file anew holds up every other write, so never during a call; the next time does it.
    fn rewrite_after_locking(&self) -> Result<(), DaemonError> {
        if !self.owned.calls.open_calls().is_empty() {
            return Ok(());
        }
        self.owned.durable_state_store.rewrite_after_locking()
    }

    /// The Vault was opened, or was open when the kernel started: call texts can be read, in every open window too.
    pub(super) fn vault_opened_for_call_texts(&self) {
        let state = self.clone();
        // The first time it writes the state file anew; the answer to the unlock does not wait for that.
        tokio::task::spawn_blocking(move || {
            state.prepare_call_texts_logged();
            if let Err(error) = state.rewrite_after_locking() {
                warn(&error);
            }
            if state.owned.durable_state_store.text_public_key().is_some() {
                state.owned.calls.changes().record_change();
                state.notify_messages_changed();
                state.record_person_inbox_change();
            }
        });
    }

    /// Before a call or a read text message is stored: a Vault that opens with the kernel tells nobody that it is open.
    pub(super) fn prepare_call_texts_logged(&self) {
        if let Err(error) = self.prepare_call_texts() {
            warn(&error);
        }
    }
}

fn warn(error: &DaemonError) {
    crate::logging::warn_with_fields(
        "calls.text_lock",
        "the call texts could not be locked with the Vault",
        serde_json::json!({ "error": error.to_string() }),
    );
}

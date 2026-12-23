use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine as _;

use zeroize::Zeroizing;

use super::claude_setup_token_capture::{ClaudeSetupTokenScreen, SetupTokenScan};
use crate::error::DaemonError;
use crate::local::{ProviderLoginProcessState, ProviderLoginStatus};
use crate::provider::ProviderLoginStart;

const MAX_PROVIDER_LOGIN_OUTPUT_BYTES: usize = 64 * 1024;
pub(in crate::runtime) const PROVIDER_LOGIN_TIMEOUT_MS: u64 = 10 * 60 * 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::runtime) enum ProviderLoginProcessBackend {
    CodexAppServer,
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::runtime) enum ProviderAuthProcessOperation {
    Login,
    Logout,
}

/// Where the Chariox Vault prompt of a `claude setup-token` login points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::runtime) enum ClaudeSetupTokenVaultPrompt {
    Unlock,
    Create,
    /// A new vault passphrase was entered once and must be repeated.
    ConfirmCreate,
}

/// Secret-bearing state of one `claude setup-token` login. It is shared by
/// record clones so reading a record never copies the screen or the token.
#[derive(Default)]
struct ClaudeSetupTokenSecrets {
    screen: Option<ClaudeSetupTokenScreen>,
    screen_text: String,
    notes: String,
    token: Option<Zeroizing<String>>,
    new_vault_passphrase: Option<Zeroizing<String>>,
    hidden_inputs: Vec<Zeroizing<String>>,
    reader_finished: bool,
    retry_authorization_url: Option<String>,
    last_authorization_url: Option<String>,
}

impl ClaudeSetupTokenSecrets {
    fn projection(&self) -> Vec<u8> {
        if self.retry_authorization_url.is_some() {
            return Vec::new();
        }
        format!("{}{}", self.screen_text, self.notes).into_bytes()
    }
}

#[derive(Clone)]
pub(in crate::runtime) struct ClaudeSetupTokenLogin {
    secrets: Arc<Mutex<ClaudeSetupTokenSecrets>>,
    pub vault_prompt: Option<ClaudeSetupTokenVaultPrompt>,
    pub overwrite: bool,
}

impl Default for ClaudeSetupTokenLogin {
    fn default() -> Self {
        Self {
            secrets: Arc::new(Mutex::new(ClaudeSetupTokenSecrets {
                screen: Some(ClaudeSetupTokenScreen::default()),
                ..ClaudeSetupTokenSecrets::default()
            })),
            vault_prompt: None,
            overwrite: true,
        }
    }
}

impl ClaudeSetupTokenLogin {
    fn secrets(&self) -> std::sync::MutexGuard<'_, ClaudeSetupTokenSecrets> {
        self.secrets.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn process(&self, bytes: &[u8]) -> Vec<u8> {
        let mut secrets = self.secrets();
        let ClaudeSetupTokenSecrets {
            screen,
            screen_text,
            hidden_inputs,
            ..
        } = &mut *secrets;
        if let Some(screen) = screen.as_mut() {
            screen.process(bytes);
            *screen_text = screen.redacted_text_with_inputs(hidden_inputs);
        }
        if let Some(current) = secrets
            .screen
            .as_ref()
            .and_then(ClaudeSetupTokenScreen::authorization_url)
        {
            secrets.last_authorization_url = Some(current);
        }
        if let Some(previous) = secrets.retry_authorization_url.as_deref() {
            if secrets
                .last_authorization_url
                .as_deref()
                .is_some_and(|current| current != previous)
            {
                secrets.retry_authorization_url = None;
            }
        }
        secrets.projection()
    }

    pub fn authorization_url(&self) -> Option<String> {
        let secrets = self.secrets();
        if secrets.retry_authorization_url.is_some() {
            return None;
        }
        secrets.last_authorization_url.clone()
    }

    pub fn expects_authorization_code(&self) -> bool {
        let secrets = self.secrets();
        secrets.retry_authorization_url.is_none()
            && secrets
                .screen_text
                .split_whitespace()
                .collect::<String>()
                .contains("Pastecode")
            && !setup_token_retry_prompt(&secrets.screen_text)
    }

    pub fn expects_retry(&self) -> bool {
        let secrets = self.secrets();
        secrets.retry_authorization_url.is_none() && setup_token_retry_prompt(&secrets.screen_text)
    }

    pub fn awaiting_new_challenge(&self) -> bool {
        self.secrets().retry_authorization_url.is_some()
    }

    fn prepare_retry(&self) -> Result<(), DaemonError> {
        let mut secrets = self.secrets();
        let previous = secrets.last_authorization_url.clone().ok_or_else(|| {
            login_error("Claude did not provide a sign-in link. Cancel and try again.")
        })?;
        secrets.retry_authorization_url = Some(previous);
        Ok(())
    }

    /// The shared vt100 screen receives bytes before PTY queues/diagnostics.
    /// Status reads project that screen; raw bytes never leave the reader.
    pub fn read_private_output(&self, bytes: &[u8]) -> Vec<u8> {
        if bytes.is_empty() {
            self.secrets().reader_finished = true;
        } else {
            self.process(bytes);
        }
        Vec::new()
    }

    pub fn reader_finished(&self) -> bool {
        self.secrets().reader_finished
    }

    pub fn hide_input(&self, input: &[u8]) -> Result<(), DaemonError> {
        let input = std::str::from_utf8(input)
            .map_err(|_| login_error("Claude authorization response must be UTF-8"))?
            .trim_end_matches(['\r', '\n']);
        if !input.is_empty() {
            let mut secrets = self.secrets();
            let retained_bytes: usize = secrets.hidden_inputs.iter().map(|value| value.len()).sum();
            if retained_bytes + input.len() > MAX_PROVIDER_LOGIN_OUTPUT_BYTES {
                return Err(login_error(
                    "Claude authorization responses exceed the bounded login limit",
                ));
            }
            secrets
                .hidden_inputs
                .push(Zeroizing::new(input.to_string()));
        }
        Ok(())
    }

    fn note(&self, note: &str) -> Vec<u8> {
        let mut secrets = self.secrets();
        secrets.notes.push('\n');
        secrets.notes.push_str(note);
        secrets.projection()
    }

    fn capture(&self, exited: bool) -> SetupTokenScan {
        let mut secrets = self.secrets();
        let scan = secrets
            .screen
            .as_ref()
            .map_or(SetupTokenScan::Pending, |screen| screen.scan(exited));
        if let SetupTokenScan::Found(token) = &scan {
            secrets.token = Some(token.clone());
        }
        scan
    }

    fn token(&self) -> Option<Zeroizing<String>> {
        self.secrets().token.clone()
    }

    /// Drops the rendered screen, which still holds the token, together with
    /// every captured secret. The redacted projection is kept.
    fn discard_secrets(&self) {
        let mut secrets = self.secrets();
        secrets.screen = None;
        secrets.last_authorization_url = None;
        secrets.retry_authorization_url = None;
        secrets.token = None;
        secrets.new_vault_passphrase = None;
        secrets.hidden_inputs.clear();
    }
}

fn setup_token_retry_prompt(text: &str) -> bool {
    let text: String = text
        .chars()
        .filter(|value| !value.is_whitespace())
        .collect();
    text.contains("OAutherror:Requestfailedwithstatuscode400") && text.contains("PressEntertoretry")
}

pub(crate) type OpenCodeConsoleKeyFingerprints = (Option<[u8; 32]>, Option<[u8; 32]>);

#[derive(Clone)]
pub(in crate::runtime) struct ProviderLoginProcessRecord {
    pub owner_user_id: String,
    pub kernel_id: String,
    pub provider: String,
    pub account_profile: String,
    pub credential_scope: String,
    pub login_id: String,
    pub start: ProviderLoginStart,
    pub state: ProviderLoginProcessState,
    pub backend: ProviderLoginProcessBackend,
    pub operation: ProviderAuthProcessOperation,
    pub login_method: Option<String>,
    /// True when this login started on a brand-new, never-authenticated managed profile
    /// so duplicate-account rejection can delete it instead of leaving a broken profile.
    pub cleanup_profile_on_duplicate: bool,
    pub opencode_console_before: Option<OpenCodeConsoleKeyFingerprints>,
    pub opencode_services_before: Option<crate::local::provider_requests::OpenCodeServiceSnapshot>,
    pub opencode_companion_synced: bool,
    pub setup_token: Option<ClaudeSetupTokenLogin>,
    /// The origin a Vault entry must be bound to for this login to take its
    /// value; `None` when the login takes no API key.
    pub vault_origin: Option<&'static str>,
    /// The Vault value typed into this login. It is kept only to cut it out of
    /// the screen and to refuse a second entry; it ends with the login.
    pub typed_secret: Option<Zeroizing<String>>,
    pub codex_device_login: Option<Arc<Mutex<crate::provider::CodexDeviceLogin>>>,
    pub serial: Arc<tokio::sync::Mutex<()>>,
    pub code_submitted: bool,
    pub message: Option<String>,
    pub output: Vec<u8>,
    pub started_at_ms: u64,
    pub updated_at_ms: u64,
}

impl ProviderLoginProcessRecord {
    pub fn awaits_vault_passphrase(&self) -> bool {
        self.state == ProviderLoginProcessState::Running
            && self
                .setup_token
                .as_ref()
                .is_some_and(|login| login.vault_prompt.is_some())
    }

    fn append_projected_output(&mut self, bytes: &[u8]) {
        self.output.extend_from_slice(bytes);
        // Masked before the front is dropped, so a value that straddles the cut
        // never leaves its tail behind.
        self.mask_typed_secret();
        if self.output.len() > MAX_PROVIDER_LOGIN_OUTPUT_BYTES {
            let overflow = self.output.len() - MAX_PROVIDER_LOGIN_OUTPUT_BYTES;
            self.output.drain(..overflow);
        }
    }

    /// A login that echoes what it was typed would show a Vault value on the
    /// screen a model reads; every occurrence is overwritten in place.
    fn mask_typed_secret(&mut self) {
        let Some(secret) = self
            .typed_secret
            .as_ref()
            .filter(|secret| !secret.is_empty())
        else {
            return;
        };
        let needle = secret.as_bytes();
        let mut at = 0;
        while let Some(found) = self.output[at..]
            .windows(needle.len())
            .position(|window| window == needle)
        {
            let start = at + found;
            self.output[start..start + needle.len()].fill(b'*');
            at = start + needle.len();
        }
    }

    /// How many bytes at the end of the output may be the start of an echo of
    /// the typed value still arriving: the longest suffix that is a proper
    /// prefix of the value. Output comes over separate polls, so such a suffix
    /// is held back from the public screen until the next bytes settle it.
    fn pending_secret_tail(&self) -> usize {
        let Some(secret) = self
            .typed_secret
            .as_ref()
            .filter(|secret| !secret.is_empty())
        else {
            return 0;
        };
        let needle = secret.as_bytes();
        (1..needle.len().min(self.output.len() + 1))
            .rev()
            .find(|&len| self.output.ends_with(&needle[..len]))
            .unwrap_or(0)
    }

    /// The echo can no longer be completed, so what was held back is masked.
    /// Kernel text goes after the screen only once this has run: behind it the
    /// held-back bytes would no longer be the end of the output.
    fn mask_pending_secret_tail(&mut self) {
        let held_back = self.pending_secret_tail();
        let end = self.output.len();
        self.output[end - held_back..].fill(b'*');
    }

    fn set_state(&mut self, state: ProviderLoginProcessState, now_ms: u64) {
        self.state = state;
        self.updated_at_ms = now_ms;
        if state != ProviderLoginProcessState::Running {
            self.mask_pending_secret_tail();
            self.typed_secret = None;
            self.codex_device_login = None;
            if let Some(login) = self.setup_token.as_mut() {
                if login.vault_prompt.take().is_some() {
                    self.message = None;
                }
                login.discard_secrets();
            }
        }
    }

    pub fn status(&self) -> ProviderLoginStatus {
        let kind = match self.operation {
            ProviderAuthProcessOperation::Login => {
                crate::runtime::state::InteractionSurface::named("provider_account_login")
            }
            ProviderAuthProcessOperation::Logout => {
                crate::runtime::state::InteractionSurface::named("provider_account_logout")
            }
        };
        ProviderLoginStatus {
            provider: self.provider.clone(),
            account_profile: self.account_profile.clone(),
            login_id: self.login_id.clone(),
            state: self.state,
            message: self.message.clone(),
            interaction: self
                .interaction()
                .map(|interaction| kind.present(interaction)),
            terminal_output_base64: base64::engine::general_purpose::STANDARD
                .encode(&self.output[..self.output.len() - self.pending_secret_tail()]),
            started_at_ms: self.started_at_ms,
            updated_at_ms: self.updated_at_ms,
        }
    }

    fn interaction(&self) -> Option<crate::session::RuntimeInteraction> {
        if self.state != ProviderLoginProcessState::Running {
            return None;
        }
        if let Some(prompt) = self
            .setup_token
            .as_ref()
            .and_then(|login| login.vault_prompt)
        {
            return Some(self.vault_passphrase_interaction(prompt));
        }
        let title = match self.operation {
            ProviderAuthProcessOperation::Login => "Authenticate provider account",
            ProviderAuthProcessOperation::Logout => "Log out provider account",
        };
        let authorization_url = self
            .setup_token
            .as_ref()
            .and_then(ClaudeSetupTokenLogin::authorization_url);
        let message = if self.setup_token.is_some() {
            "Open the Claude authorization link to sign in. If Claude gives you a code, paste it below."
        } else if self.provider == "claude" {
            "Open the sign-in link, then paste the whole code here."
        } else if self.provider == "antigravity" {
            "Open the sign-in link, then paste the authorization code or callback URL here."
        } else if self.backend == ProviderLoginProcessBackend::Terminal {
            "Choose the sign-in option shown by the provider."
        } else {
            "Open the sign-in link in your browser."
        };
        let mut interaction = crate::session::RuntimeInteraction::new(
            &self.login_id,
            format!(
                "provider-account:{}:{}",
                self.provider, self.account_profile
            ),
            crate::session::RuntimeInteractionKind::Choice,
            crate::session::RuntimeInteractionLevel::Warning,
            Some(title.to_string()),
            self.message.as_deref().unwrap_or(message),
            vec![crate::session::RuntimeInteractionChoice::new(
                "cancel",
                "Cancel",
                "cancel",
                Some(crate::session::RuntimeInteractionChoiceStyle::Secondary),
            )],
            (self.backend == ProviderLoginProcessBackend::Terminal).then(|| {
                let descriptor = crate::provider::provider_descriptor(self.provider.as_str());
                let label = descriptor.map_or("Send response", |descriptor| {
                    descriptor.capabilities.login_response_label
                });
                let placeholder = descriptor.map_or("Enter your response", |descriptor| {
                    descriptor.capabilities.login_response_placeholder
                });
                crate::session::RuntimeInteractionCustomChoice::secret(
                    "provider-response",
                    label,
                    Some(placeholder.to_string()),
                    Some(1),
                    Some(8 * 1024),
                )
            }),
            Some(10 * 60),
            None,
        );
        if self.setup_token.is_some() {
            let mut start = self.start.clone();
            start.auth_url = authorization_url;
            interaction = interaction.with_provider_login(crate::session::RuntimeProviderLogin {
                problem: self.message.clone(),
                kernel_id: self.kernel_id.clone(),
                login: start,
                terminal_output_base64: String::new(),
            });
        }
        Some(interaction)
    }

    fn vault_passphrase_interaction(
        &self,
        prompt: ClaudeSetupTokenVaultPrompt,
    ) -> crate::session::RuntimeInteraction {
        let (title, message) = match prompt {
            ClaudeSetupTokenVaultPrompt::Unlock => (
                "Unlock Chariox Vault",
                "Enter the Chariox Vault passphrase to store the Claude setup token.",
            ),
            ClaudeSetupTokenVaultPrompt::Create => (
                "Create Chariox Vault",
                "Choose a Chariox Vault passphrase. The vault is created with it and stores the Claude setup token.",
            ),
            ClaudeSetupTokenVaultPrompt::ConfirmCreate => (
                "Confirm Chariox Vault passphrase",
                "Enter the new Chariox Vault passphrase again.",
            ),
        };
        let message = self.message.as_deref().unwrap_or(message);
        let label = if prompt == ClaudeSetupTokenVaultPrompt::ConfirmCreate {
            "Confirm vault passphrase"
        } else {
            "Vault passphrase"
        };
        crate::session::RuntimeInteraction::new(
            &self.login_id,
            format!(
                "provider-account:{}:{}",
                self.provider, self.account_profile
            ),
            crate::session::RuntimeInteractionKind::Choice,
            crate::session::RuntimeInteractionLevel::Critical,
            Some(title.to_string()),
            message,
            vec![crate::session::RuntimeInteractionChoice::new(
                "cancel",
                "Cancel",
                "cancel",
                Some(crate::session::RuntimeInteractionChoiceStyle::Secondary),
            )],
            Some(crate::session::RuntimeInteractionCustomChoice::secret(
                "passphrase",
                label,
                Some("Passphrase".to_string()),
                Some(1),
                Some(512),
            )),
            Some(10 * 60),
            None,
        )
    }
}

#[derive(Clone, Default)]
pub(in crate::runtime) struct ProviderLoginProcessStore {
    inner: Arc<Mutex<BTreeMap<String, ProviderLoginProcessRecord>>>,
    start_serial: Arc<tokio::sync::Mutex<()>>,
}

impl std::fmt::Debug for ProviderLoginProcessStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let process_count = self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        formatter
            .debug_struct("ProviderLoginProcessStore")
            .field("process_count", &process_count)
            .finish()
    }
}

impl ProviderLoginProcessStore {
    pub async fn serialize_start(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.start_serial).lock_owned().await
    }

    pub fn input_sent(
        &self,
        owner: &str,
        login_id: &str,
        authorization_code: bool,
        now_ms: u64,
    ) -> Result<(), DaemonError> {
        let mut records = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let record = owned_record_mut(&mut records, owner, login_id)?;
        record.code_submitted = authorization_code;
        record.message = None;
        record.updated_at_ms = now_ms;
        Ok(())
    }

    #[cfg(test)]
    pub fn backdate_start_for_test(&self, login_id: &str, by_ms: u64) {
        let mut records = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let record = records.get_mut(login_id).expect("login exists");
        record.started_at_ms = record.started_at_ms.saturating_sub(by_ms);
    }

    /// Notes that a Vault value was typed into the login and cuts it out of
    /// the screen so far.
    pub fn vault_value_typed(
        &self,
        owner: &str,
        login_id: &str,
        value: Zeroizing<String>,
        now_ms: u64,
    ) -> Result<(), DaemonError> {
        let mut records = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let record = owned_record_mut(&mut records, owner, login_id)?;
        record.typed_secret = Some(value);
        record.mask_typed_secret();
        record.message = None;
        record.updated_at_ms = now_ms;
        Ok(())
    }

    pub fn set_message(
        &self,
        owner: &str,
        login_id: &str,
        message: &str,
        now_ms: u64,
    ) -> Result<(), DaemonError> {
        let mut records = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let record = owned_record_mut(&mut records, owner, login_id)?;
        record.message = Some(message.into());
        record.updated_at_ms = now_ms;
        Ok(())
    }

    pub fn prepare_setup_code_retry(
        &self,
        owner: &str,
        login_id: &str,
        now_ms: u64,
    ) -> Result<(), DaemonError> {
        let mut records = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let record = owned_record_mut(&mut records, owner, login_id)?;
        setup_token_login(record)?.prepare_retry()?;
        record.output.clear();
        record.code_submitted = false;
        record.message = Some(
            "That code was not accepted. Open the new sign-in link and copy a new code.".into(),
        );
        record.updated_at_ms = now_ms;
        Ok(())
    }

    pub fn prepare_code_retry(
        &self,
        owner: &str,
        login_id: &str,
        now_ms: u64,
    ) -> Result<ProviderLoginProcessRecord, DaemonError> {
        let mut records = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let record = owned_record_mut(&mut records, owner, login_id)?;
        record.output.clear();
        record.start.auth_url = None;
        record.start.verification_url = None;
        record.code_submitted = false;
        record.message = Some(
            "That code was not accepted. Open the new sign-in link and copy a new code.".into(),
        );
        record.updated_at_ms = now_ms;
        Ok(record.clone())
    }

    pub fn insert(&self, record: ProviderLoginProcessRecord) -> Result<(), DaemonError> {
        let mut records = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let now_ms = crate::session::unix_epoch_ms();
        for existing in records.values_mut() {
            if existing.state == ProviderLoginProcessState::Running
                && now_ms.saturating_sub(existing.started_at_ms) >= PROVIDER_LOGIN_TIMEOUT_MS
            {
                existing.set_state(ProviderLoginProcessState::Failed, now_ms);
            }
        }
        if records.values().any(|existing| {
            existing.provider == record.provider
                && existing.state == ProviderLoginProcessState::Running
                && if record.provider == "claude" {
                    existing.credential_scope == record.credential_scope
                } else {
                    existing.owner_user_id == record.owner_user_id
                        && existing.account_profile == record.account_profile
                }
        }) {
            return Err(login_error(if record.provider == "claude" {
                "Claude authentication is temporarily busy; retry after the running login finishes or expires"
            } else {
                "a provider login is already running for this account profile"
            }));
        }
        records.insert(record.login_id.clone(), record);
        Ok(())
    }

    pub fn record_for_owner(
        &self,
        owner_user_id: &str,
        login_id: &str,
    ) -> Result<ProviderLoginProcessRecord, DaemonError> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(login_id)
            .filter(|record| record.owner_user_id == owner_user_id)
            .cloned()
            .ok_or_else(|| login_error("provider login was not found"))
    }

    pub fn claim_opencode_companion_sync(&self, owner_user_id: &str, login_id: &str) -> bool {
        let mut records = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(record) = records
            .get_mut(login_id)
            .filter(|record| record.owner_user_id == owner_user_id)
        else {
            return false;
        };
        if record.opencode_companion_synced {
            return false;
        }
        record.opencode_companion_synced = true;
        true
    }

    pub fn has_running_for_profile(
        &self,
        owner_user_id: &str,
        provider: &str,
        account_profile: &str,
    ) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .any(|record| {
                record.owner_user_id == owner_user_id
                    && record.provider == provider
                    && record.account_profile == account_profile
                    && record.state == ProviderLoginProcessState::Running
            })
    }

    pub fn running_login_ids_for_profile(
        &self,
        owner_user_id: &str,
        provider: &str,
        account_profile: &str,
    ) -> Vec<String> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|record| {
                record.owner_user_id == owner_user_id
                    && record.provider == provider
                    && record.account_profile == account_profile
                    && record.state == ProviderLoginProcessState::Running
            })
            .map(|record| record.login_id.clone())
            .collect()
    }

    pub fn running_start_for_profile(
        &self,
        owner_user_id: &str,
        provider: &str,
        account_profile: &str,
    ) -> Option<ProviderLoginStart> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .find(|record| {
                record.owner_user_id == owner_user_id
                    && record.provider == provider
                    && record.account_profile == account_profile
                    && record.state == ProviderLoginProcessState::Running
            })
            .map(|record| record.start.clone())
    }

    pub fn running_for_owner_provider(
        &self,
        owner_user_id: &str,
        provider: &str,
    ) -> Vec<ProviderLoginProcessRecord> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|record| {
                record.owner_user_id == owner_user_id
                    && record.provider == provider
                    && record.state == ProviderLoginProcessState::Running
            })
            .cloned()
            .collect()
    }

    pub fn remove(&self, login_id: &str) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(login_id);
    }

    pub fn append_output(
        &self,
        owner_user_id: &str,
        login_id: &str,
        chunks: impl IntoIterator<Item = Vec<u8>>,
        now_ms: u64,
    ) -> Result<ProviderLoginStatus, DaemonError> {
        let mut records = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let record = owned_record_mut(&mut records, owner_user_id, login_id)?;
        if let Some(login) = record.setup_token.clone() {
            let mut projection = None;
            for chunk in chunks {
                projection = Some(login.process(&chunk));
            }
            let projection = projection.unwrap_or_else(|| login.secrets().projection());
            record.output.clear();
            record.append_projected_output(&projection);
        } else {
            for chunk in chunks {
                record.append_projected_output(&chunk);
            }
        }
        record.updated_at_ms = now_ms;
        Ok(record.status())
    }

    /// Adds text the kernel writes itself (a timeout, a failed check) below the
    /// login screen, after masking an echo that was still arriving.
    pub fn append_note(
        &self,
        owner_user_id: &str,
        login_id: &str,
        note: &str,
        now_ms: u64,
    ) -> Result<ProviderLoginStatus, DaemonError> {
        let mut records = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let record = owned_record_mut(&mut records, owner_user_id, login_id)?;
        record.mask_pending_secret_tail();
        record.append_projected_output(note.as_bytes());
        record.updated_at_ms = now_ms;
        Ok(record.status())
    }

    /// Adds a kernel message below the rendered `claude setup-token` screen.
    pub fn append_setup_token_note(
        &self,
        owner_user_id: &str,
        login_id: &str,
        note: &str,
        now_ms: u64,
    ) -> Result<ProviderLoginStatus, DaemonError> {
        let mut records = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let record = owned_record_mut(&mut records, owner_user_id, login_id)?;
        let projection = setup_token_login(record)?.note(note);
        record.output.clear();
        record.append_projected_output(&projection);
        record.updated_at_ms = now_ms;
        Ok(record.status())
    }

    pub fn capture_setup_token(
        &self,
        owner_user_id: &str,
        login_id: &str,
        exited: bool,
    ) -> Result<SetupTokenScan, DaemonError> {
        let mut records = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let record = owned_record_mut(&mut records, owner_user_id, login_id)?;
        Ok(setup_token_login(record)?.capture(exited))
    }

    pub fn setup_token_secret(
        &self,
        owner_user_id: &str,
        login_id: &str,
    ) -> Result<Option<Zeroizing<String>>, DaemonError> {
        let mut records = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let record = owned_record_mut(&mut records, owner_user_id, login_id)?;
        Ok(setup_token_login(record)?.token())
    }

    pub fn await_vault_passphrase(
        &self,
        owner_user_id: &str,
        login_id: &str,
        prompt: ClaudeSetupTokenVaultPrompt,
        note: &str,
        now_ms: u64,
    ) -> Result<ProviderLoginStatus, DaemonError> {
        let mut records = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let record = owned_record_mut(&mut records, owner_user_id, login_id)?;
        let login = setup_token_login(record)?;
        let projection = login.note(note);
        record
            .setup_token
            .as_mut()
            .expect("setup-token login was checked")
            .vault_prompt = Some(prompt);
        record.message = Some(note.to_string());
        record.output.clear();
        record.append_projected_output(&projection);
        record.updated_at_ms = now_ms;
        Ok(record.status())
    }

    /// Keeps the first entry of a new vault passphrase until it is confirmed.
    pub fn exchange_new_vault_passphrase(
        &self,
        owner_user_id: &str,
        login_id: &str,
        entered: Option<Zeroizing<String>>,
    ) -> Result<Option<Zeroizing<String>>, DaemonError> {
        let mut records = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let record = owned_record_mut(&mut records, owner_user_id, login_id)?;
        let login = setup_token_login(record)?;
        let mut secrets = login.secrets();
        Ok(std::mem::replace(
            &mut secrets.new_vault_passphrase,
            entered,
        ))
    }

    /// Ends a workflow only if it is still running, so a cancel or timeout
    /// that won the race is never overwritten by a late completion.
    pub fn finish_if_running(
        &self,
        owner_user_id: &str,
        login_id: &str,
        state: ProviderLoginProcessState,
        now_ms: u64,
    ) -> Result<Option<ProviderLoginStatus>, DaemonError> {
        let mut records = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let record = owned_record_mut(&mut records, owner_user_id, login_id)?;
        if record.state != ProviderLoginProcessState::Running {
            return Ok(None);
        }
        record.set_state(state, now_ms);
        Ok(Some(record.status()))
    }

    pub fn set_state(
        &self,
        owner_user_id: &str,
        login_id: &str,
        state: ProviderLoginProcessState,
        now_ms: u64,
    ) -> Result<ProviderLoginStatus, DaemonError> {
        let mut records = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let record = owned_record_mut(&mut records, owner_user_id, login_id)?;
        if record.state != ProviderLoginProcessState::Running && record.state != state {
            return Ok(record.status());
        }
        record.set_state(state, now_ms);
        Ok(record.status())
    }
}

fn owned_record_mut<'a>(
    records: &'a mut BTreeMap<String, ProviderLoginProcessRecord>,
    owner_user_id: &str,
    login_id: &str,
) -> Result<&'a mut ProviderLoginProcessRecord, DaemonError> {
    records
        .get_mut(login_id)
        .filter(|record| record.owner_user_id == owner_user_id)
        .ok_or_else(|| login_error("provider login was not found"))
}

fn setup_token_login(
    record: &ProviderLoginProcessRecord,
) -> Result<ClaudeSetupTokenLogin, DaemonError> {
    record
        .setup_token
        .clone()
        .ok_or_else(|| login_error("provider login is not a Claude setup-token login"))
}

fn login_error(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "provider login",
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(owner: &str, login_id: &str) -> ProviderLoginProcessRecord {
        let now_ms = crate::session::unix_epoch_ms();
        ProviderLoginProcessRecord {
            owner_user_id: owner.to_string(),
            kernel_id: "test-kernel".into(),
            provider: "claude".to_string(),
            account_profile: "work".to_string(),
            credential_scope: "claude-ambient".to_string(),
            login_id: login_id.to_string(),
            start: crate::provider::ProviderLoginStart {
                provider: "claude".to_string(),
                account_profile: "work".to_string(),
                login_kind: "terminal".to_string(),
                login_id: Some(login_id.to_string()),
                auth_url: None,
                verification_url: None,
                user_code: None,
            },
            state: ProviderLoginProcessState::Running,
            backend: ProviderLoginProcessBackend::Terminal,
            operation: ProviderAuthProcessOperation::Login,
            login_method: None,
            cleanup_profile_on_duplicate: false,
            opencode_console_before: None,
            opencode_services_before: None,
            opencode_companion_synced: false,
            setup_token: None,
            vault_origin: None,
            typed_secret: None,
            codex_device_login: None,
            serial: Arc::new(tokio::sync::Mutex::new(())),
            code_submitted: false,
            message: None,
            output: Vec::new(),
            started_at_ms: now_ms,
            updated_at_ms: now_ms,
        }
    }

    #[test]
    fn callback_retry_keeps_deadline_and_serialization_but_discards_the_old_link() {
        let store = ProviderLoginProcessStore::default();
        let mut initial = record("owner-a", "retry");
        initial.output = b"https://claude.com/cai/oauth/authorize?state=old".to_vec();
        let serial = Arc::clone(&initial.serial);
        let started = initial.started_at_ms;
        store.insert(initial).unwrap();
        store
            .input_sent("owner-a", "retry", true, started + 1)
            .unwrap();
        let retry = store
            .prepare_code_retry("owner-a", "retry", started + 2)
            .unwrap();
        assert!(Arc::ptr_eq(&serial, &retry.serial));
        assert_eq!(retry.started_at_ms, started);
        assert!(retry.output.is_empty());
        assert!(!retry.code_submitted);
        assert!(retry.message.is_some());
        store
            .input_sent("owner-a", "retry", true, started + 3)
            .unwrap();
        assert!(store
            .record_for_owner("owner-a", "retry")
            .unwrap()
            .message
            .is_none());
    }

    #[test]
    fn setup_token_retry_preserves_renderer_and_hides_the_old_challenge() {
        let login = ClaudeSetupTokenLogin::default();
        login.read_private_output(b"Choose theme: ");
        assert!(!login.expects_authorization_code());
        login.read_private_output(b"\r\nhttps://claude.com/cai/oauth/authorize?state=old\r\nPaste code here if prompted > ");
        assert!(login.expects_authorization_code());
        login.hide_input(b"abc123#def456\r").unwrap();
        login.read_private_output(
            b"\x1b[2J\x1b[HOAuth error: Request failed with status code 400\r\nPress Enter to retry.",
        );
        assert!(login.expects_retry());
        assert!(!login.expects_authorization_code());
        let store = ProviderLoginProcessStore::default();
        let mut initial = record("owner-a", "setup-retry");
        initial.setup_token = Some(login.clone());
        let started = initial.started_at_ms;
        store.insert(initial).unwrap();
        store
            .input_sent("owner-a", "setup-retry", true, started + 1)
            .unwrap();
        store
            .prepare_setup_code_retry("owner-a", "setup-retry", started + 2)
            .unwrap();
        assert!(login.awaiting_new_challenge());
        assert!(login.authorization_url().is_none());
        let pending = store
            .append_output("owner-a", "setup-retry", [], started + 3)
            .unwrap();
        assert!(pending.terminal_output_base64.is_empty());
        login.read_private_output(b"\x1b[2J\x1b[Hhttps://claude.com/cai/oauth/authorize?state=new\r\nPaste code here if prompted > abc123#def456");
        assert!(!login.awaiting_new_challenge());
        assert!(login.expects_authorization_code());
        assert!(login.authorization_url().unwrap().contains("state=new"));
        let status = store
            .append_output("owner-a", "setup-retry", [], started + 4)
            .unwrap();
        let output = base64::engine::general_purpose::STANDARD
            .decode(status.terminal_output_base64)
            .unwrap();
        assert!(!String::from_utf8_lossy(&output).contains("abc123#def456"));
        assert_eq!(status.started_at_ms, started);
        assert!(status.message.is_some());
    }

    // MP-08/MP-09/MP-10/MP-11: first attachment needs a structural message role.
    #[test]
    fn setup_token_projects_all_code_problems_without_classifying_words() {
        let store = ProviderLoginProcessStore::default();
        let mut login = record("owner-a", "login-a");
        login.setup_token = Some(ClaudeSetupTokenLogin::default());
        login.start.login_kind = "terminal_setup_token".into();
        store.insert(login).unwrap();
        let projection = || {
            let record = store.record_for_owner("owner-a", "login-a").unwrap();
            let interaction = record.interaction().unwrap();
            assert!(record.status().terminal_output_base64.is_empty());
            interaction.provider_login().unwrap().clone()
        };
        assert_eq!(projection().problem, None);
        for message in [
            DaemonError::ProviderLoginCodeIncomplete.to_string(),
            DaemonError::ProviderLoginCodeInvalid.to_string(),
            "That code was not accepted. Open the new sign-in link and copy a new code.".into(),
            "Copy a new code from the provider.".into(),
        ] {
            for _ in 0..2 {
                store
                    .set_message("owner-a", "login-a", &message, 2)
                    .unwrap();
                assert_eq!(projection().problem.as_deref(), Some(message.as_str()));
                store.input_sent("owner-a", "login-a", true, 3).unwrap();
                assert_eq!(projection().problem, None);
            }
        }
    }

    // MP-08/MP-10/MP-11: OAuth links belong to the kernel interaction.
    #[test]
    fn setup_token_projects_oauth_link_and_secret_code_without_command_instructions() {
        let store = ProviderLoginProcessStore::default();
        let mut login = record("owner-a", "login-a");
        login.setup_token = Some(ClaudeSetupTokenLogin::default());
        login.start.login_kind = "terminal_setup_token".into();
        store.insert(login).unwrap();
        let url = "https://claude.com/cai/oauth/authorize?code=true&client_id=fixture";
        let status = store
            .append_output(
                "owner-a",
                "login-a",
                [format!("{url}\r\nPaste code here if prompted > ").into_bytes()],
                2,
            )
            .unwrap();
        let interaction = status.interaction.unwrap();
        assert_eq!(
            interaction
                .provider_login()
                .unwrap()
                .login
                .auth_url
                .as_deref(),
            Some(url)
        );
        assert!(interaction.message().contains("authorization link"));
        assert!(!interaction.message().contains("terminal workflow"));
        assert_eq!(
            interaction.custom_choice().unwrap().input_kind(),
            crate::session::RuntimeInteractionInputKind::Secret
        );
    }

    #[test]
    fn claude_login_prompts_name_the_code_without_terminal_details() {
        let status = record("owner-a", "code-prompt").status();
        let interaction = status.interaction.unwrap();
        let input = interaction.custom_choice().unwrap();
        assert_eq!(input.label(), "Sign-in code");
        assert_eq!(input.placeholder(), Some("Paste the whole code"));
        assert!(!interaction.message().contains("terminal"));
    }

    #[test]
    fn login_process_queries_are_owner_scoped() {
        let store = ProviderLoginProcessStore::default();
        store.insert(record("owner-a", "login-a")).unwrap();
        assert!(store.has_running_for_profile("owner-a", "claude", "work"));
        assert_eq!(
            store
                .running_start_for_profile("owner-a", "claude", "work")
                .and_then(|start| start.login_id),
            Some("login-a".to_string())
        );
        assert!(!store.has_running_for_profile("owner-b", "claude", "work"));
        assert!(store.insert(record("owner-a", "login-b")).is_err());
        assert!(store.record_for_owner("owner-b", "login-a").is_err());
        let mut owner_b = record("owner-b", "login-b");
        owner_b.credential_scope = "claude-config:/profiles/owner-b".to_string();
        store.insert(owner_b).unwrap();
        store
            .set_state(
                "owner-a",
                "login-a",
                ProviderLoginProcessState::Succeeded,
                2,
            )
            .unwrap();
        assert!(!store.has_running_for_profile("owner-a", "claude", "work"));
    }

    #[test]
    fn ambient_claude_logins_are_single_flight_per_owner_across_profiles() {
        let store = ProviderLoginProcessStore::default();
        store.insert(record("owner-a", "login-work")).unwrap();

        let mut personal = record("owner-a", "login-personal");
        personal.account_profile = "personal".to_string();

        assert!(store.insert(personal).is_err());
    }

    #[test]
    fn claude_logins_with_distinct_explicit_scopes_can_run_in_parallel() {
        let store = ProviderLoginProcessStore::default();
        let mut work = record("owner-a", "login-work");
        work.credential_scope = "claude-config:/profiles/work".to_string();
        store.insert(work).unwrap();

        let mut personal = record("owner-a", "login-personal");
        personal.account_profile = "personal".to_string();
        personal.credential_scope = "claude-config:/profiles/personal".to_string();

        store.insert(personal).unwrap();
    }

    #[test]
    fn claude_logins_sharing_an_explicit_scope_are_single_flight() {
        let store = ProviderLoginProcessStore::default();
        let mut work = record("owner-a", "login-work");
        work.credential_scope = "claude-config:/profiles/shared".to_string();
        store.insert(work).unwrap();

        let mut alias = record("owner-a", "login-alias");
        alias.account_profile = "work-alias".to_string();
        alias.credential_scope = "claude-config:/profiles/shared".to_string();

        assert!(store.insert(alias).is_err());
    }

    #[test]
    fn claude_logins_sharing_a_scope_are_single_flight_across_owners() {
        let store = ProviderLoginProcessStore::default();
        let mut owner_a = record("owner-a", "login-owner-a");
        owner_a.credential_scope = "claude-config:/profiles/shared".to_string();
        store.insert(owner_a).unwrap();

        let mut owner_b = record("owner-b", "login-owner-b");
        owner_b.credential_scope = "claude-config:/profiles/shared".to_string();

        assert!(store.insert(owner_b).is_err());
    }

    #[test]
    fn claude_logins_with_distinct_scopes_remain_independent_across_owners() {
        let store = ProviderLoginProcessStore::default();
        let mut owner_a = record("owner-a", "login-owner-a");
        owner_a.credential_scope = "claude-config:/profiles/owner-a".to_string();
        store.insert(owner_a).unwrap();

        let mut owner_b = record("owner-b", "login-owner-b");
        owner_b.credential_scope = "claude-config:/profiles/owner-b".to_string();

        store.insert(owner_b).unwrap();
    }

    #[test]
    fn expired_claude_login_does_not_block_another_profile() {
        let store = ProviderLoginProcessStore::default();
        let mut expired = record("owner-a", "login-work");
        expired.started_at_ms = expired
            .started_at_ms
            .saturating_sub(PROVIDER_LOGIN_TIMEOUT_MS);
        store.insert(expired).unwrap();

        let mut personal = record("owner-a", "login-personal");
        personal.account_profile = "personal".to_string();
        store.insert(personal).unwrap();

        assert_eq!(
            store
                .record_for_owner("owner-a", "login-work")
                .unwrap()
                .state,
            ProviderLoginProcessState::Failed
        );
    }

    #[test]
    fn opencode_logins_remain_independent_across_profiles() {
        let store = ProviderLoginProcessStore::default();
        let mut work = record("owner-a", "login-work");
        work.provider = "opencode".to_string();
        store.insert(work).unwrap();

        let mut personal = record("owner-a", "login-personal");
        personal.provider = "opencode".to_string();
        personal.account_profile = "personal".to_string();

        store.insert(personal).unwrap();
    }

    #[test]
    fn terminal_output_is_bounded_and_store_debug_is_redacted() {
        let store = ProviderLoginProcessStore::default();
        store.insert(record("owner-a", "login-a")).unwrap();
        let secret = vec![b's'; MAX_PROVIDER_LOGIN_OUTPUT_BYTES + 32];
        let status = store
            .append_output("owner-a", "login-a", [secret], 2)
            .unwrap();
        let output = base64::engine::general_purpose::STANDARD
            .decode(&status.terminal_output_base64)
            .unwrap();
        assert_eq!(output.len(), MAX_PROVIDER_LOGIN_OUTPUT_BYTES);
        assert_eq!(
            format!("{store:?}"),
            "ProviderLoginProcessStore { process_count: 1 }"
        );
        assert!(!format!("{status:?}").contains("c3Nz"));
    }

    #[test]
    fn setup_token_never_reaches_the_projected_login_status() {
        const TOKEN: &str = "sk-ant-oat01-TESTONLYzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-9";
        let store = ProviderLoginProcessStore::default();
        let mut login = record("owner-a", "login-a");
        login.setup_token = Some(ClaudeSetupTokenLogin::default());
        store.insert(login).unwrap();

        let (head, tail) = TOKEN.split_at(20);
        let mut statuses = vec![store
            .append_output(
                "owner-a",
                "login-a",
                [
                    b"\x1b[2GYour\x1b[7GOAuth\x1b[13Gtoken:\r\r\n\x1b[1m".to_vec(),
                    head.as_bytes().to_vec(),
                ],
                2,
            )
            .unwrap()];
        assert_eq!(
            store
                .capture_setup_token("owner-a", "login-a", false)
                .unwrap(),
            SetupTokenScan::Pending
        );
        statuses.push(
            store
                .append_output(
                    "owner-a",
                    "login-a",
                    [format!("\x1b[33m{tail}\x1b[22m\r\r\n\x1b[2GStore\x1b[8Gthis").into_bytes()],
                    3,
                )
                .unwrap(),
        );
        assert!(matches!(
            store
                .capture_setup_token("owner-a", "login-a", false)
                .unwrap(),
            SetupTokenScan::Found(_)
        ));
        statuses.push(
            store
                .await_vault_passphrase(
                    "owner-a",
                    "login-a",
                    ClaudeSetupTokenVaultPrompt::Unlock,
                    "Enter your Chariox Vault passphrase.",
                    5,
                )
                .unwrap(),
        );

        for status in &statuses {
            let output = base64::engine::general_purpose::STANDARD
                .decode(&status.terminal_output_base64)
                .unwrap();
            let output = String::from_utf8_lossy(&output);
            assert!(!output.contains("sk-ant"), "{output}");
            assert!(!output.contains("TESTONLY"), "{output}");
            assert!(!output.contains('\x1b'), "{output}");
            let wire =
                serde_json::to_string(&crate::local::LocalDaemonResponse::ProviderLoginStatus {
                    login: status.clone(),
                })
                .unwrap();
            assert!(!wire.contains("TESTONLY"));
            assert!(!wire.contains(&base64::engine::general_purpose::STANDARD.encode(TOKEN)));
        }
        let output = base64::engine::general_purpose::STANDARD
            .decode(&statuses[2].terminal_output_base64)
            .unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            " Your OAuth token:\n[setup token captured; hidden]\n Store this\nEnter your Chariox Vault passphrase."
        );
        assert_eq!(
            store
                .setup_token_secret("owner-a", "login-a")
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some(TOKEN)
        );

        let interaction = statuses[2].interaction.as_ref().expect("vault prompt");
        assert_eq!(interaction.title(), Some("Unlock Chariox Vault"));
        assert_eq!(
            interaction
                .custom_choice()
                .expect("passphrase")
                .input_kind(),
            crate::session::RuntimeInteractionInputKind::Secret
        );
        assert!(store
            .record_for_owner("owner-a", "login-a")
            .unwrap()
            .awaits_vault_passphrase());

        store
            .set_state(
                "owner-a",
                "login-a",
                ProviderLoginProcessState::Cancelled,
                6,
            )
            .unwrap();
        assert!(store
            .setup_token_secret("owner-a", "login-a")
            .unwrap()
            .is_none());
        assert_eq!(
            store
                .capture_setup_token("owner-a", "login-a", true)
                .unwrap(),
            SetupTokenScan::Pending,
            "a cancelled login keeps no screen that still holds the token"
        );
        assert_eq!(
            store
                .finish_if_running(
                    "owner-a",
                    "login-a",
                    ProviderLoginProcessState::Succeeded,
                    7
                )
                .unwrap(),
            None,
            "a late completion cannot overwrite the cancel"
        );
    }

    #[test]
    fn public_auth_status_has_registered_presentation_on_every_input_phase() {
        for (index, (operation, prompt, card_type)) in [
            (
                ProviderAuthProcessOperation::Login,
                None,
                "provider_account_login",
            ),
            (
                ProviderAuthProcessOperation::Logout,
                None,
                "provider_account_logout",
            ),
            (
                ProviderAuthProcessOperation::Login,
                Some(ClaudeSetupTokenVaultPrompt::Unlock),
                "provider_account_login",
            ),
            (
                ProviderAuthProcessOperation::Login,
                Some(ClaudeSetupTokenVaultPrompt::Create),
                "provider_account_login",
            ),
            (
                ProviderAuthProcessOperation::Login,
                Some(ClaudeSetupTokenVaultPrompt::ConfirmCreate),
                "provider_account_login",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let store = ProviderLoginProcessStore::default();
            let id = format!("status-{index}");
            let mut login = record("owner-a", &id);
            login.operation = operation;
            login.setup_token = prompt.map(|_| ClaudeSetupTokenLogin::default());
            store.insert(login).unwrap();
            let status = match prompt {
                Some(prompt) => store
                    .await_vault_passphrase(
                        "owner-a",
                        &id,
                        prompt,
                        "Enter the Vault passphrase.",
                        2,
                    )
                    .unwrap(),
                None => store.record_for_owner("owner-a", &id).unwrap().status(),
            };
            let wire = serde_json::to_value(&status).unwrap();
            assert_eq!(wire["interaction"]["surface"], "card");
            assert_eq!(wire["interaction"]["card_type"], card_type);
            assert_eq!(
                crate::session::runtime_card_class(card_type),
                Some("person action or answer")
            );
            let decoded: ProviderLoginStatus = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(decoded).unwrap(), wire);
            assert_eq!(status.state, ProviderLoginProcessState::Running);
            assert!(store.record_for_owner("owner-b", &id).is_err());
        }
    }

    #[test]
    fn running_terminal_auth_projects_one_secret_runtime_interaction() {
        let store = ProviderLoginProcessStore::default();
        store.insert(record("owner-a", "login-a")).unwrap();

        let running = store
            .record_for_owner("owner-a", "login-a")
            .unwrap()
            .status();
        let interaction = running.interaction.expect("running workflow interaction");
        assert_eq!(interaction.id(), "login-a");
        assert_eq!(interaction.choices().len(), 1);
        assert_eq!(interaction.choices()[0].id(), "cancel");
        assert_eq!(
            interaction
                .custom_choice()
                .expect("terminal response")
                .input_kind(),
            crate::session::RuntimeInteractionInputKind::Secret
        );

        let completed = store
            .set_state(
                "owner-a",
                "login-a",
                ProviderLoginProcessState::Succeeded,
                2,
            )
            .unwrap();
        assert!(completed.interaction.is_none());
    }

    fn shown(record: &ProviderLoginProcessRecord) -> String {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(record.status().terminal_output_base64)
            .unwrap();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn an_echo_still_arriving_is_held_back_until_it_settles() {
        let mut record = record("owner-a", "login-a");
        record.typed_secret = Some(Zeroizing::new("sk-abcdef".to_string()));
        record.append_projected_output(b"key: sk-ab");
        assert_eq!(shown(&record), "key: ");
        record.append_projected_output(b"cdef");
        assert_eq!(shown(&record), "key: *********");
        record.append_projected_output(b" sk-");
        assert_eq!(shown(&record), "key: ********* ");
        record.append_projected_output(b"x");
        assert_eq!(shown(&record), "key: ********* sk-x");
    }

    #[test]
    fn a_held_back_echo_is_masked_when_the_login_ends() {
        let mut record = record("owner-a", "login-a");
        record.typed_secret = Some(Zeroizing::new("sk-abcdef".to_string()));
        record.append_projected_output(b"key: sk-abc");
        record.set_state(ProviderLoginProcessState::Failed, 1);
        assert_eq!(shown(&record), "key: ******");
    }

    #[test]
    fn a_value_cut_by_the_output_cap_leaves_no_tail() {
        let mut record = record("owner-a", "login-a");
        record.typed_secret = Some(Zeroizing::new("sk-abcdef".to_string()));
        let mut chunk = vec![b'.'; MAX_PROVIDER_LOGIN_OUTPUT_BYTES - 4];
        chunk.extend_from_slice(b"sk-abcdef");
        record.append_projected_output(&chunk);
        record.set_state(ProviderLoginProcessState::Failed, 1);
        assert!(!shown(&record).contains("abcdef"));
        assert!(!shown(&record).contains("def"));
    }
}

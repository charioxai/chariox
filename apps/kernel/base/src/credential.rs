use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::{validate_credentials, UserCredentialConfig, UserCredentialSourceConfig};
use crate::error::DaemonError;
use crate::mcp::validate_registry_name;

/// Whether a write may move the use an entry declared.
#[derive(Clone, Copy, PartialEq, Eq)]
enum UseChange {
    Refused,
    Allowed,
    /// The finished sign-in of an App writes its own entry.
    SignIn,
}

/// Starts the id and the Vault key of every entry an App's provider sign-in makes.
pub const SIGN_IN_PREFIX: &str = "app-oauth-";

/// Whether an App's provider sign-in made this entry.
pub fn made_by_sign_in(credential: &UserCredentialConfig) -> bool {
    credential.id.starts_with(SIGN_IN_PREFIX)
        || credential
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.created_by_kind.as_deref())
            == Some("app_oauth")
}

const UNREADABLE_SENTENCE: &str =
    "Chariox cannot read this entry. It was left as it is, and your other entries work.";

/// The bytes of an entry that cannot be read, as text; empty when even those cannot be read.
fn unreadable_text(path: &Path) -> String {
    String::from_utf8_lossy(&fs::read(path).unwrap_or_default()).into_owned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharioxCredentialRegistry {
    root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialRegistryEntry {
    pub credential: UserCredentialConfig,
    pub path: PathBuf,
}

/// An entry whose file this kernel cannot read: cut off, empty, or written with a word it does not
/// know. The file stays as it is and every other entry stays usable (row 3274).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnreadableCredential {
    /// The name of the entry's file, which is the entry's id.
    pub id: String,
    /// The name the owner gave the entry, as far as the file still says it; else its id.
    pub name: String,
    /// The one sentence the owner sees beside the name.
    pub message: String,
}

/// An unreadable entry on its way out. Dropped without `keep`, it goes back to its place, unless a
/// new entry stands there by now: a change that fails halfway leaves the entry as it was.
#[derive(Debug)]
pub struct SetAsideEntry {
    entry: UnreadableCredential,
    from: PathBuf,
    to: PathBuf,
    kept: bool,
}

impl SetAsideEntry {
    /// The entry and where its file is now.
    pub fn keep(mut self) -> (UnreadableCredential, PathBuf) {
        self.kept = true;
        (self.entry.clone(), self.to.clone())
    }
}

impl Drop for SetAsideEntry {
    fn drop(&mut self) {
        if self.kept || fs::symlink_metadata(&self.from).is_ok() {
            return;
        }
        if let Err(error) = fs::rename(&self.to, &self.from) {
            tracing::error!(%error, id = self.entry.id, "a Vault entry could not be put back");
        }
    }
}

/// The entry a removal took away. Both forms carry its `id`, which is all a client reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RemovedCredential {
    Readable(Box<UserCredentialConfig>),
    Unreadable(UnreadableCredential),
}

/// Every entry of the folder, the readable ones and those this kernel cannot read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CredentialInventory {
    pub credentials: Vec<UserCredentialConfig>,
    pub unreadable: Vec<UnreadableCredential>,
}

impl CredentialInventory {
    /// The entry `id`; an error when it exists and cannot be read, so that nobody takes it for a
    /// missing one and signs in, stores or deletes in its place.
    pub fn find(&self, id: &str) -> Result<Option<&UserCredentialConfig>, DaemonError> {
        if let Some(credential) = self.credentials.iter().find(|entry| entry.id == id) {
            return Ok(Some(credential));
        }
        if self.unreadable.iter().any(|entry| entry.id == id) {
            return Err(unreadable_entry(id));
        }
        Ok(None)
    }
}

fn unreadable_entry(id: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "credential.read",
        message: format!("Chariox cannot read the Vault entry `{id}`. It was left as it is."),
    }
}

fn bare_scalar(text: &str) -> &str {
    text.trim()
        .trim_matches(|quote| matches!(quote, '"' | '\''))
        .trim()
}

/// The owner's name for an entry that cannot be read, when its text still holds the whole line.
fn unreadable_text_name(text: &str) -> Option<&str> {
    text.split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .find_map(|line| line.strip_prefix("description:"))
        .map(bare_scalar)
        .filter(|name| !name.is_empty())
}

/// Whether the text of an entry that cannot be read still says that its value is under `key`.
fn unreadable_text_says_vault_key(text: &str, key: &str) -> bool {
    text.split(['\n', ',', '{', '}'])
        .filter_map(|piece| piece.split_once(':'))
        .any(|(name, value)| {
            matches!(bare_scalar(name), "key" | "vault_key") && bare_scalar(value) == key
        })
}

/// Whether the text of an entry that cannot be read names the Vault key `key`. Its file name counts
/// too: the kernel stores most values under the id of their entry.
fn unreadable_text_names_vault_key(id: &str, text: &str, key: &str) -> bool {
    id == key || unreadable_text_says_vault_key(text, key)
}

impl CharioxCredentialRegistry {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn user_root() -> Option<PathBuf> {
        chariox_home().map(|home| home.join("credentials"))
    }

    pub fn user() -> Result<Self, DaemonError> {
        let root = Self::user_root().ok_or(DaemonError::InvalidConfig {
            field: "credential registry root",
            message: "HOME must be set to resolve ~/.chariox/credentials",
        })?;
        Ok(Self::new(root))
    }

    pub fn install_from_file(
        &self,
        source: &Path,
    ) -> Result<(UserCredentialConfig, PathBuf), DaemonError> {
        self.upsert(Self::read_registration_file(source)?)
    }

    pub fn read_registration_file(source: &Path) -> Result<UserCredentialConfig, DaemonError> {
        if !source.is_file() {
            return Err(DaemonError::InvalidConfig {
                field: "credential file",
                message: "credential registration requires a YAML file",
            });
        }
        let credential = Self::read_yaml(source)?;
        validate_credential_registration(&credential)?;
        Ok(credential)
    }

    pub fn upsert(
        &self,
        credential: UserCredentialConfig,
    ) -> Result<(UserCredentialConfig, PathBuf), DaemonError> {
        self.write(credential, UseChange::Refused)
    }

    /// The owner's own change of an entry's Kind and Use: the only write that may move a
    /// declared use. Agents and every other writer go through `upsert`.
    pub fn rebind(
        &self,
        credential: UserCredentialConfig,
    ) -> Result<(UserCredentialConfig, PathBuf), DaemonError> {
        self.write(credential, UseChange::Allowed)
    }

    /// The entry of a finished App sign-in, bound to the servers the App's package names.
    pub fn store_sign_in(
        &self,
        credential: UserCredentialConfig,
    ) -> Result<(UserCredentialConfig, PathBuf), DaemonError> {
        self.write(credential, UseChange::SignIn)
    }

    fn write(
        &self,
        credential: UserCredentialConfig,
        change: UseChange,
    ) -> Result<(UserCredentialConfig, PathBuf), DaemonError> {
        self.validate_write(&credential, change)
            .map_err(|error| DaemonError::LocalTransport {
                operation: "credential.upsert",
                message: error.to_string(),
            })?;
        ensure_private_dir(&self.root, "credential.upsert")?;
        let path = self.path_for(&credential.id)?;
        let payload =
            serde_yaml::to_string(&credential).map_err(|error| DaemonError::LocalTransport {
                operation: "credential.upsert",
                message: format!(
                    "failed to serialize credential `{}`: {error}",
                    credential.id
                ),
            })?;
        atomic_write_private(&path, payload.as_bytes(), "credential.upsert")?;
        Ok((credential, path))
    }

    /// Preflight before changing either metadata or its Vault slot.
    pub fn validate_upsert(&self, credential: &UserCredentialConfig) -> Result<(), DaemonError> {
        self.validate_write(credential, UseChange::Refused)
    }

    pub fn validate_rebind(&self, credential: &UserCredentialConfig) -> Result<(), DaemonError> {
        self.validate_write(credential, UseChange::Allowed)
    }

    fn validate_write(
        &self,
        credential: &UserCredentialConfig,
        change: UseChange,
    ) -> Result<(), DaemonError> {
        validate_credential_registration(credential)?;
        let previous = self.get(&credential.id)?;
        // What a provider sign-in stored stays with the servers and the use that sign-in gave it:
        // no other write changes them or names its value under another entry.
        let declared = |credential: &UserCredentialConfig| {
            credential.metadata.as_ref().map(|metadata| {
                (
                    metadata.created_by_kind.clone(),
                    metadata.provider.clone(),
                    metadata.use_binding.clone(),
                )
            })
        };
        let of_sign_in = made_by_sign_in(credential)
            || previous.as_ref().is_some_and(made_by_sign_in)
            || matches!(&credential.source, UserCredentialSourceConfig::Vault { key }
                if key.trim().starts_with(SIGN_IN_PREFIX));
        if of_sign_in
            && change != UseChange::SignIn
            && !previous.as_ref().is_some_and(|previous| {
                previous.source == credential.source
                    && previous.allowed_hosts == credential.allowed_hosts
                    && previous.allowed_uses == credential.allowed_uses
                    && previous.injection == credential.injection
                    && declared(previous) == declared(credential)
            })
        {
            return Err(DaemonError::LocalTransport {
                operation: "credential.upsert",
                message: "this Vault entry belongs to an App's sign-in; sign in again in the App or remove the entry".into(),
            });
        }
        if let Some(previous) = previous {
            let prev_binding = previous
                .metadata
                .as_ref()
                .and_then(|m| m.use_binding.as_ref());
            let next_binding = credential
                .metadata
                .as_ref()
                .and_then(|m| m.use_binding.as_ref());
            // Row 2989: an existing password-only browser entry for the exact same site may
            // upgrade in place to a SiteLogin (username + password) when the owner submits both.
            // Any other site, extra use, non-browser use, or different source is refused.
            let same_site_login_upgrade = matches!(
                (prev_binding, next_binding),
                (Some(prev), Some(next))
                    if prev.value_kind == crate::config::VaultValueKind::Secret
                        && next.value_kind == crate::config::VaultValueKind::SiteLogin
                        && prev.target == next.target
                        && matches!(prev.target, crate::config::VaultUseTarget::Site { .. })
                        && prev.extra_targets.is_empty()
                        && next.extra_targets.is_empty()
                        && previous.source == credential.source
                        && previous.injection == crate::config::UserCredentialInjectionConfig::Browser
                        && credential.injection == crate::config::UserCredentialInjectionConfig::Browser
                        && previous.allowed_uses == [crate::config::UserCredentialUse::Browser]
                        && credential.allowed_uses == [crate::config::UserCredentialUse::Browser]
            );
            if change == UseChange::Refused
                && prev_binding.is_some()
                && prev_binding != next_binding
                && !same_site_login_upgrade
            {
                return Err(DaemonError::LocalTransport {
                    operation: "credential.upsert",
                    message: "a Vault entry's declared use and value kind cannot change; create a separate entry".into(),
                });
            }
        }
        if let UserCredentialSourceConfig::Vault { key } = &credential.source {
            if let Some(holder) = self.other_handle_using_vault_key(key, &credential.id)? {
                let Some(other) = self.get(&holder)? else {
                    return Ok(());
                };
                let old = other.metadata.as_ref().and_then(|m| m.use_binding.as_ref());
                let new = credential
                    .metadata
                    .as_ref()
                    .and_then(|m| m.use_binding.as_ref());
                if old != new && (old.is_some() || new.is_some()) {
                    return Err(DaemonError::LocalTransport {
                        operation: "credential.upsert",
                        message: "this Vault slot already belongs to an entry with a different use; create a separate entry and value".into(),
                    });
                }
            }
        }
        Ok(())
    }

    pub fn remove(&self, id: &str) -> Result<(UserCredentialConfig, PathBuf), DaemonError> {
        let path = self
            .find_path(id)?
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "credential.remove",
                message: format!("credential `{id}` is not registered"),
            })?;
        let credential = Self::read_yaml(&path).map_err(|_| unreadable_entry(id))?;
        fs::remove_file(&path).map_err(io_error("credential.remove"))?;
        Ok((credential, path))
    }

    /// The entry `id` when it exists and cannot be read.
    pub fn unreadable(&self, id: &str) -> Result<Option<UnreadableCredential>, DaemonError> {
        Ok(self
            .inventory()?
            .unreadable
            .into_iter()
            .find(|entry| entry.id == id))
    }

    /// Moves the file of an entry that cannot be read into the Vault's folder, with its rights and
    /// every byte, so that a mistake can be undone; nothing deletes it there, and the value stays in
    /// the Vault, where nobody finds it by name (`vault_key_is_set_aside`). `None` when `id` can be read or does not exist. Only a request that names the
    /// entry, from the owner or an agent the owner asked, comes here; `remove` and every write refuse.
    pub fn set_aside_unreadable(&self, id: &str) -> Result<Option<SetAsideEntry>, DaemonError> {
        const OPERATION: &str = "credential.remove";
        let Some(entry) = self.unreadable(id)? else {
            return Ok(None);
        };
        // The id is the name of a file found in the folder, so neither path can lead elsewhere.
        let from = self.root.join(format!("{}.yaml", entry.id));
        // Only what the file says makes it unreadable: one that the disk does not give out just now
        // may hold a good entry and stays where it is.
        let bytes = fs::read(&from).map_err(io_error(OPERATION))?;
        if String::from_utf8(bytes).is_ok_and(|text| Self::parse_yaml(&from, &text).is_ok()) {
            return Err(DaemonError::LocalTransport {
                operation: OPERATION,
                message: format!("The Vault entry `{id}` can be read again. Try once more."),
            });
        }
        let folder = self.set_aside_folder();
        ensure_private_dir(&folder, OPERATION)?;
        let stamp = crate::session::unix_epoch_ms();
        let to = (0..)
            .map(|again| folder.join(format!("{}.{}.yaml", entry.id, stamp + again)))
            .find(|to| fs::symlink_metadata(to).is_err())
            .unwrap_or_else(|| folder.join(&entry.id));
        fs::rename(&from, &to).map_err(io_error(OPERATION))?;
        Ok(Some(SetAsideEntry {
            entry,
            from,
            to,
            kept: false,
        }))
    }

    /// Beside the Vault file: `credentials` holds entries only, and a copy of it takes no others.
    fn set_aside_folder(&self) -> PathBuf {
        self.root.with_file_name("vault").join("set-aside")
    }

    /// The set-aside files of the entries that kept their value under the Vault key `key`.
    fn set_aside_files_naming(&self, key: &str) -> Result<Vec<PathBuf>, DaemonError> {
        let folder = match fs::read_dir(self.set_aside_folder()) {
            Ok(folder) => folder,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(io_error("credential.read")(error)),
        };
        let mut files = Vec::new();
        for file in folder {
            let path = file.map_err(io_error("credential.read"))?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            // `<id>.<time>.yaml`, as `set_aside_unreadable` names them.
            let Some((id, _)) = name
                .strip_suffix(".yaml")
                .and_then(|name| name.rsplit_once('.'))
            else {
                continue;
            };
            if unreadable_text_names_vault_key(id, &unreadable_text(&path), key) {
                files.push(path);
            }
        }
        Ok(files)
    }

    /// Whether the value under the Vault key `key` belongs to an entry that was deleted or replaced
    /// while it could not be read, and to no entry that still stands. It is kept only for the day
    /// the file is put back: until then whoever asks for it by name finds nothing.
    pub fn vault_key_is_set_aside(&self, key: &str) -> Result<bool, DaemonError> {
        let key = key.trim();
        if self.set_aside_files_naming(key)?.is_empty() {
            return Ok(false);
        }
        // A file name alone does not count here: the entry that replaced the old one has its name.
        let inventory = self.inventory()?;
        Ok(!inventory.credentials.iter().any(|credential| {
            matches!(&credential.source, UserCredentialSourceConfig::Vault { key: used } if used.trim() == key)
        }) && !inventory.unreadable.iter().any(|entry| {
            let text = unreadable_text(&self.root.join(format!("{}.yaml", entry.id)));
            unreadable_text_says_vault_key(&text, key)
        }))
    }

    /// After a new value was stored under `key` itself: the set-aside files no longer speak for it.
    /// They stay, under a name that says so.
    pub fn vault_key_has_new_value(&self, key: &str) -> Result<(), DaemonError> {
        for file in self.set_aside_files_naming(key.trim())? {
            let mut renamed = file.clone().into_os_string();
            renamed.push(".value-replaced");
            fs::rename(&file, renamed).map_err(io_error("credential.write"))?;
        }
        Ok(())
    }

    pub fn get(&self, id: &str) -> Result<Option<UserCredentialConfig>, DaemonError> {
        let Some(path) = self.find_path(id)? else {
            return Ok(None);
        };
        Self::read_yaml(&path)
            .map(Some)
            .map_err(|_| unreadable_entry(id))
    }

    /// The readable entries. One that cannot be read never hides the others; `inventory` names it.
    pub fn list(&self) -> Result<Vec<UserCredentialConfig>, DaemonError> {
        Ok(self.inventory()?.credentials)
    }

    pub fn inventory(&self) -> Result<CredentialInventory, DaemonError> {
        let mut entries = BTreeMap::new();
        let mut unreadable = BTreeMap::new();
        if !self.root.exists() {
            return Ok(CredentialInventory::default());
        }
        for entry in fs::read_dir(&self.root).map_err(io_error("credential.list"))? {
            let path = entry.map_err(io_error("credential.list"))?.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("yaml") {
                continue;
            }
            match Self::read_yaml(&path) {
                Ok(credential) => {
                    entries.entry(credential.id.clone()).or_insert(credential);
                }
                // Removed since the folder was read.
                Err(_) if fs::symlink_metadata(&path).is_err() => {}
                Err(_) => {
                    let id = path
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    let name = unreadable_text_name(&unreadable_text(&path))
                        .unwrap_or(&id)
                        .to_owned();
                    unreadable.insert(
                        id.clone(),
                        UnreadableCredential {
                            id,
                            name,
                            message: UNREADABLE_SENTENCE.to_owned(),
                        },
                    );
                }
            }
        }
        Ok(CredentialInventory {
            credentials: entries.into_values().collect(),
            unreadable: unreadable.into_values().collect(),
        })
    }

    /// The id of an entry other than `excluding` that cannot be read and keeps its value under the Vault key `key`, as far
    /// as its text still says so. Nobody replaces or deletes that value.
    pub fn unreadable_handle_using_vault_key(
        &self,
        key: &str,
        excluding: Option<&str>,
    ) -> Result<Option<String>, DaemonError> {
        let holder = self.inventory()?.unreadable.into_iter().find(|entry| {
            let text = unreadable_text(&self.root.join(format!("{}.yaml", entry.id)));
            Some(entry.id.as_str()) != excluding
                && unreadable_text_names_vault_key(&entry.id, &text, key.trim())
        });
        Ok(holder.map(|entry| entry.id))
    }

    /// The id of a handle other than `excluding` that keeps its value under the Vault key `key`,
    /// one that cannot be read included.
    pub fn other_handle_using_vault_key(
        &self,
        key: &str,
        excluding: &str,
    ) -> Result<Option<String>, DaemonError> {
        // Named first: a readable holder must not hide one whose value nobody may replace.
        if let Some(holder) = self.unreadable_handle_using_vault_key(key, Some(excluding))? {
            return Ok(Some(holder));
        }
        let holder = self.list()?.into_iter().find(|credential| {
            credential.id != excluding
                && matches!(&credential.source, UserCredentialSourceConfig::Vault { key: used } if used.trim() == key.trim())
        });
        Ok(holder.map(|credential| credential.id))
    }

    pub fn path_for(&self, id: &str) -> Result<PathBuf, DaemonError> {
        validate_registry_name(id, "credential id")?;
        Ok(self.root.join(format!("{id}.yaml")))
    }

    fn find_path(&self, id: &str) -> Result<Option<PathBuf>, DaemonError> {
        let path = self.path_for(id)?;
        Ok(path.exists().then_some(path))
    }

    fn read_yaml(path: &Path) -> Result<UserCredentialConfig, DaemonError> {
        let contents = fs::read_to_string(path).map_err(io_error("credential.read"))?;
        Self::parse_yaml(path, &contents)
    }

    fn parse_yaml(path: &Path, contents: &str) -> Result<UserCredentialConfig, DaemonError> {
        let credential =
            serde_yaml::from_str::<UserCredentialConfig>(contents).map_err(|error| {
                DaemonError::LocalTransport {
                    operation: "credential.read",
                    message: format!("failed to parse credential `{}`: {error}", path.display()),
                }
            })?;
        validate_credentials(std::slice::from_ref(&credential))?;
        Ok(credential)
    }
}

// MP-08/MP-10: validate new registrations without making legacy metadata
// unreadable. Never infer an injection mode from a username or rewrite a handle.
pub fn validate_credential_registration(
    credential: &UserCredentialConfig,
) -> Result<(), DaemonError> {
    validate_credentials(std::slice::from_ref(credential))?;
    let extra_has_browser_site = credential
        .metadata
        .as_ref()
        .and_then(|m| m.use_binding.as_ref())
        .is_some_and(|binding| {
            binding
                .extra_targets
                .iter()
                .any(|t| matches!(t, crate::config::VaultUseTarget::Site { .. }))
        });
    if let Some(binding) = credential
        .metadata
        .as_ref()
        .and_then(|m| m.use_binding.as_ref())
    {
        binding.validate()?;
        if binding.value_kind == crate::config::VaultValueKind::SiteLogin
            && (!matches!(binding.target, crate::config::VaultUseTarget::Site { .. })
                || !binding.extra_targets.is_empty()
                || credential.injection != crate::config::UserCredentialInjectionConfig::Browser
                || credential.allowed_uses != [crate::config::UserCredentialUse::Browser])
        {
            return Err(DaemonError::LocalTransport {
                operation: "credential.register",
                message: format!(
                    "credential `{}` is a site login and may only be used for browser sign-in on its site",
                    credential.id
                ),
            });
        }
        if let crate::config::VaultUseTarget::Site { origin } = &binding.target {
            let primary_is_http = matches!(
                credential.injection,
                crate::config::UserCredentialInjectionConfig::Header { .. }
                    | crate::config::UserCredentialInjectionConfig::Query { .. }
                    | crate::config::UserCredentialInjectionConfig::Basic { .. }
                    | crate::config::UserCredentialInjectionConfig::Hmac { .. }
            );
            if primary_is_http
                && binding.extra_targets.iter().any(|t| {
                    matches!(t, crate::config::VaultUseTarget::HttpHeader { origin: extra, .. } if extra == origin)
                })
            {
                return Err(DaemonError::LocalTransport {
                    operation: "credential.register",
                    message: format!(
                        "credential `{}` already declares an HTTP use for {origin}",
                        credential.id
                    ),
                });
            }
        }
    }
    if credential
        .allowed_uses
        .contains(&crate::config::UserCredentialUse::Browser)
        && !extra_has_browser_site
        && !matches!(
            credential.injection,
            crate::config::UserCredentialInjectionConfig::Browser
                | crate::config::UserCredentialInjectionConfig::Totp(_)
                | crate::config::UserCredentialInjectionConfig::BackupCodes
        )
    {
        return Err(DaemonError::LocalTransport {
            operation: "credential.register",
            message: format!(
                "credential `{}` allows browser use but requires injection.kind=browser, totp or backup_codes; basic is HTTP Basic authentication",
                credential.id,
            ),
        });
    }
    Ok(())
}

/// The owner's entry `id`; an error when it exists and cannot be read.
pub fn load_user_credential(id: &str) -> Result<Option<UserCredentialConfig>, DaemonError> {
    Ok(CharioxCredentialRegistry::user()?
        .inventory()?
        .find(id)?
        .cloned())
}

pub fn load_user_credentials() -> Result<Vec<UserCredentialConfig>, DaemonError> {
    CharioxCredentialRegistry::user()?.list()
}

pub fn chariox_home() -> Option<PathBuf> {
    if let Some(root) = std::env::var_os("CHARIOX_CAPABILITY_ISOLATION_ROOT")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    {
        return Some(root.join("user"));
    }
    std::env::var_os("CHARIOX_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".chariox")))
}

/// The credential directory, created owner-only when it is missing. One that is already there
/// keeps its mode: the kernel never changes a directory it did not create (row 1028). A link in
/// its place is refused.
fn ensure_private_dir(path: &Path, operation: &'static str) -> Result<(), DaemonError> {
    crate::private_directory::create(path).map_err(io_error(operation))?;
    let metadata = fs::symlink_metadata(path).map_err(io_error(operation))?;
    if !metadata.is_dir() {
        return Err(io_error(operation)(std::io::Error::other(
            "the credential directory must be a real directory, not a link",
        )));
    }
    Ok(())
}

fn atomic_write_private(
    path: &Path,
    bytes: &[u8],
    operation: &'static str,
) -> Result<(), DaemonError> {
    crate::config::write_private_file(path, bytes).map_err(io_error(operation))
}

fn io_error(operation: &'static str) -> impl Fn(std::io::Error) -> DaemonError {
    move |error| DaemonError::LocalTransport {
        operation,
        message: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        UserCredentialInjectionConfig, UserCredentialSourceConfig, UserCredentialUse,
    };

    // MP-08/MP-10: reject incompatible metadata at registration, before storage.
    #[test]
    fn browser_registration_rejects_non_browser_injection_before_writing() {
        let root = crate::test_support::TestWorktree::new("browser-credential-registration");
        let registry_root = root.path().join("registry");
        let registry = CharioxCredentialRegistry::new(registry_root.clone());
        let mut credential = UserCredentialConfig {
            id: "fixture-browser".into(),
            description: None,
            source: UserCredentialSourceConfig::Vault {
                key: "fixture-browser".into(),
            },
            allowed_hosts: vec!["fixture.test".into()],
            allowed_uses: vec![UserCredentialUse::Browser],
            injection: UserCredentialInjectionConfig::Basic {
                username: "fixture-user".into(),
            },
            metadata: None,
        };
        let source = root.path().join("credential.yaml");
        fs::write(&source, serde_yaml::to_string(&credential).unwrap()).unwrap();
        let error = registry.install_from_file(&source).unwrap_err();
        assert!(error.to_string().contains("injection.kind=browser"));
        assert!(
            !registry_root.exists(),
            "invalid metadata must not create registry state"
        );
        let error = registry.upsert(credential.clone()).unwrap_err();
        assert!(error.to_string().contains("injection.kind=browser"));
        assert!(!registry_root.exists());
        // Basic remains valid for HTTP, including the legacy unrestricted use list.
        credential.allowed_uses = vec![UserCredentialUse::Http];
        registry.upsert(credential.clone()).unwrap();
        credential.allowed_uses.clear();
        registry.upsert(credential.clone()).unwrap();
        credential.allowed_uses = vec![UserCredentialUse::Browser];
        credential.injection = UserCredentialInjectionConfig::Browser;
        registry.upsert(credential.clone()).unwrap();
        assert_eq!(registry.get(&credential.id).unwrap(), Some(credential));
    }

    #[test]
    fn upsert_writes_and_replaces_credential_metadata() {
        let root = std::env::temp_dir().join(format!(
            "chariox-credential-upsert-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let registry = CharioxCredentialRegistry::new(root.clone());

        let first = UserCredentialConfig {
            id: "demo-token".to_string(),
            description: Some("first".to_string()),
            source: UserCredentialSourceConfig::Vault {
                key: "demo-token".to_string(),
            },
            allowed_hosts: vec!["api.example.com".to_string()],
            allowed_uses: vec![UserCredentialUse::Http],
            injection: UserCredentialInjectionConfig::Header {
                name: "authorization".to_string(),
                value: "Bearer ${secret}".to_string(),
            },
            metadata: None,
        };
        registry.upsert(first).expect("first upsert should write");

        let second = UserCredentialConfig {
            id: "demo-token".to_string(),
            description: Some("second".to_string()),
            source: UserCredentialSourceConfig::Vault {
                key: "demo-token".to_string(),
            },
            allowed_hosts: Vec::new(),
            allowed_uses: vec![UserCredentialUse::Browser],
            injection: UserCredentialInjectionConfig::Browser,
            metadata: None,
        };
        registry
            .upsert(second.clone())
            .expect("second upsert should replace");

        assert_eq!(
            registry
                .get("demo-token")
                .expect("credential should read")
                .expect("credential should exist"),
            second
        );
        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(all(test, unix))]
mod mp11_private_write_tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};
    #[test]
    fn mp11_registry_staging_alias_cannot_modify_an_unrelated_file() {
        let root =
            std::env::temp_dir().join(format!("mp11-registry-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let outside = root.join("unrelated");
        fs::write(&outside, b"unchanged").unwrap();
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o644)).unwrap();
        let path = root.join("registration.yaml");
        let legacy_stage = root.join(format!(".registration.yaml.{}.tmp", std::process::id()));
        symlink(&outside, &legacy_stage).unwrap();
        atomic_write_private(&path, b"owned", "test").unwrap();
        let intact = fs::read(&outside).unwrap() == b"unchanged";
        let mode = fs::metadata(&outside).unwrap().permissions().mode() & 0o777;
        fs::remove_dir_all(root).unwrap();
        assert!(intact, "staging symlink overwrote unrelated bytes");
        assert_eq!(mode, 0o644, "staging symlink changed unrelated permissions");
    }

    #[test]
    fn mp11_registry_concurrent_writers_publish_complete_private_files() {
        let root =
            std::env::temp_dir().join(format!("mp11-registry-race-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let path = root.join("registration.yaml");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let threads = (0..8)
            .map(|index| {
                let path = path.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    atomic_write_private(&path, &vec![b'a' + index; 32768], "test").is_ok()
                })
            })
            .collect::<Vec<_>>();
        let successful = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .filter(|ok| *ok)
            .count();
        let bytes = fs::read(&path).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        fs::remove_dir_all(root).unwrap();
        assert_eq!(successful, 8, "same-ID staging paths collided");
        assert_eq!(bytes.len(), 32768);
        assert!(bytes.iter().all(|byte| *byte == bytes[0]));
        assert_eq!(mode, 0o600);
    }
}

#[cfg(all(test, unix))]
#[test]
fn mp11_registry_fifo_staging_cannot_block_publication() {
    crate::test_support::assert_fifo_rejected(|fifo| {
        use std::os::unix::fs::symlink;
        let parent = fifo.parent().unwrap();
        let destination = parent.join("registration.yaml");
        let legacy = parent.join(format!(".registration.yaml.{}.tmp", std::process::id()));
        symlink(&fifo, legacy).unwrap();
        atomic_write_private(&destination, b"synthetic", "test").is_ok()
    });
}

// Row 3274: one entry this kernel cannot read never locks the others.
#[cfg(test)]
mod unreadable_entry_tests {
    use super::*;

    fn entry(id: &str, key: &str) -> UserCredentialConfig {
        serde_yaml::from_str(&format!(
            "id: {id}\nsource:\n  type: vault\n  key: {key}\ninjection:\n  kind: provider\n"
        ))
        .unwrap()
    }

    /// Two good entries, one with a word this kernel does not know, one cut off, one empty.
    fn folder(name: &str) -> (crate::test_support::TestWorktree, CharioxCredentialRegistry) {
        let root = crate::test_support::TestWorktree::new(name);
        let registry = CharioxCredentialRegistry::new(root.path().join("credentials"));
        registry.upsert(entry("good-one", "good-one")).unwrap();
        registry.upsert(entry("good-two", "good-two")).unwrap();
        for (id, contents) in DAMAGED {
            fs::write(registry.path_for(id).unwrap(), contents).unwrap();
        }
        (root, registry)
    }

    const DAMAGED: [(&str, &str); 3] = [
        (
            "cut-off",
            "id: cut-off\nsource:\n  type: vault\n  key: cut-off\ninjec",
        ),
        ("empty", ""),
        (
            "newer-word",
            "id: newer-word\ndescription: 'Mail password'\nsource:\n  type: vault\n  key: shared-slot\ninjection:\n  kind: from_a_newer_version\n",
        ),
    ];

    fn assert_damaged_files_unchanged(registry: &CharioxCredentialRegistry) {
        for (id, contents) in DAMAGED {
            assert_eq!(
                fs::read_to_string(registry.path_for(id).unwrap()).unwrap(),
                contents
            );
        }
    }

    #[test]
    fn readable_entries_stay_usable_beside_unreadable_ones() {
        let (_root, registry) = folder("credential-unreadable-list");
        let ids = |entries: Vec<UserCredentialConfig>| {
            entries
                .into_iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(registry.list().unwrap()), ["good-one", "good-two"]);
        assert!(registry.get("good-one").unwrap().is_some());
        registry.upsert(entry("good-three", "good-three")).unwrap();
        registry.remove("good-two").unwrap();
        assert_eq!(ids(registry.list().unwrap()), ["good-one", "good-three"]);
        assert_damaged_files_unchanged(&registry);
    }

    #[test]
    fn an_unreadable_entry_is_named_and_never_taken_for_a_missing_one() {
        let (_root, registry) = folder("credential-unreadable-named");
        let inventory = registry.inventory().unwrap();
        assert_eq!(
            inventory
                .unreadable
                .iter()
                .map(|entry| (entry.id.as_str(), entry.name.as_str()))
                .collect::<Vec<_>>(),
            [
                ("cut-off", "cut-off"),
                ("empty", "empty"),
                ("newer-word", "Mail password")
            ]
        );
        assert!(inventory
            .unreadable
            .iter()
            .all(|entry| entry.message == UNREADABLE_SENTENCE));
        assert!(inventory.find("good-one").unwrap().is_some());
        assert!(inventory.find("missing").unwrap().is_none());
        assert!(registry.get("missing").unwrap().is_none());
        for (id, _) in DAMAGED {
            assert!(inventory.find(id).is_err());
            assert!(registry.get(id).is_err());
        }
    }

    /// On the owner's word an unreadable entry goes, alone, and every byte of it can come back.
    #[test]
    fn an_unreadable_entry_is_set_aside_by_its_id() {
        let (_root, registry) = folder("credential-unreadable-aside");
        for id in ["good-one", "missing"] {
            assert!(registry.set_aside_unreadable(id).unwrap().is_none(), "{id}");
        }
        for (id, contents) in DAMAGED {
            let path = registry.path_for(id).unwrap();
            // A change that failed puts it back.
            drop(registry.set_aside_unreadable(id).unwrap().unwrap());
            assert_eq!(fs::read_to_string(&path).unwrap(), contents);
            let aside = registry.set_aside_unreadable(id).unwrap().unwrap();
            assert!(registry.get(id).unwrap().is_none());
            registry.upsert(entry(id, id)).unwrap();
            // The new entry stands, and the old text lies in the Vault's folder.
            let (_, kept) = aside.keep();
            assert!(registry.get(id).unwrap().is_some());
            assert_eq!(fs::read_to_string(&kept).unwrap(), contents);
            assert_eq!(kept.parent().unwrap(), registry.set_aside_folder());
        }
        let inventory = registry.inventory().unwrap();
        assert_eq!(inventory.credentials.len(), 5);
        assert!(inventory.unreadable.is_empty());
    }

    /// What cannot be opened just now may be a good entry: it is named, and it stays in its place.
    #[test]
    fn an_entry_that_cannot_be_opened_is_not_set_aside() {
        let (_root, registry) = folder("credential-unopened-kept");
        // A folder in the file's place fails to open for every user, root included.
        let path = registry.path_for("unopened").unwrap();
        fs::create_dir(&path).unwrap();
        assert!(registry.unreadable("unopened").unwrap().is_some());
        assert!(registry.set_aside_unreadable("unopened").is_err());
        assert!(path.exists());
        assert!(!registry.set_aside_folder().exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_set_aside_entry_keeps_its_rights() {
        use std::os::unix::fs::PermissionsExt;
        let (_root, registry) = folder("credential-unreadable-rights");
        let path = registry.path_for("empty").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let (_, kept) = registry
            .set_aside_unreadable("empty")
            .unwrap()
            .unwrap()
            .keep();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&kept), 0o600);
        assert_eq!(mode(&registry.set_aside_folder()), 0o700);
    }

    #[test]
    fn an_unreadable_entry_and_its_value_are_never_overwritten_or_deleted_unasked() {
        let (_root, registry) = folder("credential-unreadable-kept");
        for (id, _) in DAMAGED {
            assert!(registry.upsert(entry(id, id)).is_err());
            assert!(registry.rebind(entry(id, id)).is_err());
            assert!(registry.store_sign_in(entry(id, id)).is_err());
            assert!(registry.remove(id).is_err());
        }
        assert_damaged_files_unchanged(&registry);
        // Its value lives under the key its text names, or under its own name.
        for (key, holder) in [
            ("shared-slot", Some("newer-word")),
            ("cut-off", Some("cut-off")),
            ("empty", Some("empty")),
            ("good-one", None),
            ("vault", None),
        ] {
            assert_eq!(
                registry
                    .other_handle_using_vault_key(key, "good-one")
                    .unwrap()
                    .as_deref(),
                holder,
                "{key}"
            );
        }
        // Two readable entries on the same slot do not hide the one that cannot be read.
        for id in ["alias-one", "alias-two"] {
            let text = serde_yaml::to_string(&entry(id, "shared-slot")).unwrap();
            fs::write(registry.path_for(id).unwrap(), text).unwrap();
        }
        let holder = registry.other_handle_using_vault_key("shared-slot", "alias-one");
        assert_eq!(holder.unwrap().as_deref(), Some("newer-word"));
        assert!(registry
            .validate_upsert(&entry("alias-one", "shared-slot"))
            .is_err());
        assert!(unreadable_text_names_vault_key(
            "other",
            "{source: {type: vault, key: 'flow-key'}, injec",
            "flow-key"
        ));
    }
}

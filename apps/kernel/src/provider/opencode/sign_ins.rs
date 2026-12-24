//! The sign-ins of an OpenCode account, in one file of the kernel's own.
//!
//! OpenCode 2 keeps them in its database, which the kernel never opens: it asks the program itself
//! (`opencode auth export` and `auth import`) and keeps the answer beside the database. An account
//! copy carries this file. A file that OpenCode does not know yet is handed to it before anything
//! uses the account.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};

use crate::error::DaemonError;

/// Under the account's `XDG_DATA_HOME`.
pub(crate) const SIGN_INS_FILE: &str = "opencode/credentials.json";
/// The digest of the file as OpenCode last gave or took it. Without it OpenCode has not yet run in
/// this folder for Chariox: the folder is new, or still in the form of version 1.
const KNOWN_FILE: &str = "opencode/credentials.known";
const COMMAND_TIMEOUT: Duration = Duration::from_secs(20);

/// Two commands on one account would undo each other's file.
static ACCOUNTS: Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>> = Mutex::new(BTreeMap::new());

fn failed(message: String) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "opencode_sign_ins",
        message,
    }
}

fn data_home(environment: &BTreeMap<String, String>) -> Result<&Path, DaemonError> {
    environment
        .get("XDG_DATA_HOME")
        .map(Path::new)
        .ok_or_else(|| failed("the OpenCode account has no data folder".into()))
}

fn entries(contents: &[u8]) -> Option<Vec<Value>> {
    serde_json::from_slice(contents).ok()
}

/// Whether a sign-in file is readable and names no sign-in.
pub(crate) fn names_no_sign_in(contents: &[u8]) -> bool {
    entries(contents).is_some_and(|entries| entries.is_empty())
}

/// The sign-in OpenCode uses for each service, by the service's name.
pub(crate) fn opencode_sign_ins(environment: &BTreeMap<String, String>) -> Option<Value> {
    let contents = std::fs::read(data_home(environment).ok()?.join(SIGN_INS_FILE)).ok()?;
    let mut services = Map::new();
    for entry in entries(&contents)? {
        if entry["active"] != false {
            if let Some(service) = entry["integrationID"].as_str() {
                services.insert(service.to_string(), entry["value"].clone());
            }
        }
    }
    Some(Value::Object(services))
}

/// A sign-in by its service and its entry in OpenCode, never its value.
pub(crate) type OpenCodeSignInIds = BTreeSet<(String, String)>;

/// Every sign-in OpenCode holds for the account now, also several of one service. `None` when it
/// could not be asked: that says nothing about what it holds.
pub(crate) fn opencode_sign_in_ids(
    environment: &BTreeMap<String, String>,
) -> Option<OpenCodeSignInIds> {
    refresh_opencode_sign_ins(environment).ok()?;
    let contents = std::fs::read(data_home(environment).ok()?.join(SIGN_INS_FILE)).ok()?;
    let id = |entry: &Value, name: &str| entry[name].as_str().map(str::to_string);
    entries(&contents)?
        .iter()
        .map(|entry| Some((id(entry, "integrationID")?, id(entry, "id")?)))
        .collect()
}

struct Account<'a> {
    executable: PathBuf,
    environment: &'a BTreeMap<String, String>,
    data_home: &'a Path,
}

/// Works on one account while nothing else does.
fn with_account<T>(
    environment: &BTreeMap<String, String>,
    work: impl FnOnce(&Account) -> Result<T, DaemonError>,
) -> Result<T, DaemonError> {
    with_account_of(super::resolve_opencode_executable()?, environment, work)
}

fn with_account_of<T>(
    executable: PathBuf,
    environment: &BTreeMap<String, String>,
    work: impl FnOnce(&Account) -> Result<T, DaemonError>,
) -> Result<T, DaemonError> {
    super::require_opencode_2(&executable)?;
    let account = Account {
        executable,
        data_home: data_home(environment)?,
        environment,
    };
    let turn = ACCOUNTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(account.data_home.to_path_buf())
        .or_default()
        .clone();
    let _turn = turn.lock().unwrap_or_else(PoisonError::into_inner);
    work(&account)
}

impl Account<'_> {
    /// `--standalone`: OpenCode otherwise starts a background service of its own and leaves it behind.
    fn run(&self, arguments: &[&str]) -> Result<Vec<u8>, DaemonError> {
        // Isolated, OpenCode may write only to folders that are there.
        std::fs::create_dir_all(self.data_home).map_err(|error| failed(error.to_string()))?;
        let mut environment = self.environment.clone();
        environment.insert("OPENCODE_DISABLE_MODELS_FETCH".into(), "1".into());
        let mut command = crate::provider::managed_isolated_utility_command(
            self.executable.display().to_string(),
            ["auth"]
                .iter()
                .chain(arguments)
                .chain(&["--standalone"])
                .map(|argument| argument.to_string())
                .collect(),
            environment,
            None,
            "opencode:sign-ins",
        )?;
        for name in crate::account_profile::provider_auth_env_vars("opencode") {
            command.env_remove(name);
        }
        let action = arguments[0];
        let output = crate::runtime::bounded_process::capture::capture(command, COMMAND_TIMEOUT)
            .map_err(|error| failed(format!("OpenCode auth {action} did not finish: {error:?}")))?;
        if !output.status.success() {
            return Err(failed(format!(
                "OpenCode auth {action} failed ({}); {}",
                output.status,
                crate::provider::startup_diagnostic::summarize_provider_startup_output(
                    &output.stderr
                ),
            )));
        }
        Ok(output.stdout)
    }

    fn exported(&self) -> Result<Vec<Value>, DaemonError> {
        // The answer holds secrets: an error names no part of it.
        let mut held = entries(&self.run(&["export"])?)
            .ok_or_else(|| failed("OpenCode auth export gave no readable list".into()))?;
        in_use_first(&mut held);
        Ok(held)
    }

    fn file(&self) -> PathBuf {
        self.data_home.join(SIGN_INS_FILE)
    }

    fn note_known(&self, contents: &[u8]) -> Result<(), DaemonError> {
        crate::account_profile::atomic_write_private(
            &self.data_home.join(KNOWN_FILE),
            digest(contents).as_bytes(),
        )
    }

    /// Gives OpenCode the file. An import keeps the old value of an entry with the same name, and
    /// leaves the entry in use as it is, so a service that differs is signed out first, as a whole.
    fn hand_over(&self, contents: &[u8]) -> Result<(), DaemonError> {
        // Nothing to hand over: what OpenCode holds stays, and the next check writes the file anew.
        let Some(wanted) = entries(contents) else {
            return Ok(());
        };
        let mut ordered = wanted.clone();
        in_use_first(&mut ordered);
        let stored = (ordered != wanted)
            .then(|| self.store(&ordered))
            .transpose()?;
        let held = self.exported()?;
        for entry in &held {
            let service = &entry["integrationID"];
            if same_sign_ins(of_service(&held, service), of_service(&wanted, service)) {
                continue;
            }
            if let (Some(service), Some(id)) = (service.as_str(), entry["id"].as_str()) {
                self.run(&["logout", service, id])?;
            }
        }
        if !wanted.is_empty() {
            self.run(&["import", &self.file().display().to_string()])?;
        }
        self.note_known(stored.as_deref().unwrap_or(contents))
    }

    fn hand_over_if_new(&self) -> Result<(), DaemonError> {
        match std::fs::read(self.file()) {
            Ok(contents) if !is_known(self.data_home, &contents) => self.hand_over(&contents),
            _ => Ok(()),
        }
    }

    fn refresh(&self) -> Result<(), DaemonError> {
        self.hand_over_if_new()?;
        let now = self.exported()?;
        let file = std::fs::read(self.file()).ok();
        if file.and_then(|contents| entries(&contents)).as_ref() == Some(&now) {
            return Ok(());
        }
        let contents = self.store(&now)?;
        self.note_known(&contents)
    }

    fn store(&self, entries: &[Value]) -> Result<Vec<u8>, DaemonError> {
        let contents = serde_json::to_vec(entries).map_err(|error| failed(error.to_string()))?;
        crate::account_profile::atomic_write_private(&self.file(), &contents)?;
        Ok(contents)
    }
}

/// An import makes the first entry of a service the one in use.
fn in_use_first(entries: &mut [Value]) {
    entries.sort_by_key(|entry| entry["active"] == false);
}

fn of_service<'a>(entries: &'a [Value], service: &Value) -> Vec<&'a Value> {
    entries
        .iter()
        .filter(|entry| entry["integrationID"] == *service)
        .collect()
}

fn same_sign_ins(held: Vec<&Value>, wanted: Vec<&Value>) -> bool {
    held.len() == wanted.len() && held.iter().all(|entry| wanted.contains(entry))
}

fn digest(contents: &[u8]) -> String {
    format!("{:x}", Sha256::digest(contents))
}

fn is_known(data_home: &Path, contents: &[u8]) -> bool {
    std::fs::read_to_string(data_home.join(KNOWN_FILE))
        .is_ok_and(|known| known.trim() == digest(contents))
}

fn is_up_to_date(data_home: &Path) -> bool {
    std::fs::read(data_home.join(SIGN_INS_FILE))
        .is_ok_and(|contents| is_known(data_home, &contents))
}

/// Before OpenCode starts with this account: a file that came with an account copy is handed to it.
/// The first start sets up the folder and has to be alone; of two at the same moment one fails.
pub(crate) fn hand_over_opencode_sign_ins(
    environment: &BTreeMap<String, String>,
) -> Result<(), DaemonError> {
    match super::resolve_opencode_executable() {
        Ok(executable) => hand_over_opencode_sign_ins_to(&executable, environment),
        // Nothing to set up; the start that follows says that OpenCode is missing.
        Err(DaemonError::ProviderExecutableNotFound { .. }) => Ok(()),
        Err(error) => Err(error),
    }
}

/// The same with the program that starts next. A Project Environment can name another one than the
/// machine's own.
pub(super) fn hand_over_opencode_sign_ins_to(
    executable: &Path,
    environment: &BTreeMap<String, String>,
) -> Result<(), DaemonError> {
    let Ok(data_home) = data_home(environment) else {
        return Ok(());
    };
    if is_up_to_date(data_home) {
        return Ok(());
    }
    // Version 1 would show the person its own sign-in instead of the way to update.
    super::require_opencode_2(executable)?;
    let waiting = data_home.join(SIGN_INS_FILE).exists();
    let done = with_account_of(executable.to_path_buf(), environment, |account| {
        // Another start may have done it while this one waited.
        if is_up_to_date(data_home) {
            return Ok(());
        }
        account.refresh()
    });
    match done {
        // No sign-in is lost: the start that follows says itself what is wrong with OpenCode.
        Err(error) if !waiting => {
            crate::logging::warn_with_fields(
                "daemon.provider.opencode",
                "OpenCode could not set up the account's folder before its first start",
                json!({ "error": error.to_string() }),
            );
            Ok(())
        }
        done => done,
    }
}

/// Brings the file up to date with what OpenCode holds now: after a sign-in or sign-out, before a
/// copy, and at each account check, because OpenCode renews its tokens itself.
pub(crate) fn refresh_opencode_sign_ins(
    environment: &BTreeMap<String, String>,
) -> Result<(), DaemonError> {
    with_account(environment, |account| {
        // An account without its folder has no sign-in to ask for, and a check creates none.
        if !account.data_home.is_dir() {
            return Ok(());
        }
        account.refresh()
    })
}

/// The same before the file leaves this machine. A file OpenCode never had cannot be out of date.
pub(crate) fn refresh_used_opencode_sign_ins(
    environment: &BTreeMap<String, String>,
) -> Result<(), DaemonError> {
    if !data_home(environment)?.join(KNOWN_FILE).exists() {
        return Ok(());
    }
    match refresh_opencode_sign_ins(environment) {
        Err(DaemonError::ProviderExecutableNotFound { .. }) => Ok(()),
        result => result,
    }
}

/// Signs the account in to one more service with an API key.
pub(crate) fn add_opencode_key(
    environment: &BTreeMap<String, String>,
    service: &str,
    key: &str,
) -> Result<(), DaemonError> {
    with_account(environment, |account| {
        account.hand_over_if_new()?;
        let mut entries = account.exported()?;
        entries.retain(|entry| entry["integrationID"] != service);
        entries.push(json!({
            "id": format!("cred_{}", uuid::Uuid::new_v4().simple()),
            "integrationID": service,
            "label": "API key",
            "active": true,
            "value": {"type": "key", "key": key},
        }));
        let contents = account.store(&entries)?;
        account.hand_over(&contents)
    })
}

/// The sign-in file of a home that is not the kernel's own, such as a published deployment's: it
/// holds OpenCode's database or a key file, may be read-only, and stays as it is. OpenCode answers
/// from a copy. `None`: nobody is signed in there.
pub(crate) fn opencode_sign_ins_of_home(data_home: &Path) -> Result<Option<Vec<u8>>, DaemonError> {
    let copy = tempfile::tempdir().map_err(|error| failed(error.to_string()))?;
    let environment: BTreeMap<String, String> = [
        "XDG_DATA_HOME",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
    ]
    .into_iter()
    .map(|name| (name.into(), copy.path().join(name).display().to_string()))
    .collect();
    let source = data_home.join("opencode");
    let target = copy.path().join("XDG_DATA_HOME/opencode");
    let copied = std::fs::create_dir_all(&target).and_then(|()| {
        for folder in environment.values() {
            std::fs::create_dir_all(folder)?;
        }
        for entry in std::fs::read_dir(&source)? {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                std::fs::write(target.join(entry.file_name()), std::fs::read(entry.path())?)?;
            }
        }
        Ok(())
    });
    match copied {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        copied => copied.map_err(|error| failed(error.to_string()))?,
    }
    refresh_opencode_sign_ins(&environment)?;
    let contents = std::fs::read(target.join("credentials.json"))
        .map_err(|error| failed(error.to_string()))?;
    Ok((!names_no_sign_in(&contents)).then_some(contents))
}

#[cfg(all(test, unix))]
#[path = "sign_ins_tests.rs"]
mod tests;

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2144: OpenCode installs its own package `@opencode-ai/plugin` into every settings folder
//! whose `package-lock.json` does not list it. The install runs inside the server, which answers
//! nothing until it has ended (200 s measured). OpenCode has no setting that turns it off, and
//! the kernel ends a silent server sooner, so the install never ended and the next start began
//! it again. Only the tools and plugins a person keeps in a folder need the package.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

const PACKAGE: &str = "@opencode-ai/plugin";
const LOCK_FILE: &str = "package-lock.json";
const LOCK_IS_LEFT_BEHIND: std::time::Duration = std::time::Duration::from_secs(15 * 60);
static NOTE_CHANGES: Mutex<()> = Mutex::new(());
const TOOL_FOLDERS: [&str; 4] = ["plugin", "plugins", "tool", "tools"];
/// What OpenCode reads to see that nothing has to be installed. The name says who wrote it.
const NOTHING_TO_INSTALL: &str = r#"{
  "name": "chariox-nothing-to-install",
  "lockfileVersion": 3,
  "packages": { "": { "dependencies": { "@opencode-ai/plugin": "*" } } }
}
"#;

/// The notes one OpenCode server relies on: it reads them again whenever it loads its settings.
/// They leave with the last server that uses the folder, so that an OpenCode started outside
/// Chariox finds the person's folder as it was. The file lock counts the servers, also those of
/// other kernels, and ends with a kernel that crashes.
#[derive(Debug)]
pub struct SettingsFolderNotes {
    held: Vec<(PathBuf, File)>,
    list: PathBuf,
}

impl Drop for SettingsFolderNotes {
    fn drop(&mut self) {
        let _changes = NOTE_CHANGES.lock().unwrap_or_else(PoisonError::into_inner);
        for (folder, note) in self.held.drain(..) {
            let taken_back = fs2::FileExt::unlock(&note).and_then(|()| take_back(&folder));
            warn_unless_ok(
                &folder,
                taken_back.and_then(|gone| {
                    if gone {
                        list_note(&self.list, &folder, false)
                    } else {
                        Ok(())
                    }
                }),
            );
        }
    }
}

/// Before a server starts: notes in each folder that holds no tools or plugins that nothing has
/// to be installed, and takes the note back once there are some. A folder that cannot be prepared
/// does not stop the start: OpenCode then does what it does by itself.
pub fn hold_settings_folders(
    environment: &BTreeMap<String, String>,
    working_directory: Option<&Path>,
    list: PathBuf,
) -> SettingsFolderNotes {
    let _changes = NOTE_CHANGES.lock().unwrap_or_else(PoisonError::into_inner);
    let mut held = Vec::new();
    for folder in settings_folders(environment, working_directory) {
        match hold(&folder, &list) {
            Ok(Some(note)) => held.push((folder, note)),
            Ok(None) => {}
            Err(error) => warn_unless_ok(&folder, Err(error)),
        }
    }
    SettingsFolderNotes { held, list }
}

/// [`hold_settings_folders`] for the process of `run`, which starts with `environment`.
pub fn hold_opencode_settings_folders(
    run: &crate::provider::RuntimeProviderRun,
    environment: &BTreeMap<String, String>,
) -> Option<SettingsFolderNotes> {
    (run.adapter_key() == "opencode").then(|| {
        if run.read_only_discovery() {
            hold_settings_folders(environment, None, noted_folders_path())
        } else {
            hold_settings_folders(
                &crate::provider::provider_account_environment_on_kernel(run),
                run.working_directory().map(PathBuf::as_path),
                noted_folders_path(),
            )
        }
    })
}

/// When the kernel starts: takes back the notes a kernel that ended without its clean-up left.
pub fn take_back_left_opencode_notes() {
    take_back_listed(&noted_folders_path());
}

fn take_back_listed(list: &Path) {
    let _changes = NOTE_CHANGES.lock().unwrap_or_else(PoisonError::into_inner);
    for folder in listed_folders(list) {
        warn_unless_ok(
            &folder,
            take_back(&folder).and_then(|gone| {
                if gone {
                    list_note(list, &folder, false)
                } else {
                    Ok(())
                }
            }),
        );
    }
}

pub fn noted_folders_path() -> PathBuf {
    crate::config::default_state_dir().join("opencode-noted-folders.json")
}

fn listed_folders(list: &Path) -> BTreeSet<PathBuf> {
    std::fs::read(list)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn list_note(list: &Path, folder: &Path, noted: bool) -> io::Result<()> {
    let mut folders = listed_folders(list);
    let changed = if noted {
        folders.insert(folder.to_path_buf())
    } else {
        folders.remove(folder)
    };
    if !changed {
        return Ok(());
    }
    if let Some(parent) = list.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let next = list.with_extension("next");
    std::fs::write(&next, serde_json::to_vec(&folders)?)?;
    std::fs::rename(next, list)
}

fn warn_unless_ok(folder: &Path, result: io::Result<()>) {
    if let Err(error) = result {
        crate::logging::warn_with_fields(
            "daemon.provider.opencode",
            "could not prepare or restore the OpenCode settings folder",
            serde_json::json!({ "folder": folder, "error": error.to_string() }),
        );
    }
}

/// Whether the server of this run first has to install what a person's own tools or plugins need.
pub fn opencode_install_pending(run: &crate::provider::RuntimeProviderRun) -> bool {
    pending_folders_of(run).next().is_some()
}

/// Whether an OpenCode server of this account installs right now: it holds a lock meanwhile. One
/// that was killed leaves its lock behind; the next server replaces it.
pub fn opencode_install_running(run: &crate::provider::RuntimeProviderRun) -> bool {
    let environment = crate::provider::provider_account_environment_on_kernel(run);
    let state = environment
        .get("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(Path::new(environment.get("HOME")?).join(".local/state")));
    state.is_some_and(|state| holds_lock(&state.join("opencode/locks")))
}

fn holds_lock(locks: &Path) -> bool {
    std::fs::read_dir(locks).is_ok_and(|mut entries| {
        entries.any(|entry| {
            entry.is_ok_and(|entry| {
                entry.path().extension().is_some_and(|name| name == "lock")
                    && entry
                        .metadata()
                        .and_then(|lock| lock.modified())
                        .is_ok_and(|at| at.elapsed().unwrap_or_default() < LOCK_IS_LEFT_BEHIND)
            })
        })
    })
}

/// Whether a tool of this run names the package that is not there. That can be a type or a
/// comment, which OpenCode does not need: only OpenCode knows whether the tool loads.
pub fn opencode_tools_name_their_missing_package(
    run: &crate::provider::RuntimeProviderRun,
) -> bool {
    pending_folders_of(run).any(|folder| tools_name_missing_package(&folder))
}

fn pending_folders_of(run: &crate::provider::RuntimeProviderRun) -> impl Iterator<Item = PathBuf> {
    let folders = if run.adapter_key() == "opencode" && !run.read_only_discovery() {
        settings_folders(
            &crate::provider::provider_account_environment_on_kernel(run),
            run.working_directory().map(PathBuf::as_path),
        )
    } else {
        Vec::new()
    };
    folders.into_iter().filter(|folder| lacks_package(folder))
}

/// OpenCode installs nothing into a folder it cannot write to.
fn lacks_package(folder: &Path) -> bool {
    needs_package(folder).unwrap_or(false)
        // A note from before the person added a tool is no install.
        && (is_noted(folder).unwrap_or(false) || !installed(folder))
        && !folder
            .metadata()
            .is_ok_and(|folder| folder.permissions().readonly())
}

fn tools_name_missing_package(folder: &Path) -> bool {
    // A tool also finds the package in a folder above its own.
    let found = folder
        .ancestors()
        .any(|folder| folder.join("node_modules").join(PACKAGE).is_dir());
    !found
        && ["tool", "tools"]
            .iter()
            .filter_map(|name| std::fs::read_dir(folder.join(name)).ok())
            .flatten()
            .filter_map(|entry| std::fs::read_to_string(entry.ok()?.path()).ok())
            .any(|text| text.contains(PACKAGE))
}

pub fn install_pending(
    environment: &BTreeMap<String, String>,
    working_directory: Option<&Path>,
) -> bool {
    settings_folders(environment, working_directory)
        .iter()
        .any(|folder| lacks_package(folder))
}

/// The server that only lists models and skills is asked for an answer within seconds and ends
/// soon after, so it never installs: it starts without the person's own tools and plugins, and
/// its own install fails at once. The agent's server installs the package.
pub fn list_without_installing(launch_environment: &mut BTreeMap<String, String>) {
    for (name, value) in [
        ("OPENCODE_PURE", "1"),
        ("npm_config_registry", "http://127.0.0.1:1/"),
        ("npm_config_fetch_retries", "0"),
    ] {
        launch_environment.insert(name.into(), value.into());
    }
}

/// The folders OpenCode reads: the account's own two, `.opencode` in the home folder (where its
/// installer puts the program) and `.opencode` from the working folder up to the project's root.
fn settings_folders(
    environment: &BTreeMap<String, String>,
    working_directory: Option<&Path>,
) -> Vec<PathBuf> {
    let Some(config_home) = environment.get("XDG_CONFIG_HOME") else {
        return Vec::new();
    };
    let mut folders = vec![Path::new(config_home).join("opencode")];
    folders.extend(environment.get("OPENCODE_CONFIG_DIR").map(PathBuf::from));
    let home = environment
        .get("HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from));
    let mut project: Vec<_> = working_directory
        .into_iter()
        .flat_map(Path::ancestors)
        .collect();
    let root = project
        .iter()
        .position(|folder| folder.join(".git").exists());
    project.truncate(root.map_or(1, |root| root + 1));
    folders.extend(
        project
            .into_iter()
            .chain(home.as_deref())
            .map(|folder| folder.join(".opencode"))
            .filter(|folder| folder.is_dir()),
    );
    folders.sort();
    folders.dedup();
    folders
}

fn is_noted(folder: &Path) -> io::Result<bool> {
    match std::fs::read_to_string(folder.join(LOCK_FILE)) {
        // Any other text is a real install, or a file of the person's own.
        Ok(text) => Ok(text == NOTHING_TO_INSTALL),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// The locked note of a folder in which nothing has to be installed.
fn hold(folder: &Path, list: &Path) -> io::Result<Option<File>> {
    let lock = folder.join(LOCK_FILE);
    if needs_package(folder)? {
        if is_noted(folder)? {
            std::fs::remove_file(&lock)?;
        }
        return Ok(None);
    }
    // Another kernel can take its note back between two of these steps.
    for _ in 0..3 {
        if !is_noted(folder)? {
            if lock.try_exists()? {
                return Ok(None);
            }
            list_note(list, folder, true)?;
            std::fs::create_dir_all(folder.join("node_modules"))?;
            std::fs::write(&lock, NOTHING_TO_INSTALL)?;
        }
        let note = File::open(&lock)?;
        fs2::FileExt::lock_shared(&note)?;
        if is_noted(folder)? {
            return Ok(Some(note));
        }
    }
    Err(io::Error::other(
        "another program keeps changing the folder",
    ))
}

/// Whether the note is gone: it stays while a server uses it.
fn take_back(folder: &Path) -> io::Result<bool> {
    if !is_noted(folder)? {
        return Ok(true);
    }
    let lock = folder.join(LOCK_FILE);
    let note = File::open(&lock)?;
    if let Err(error) = fs2::FileExt::try_lock_exclusive(&note) {
        return if error.kind() == fs2::lock_contended_error().kind() {
            Ok(false)
        } else {
            Err(error)
        };
    }
    std::fs::remove_file(&lock)?;
    // Only the empty folder that came with the note goes.
    match std::fs::remove_dir(folder.join("node_modules")) {
        Err(error)
            if !matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
            ) =>
        {
            Err(error)
        }
        _ => Ok(true),
    }
}

fn needs_package(folder: &Path) -> io::Result<bool> {
    if folder.join("package.json").try_exists()? {
        return Ok(true);
    }
    // A plugin can also be a file named in the settings.
    for name in ["opencode.json", "opencode.jsonc", "config.json"] {
        match std::fs::read_to_string(folder.join(name)) {
            Ok(settings) if settings.contains(r#""plugin""#) => return Ok(true),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    for name in TOOL_FOLDERS {
        match std::fs::read_dir(folder.join(name)) {
            Ok(mut entries) => {
                if entries.next().is_some() {
                    return Ok(true);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

/// OpenCode's own test: the lock file lists its package and all that `package.json` asks for.
fn installed(folder: &Path) -> bool {
    let read = |name: &str| {
        std::fs::read(folder.join(name))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .unwrap_or_default()
    };
    let names = |value: &serde_json::Value| {
        [
            "dependencies",
            "devDependencies",
            "peerDependencies",
            "optionalDependencies",
        ]
        .iter()
        .filter_map(|kind| value[kind].as_object())
        .flat_map(|packages| packages.keys().cloned())
        .collect::<std::collections::BTreeSet<_>>()
    };
    let listed = names(&read(LOCK_FILE)["packages"][""]);
    folder.join("node_modules").is_dir()
        && listed.contains(PACKAGE)
        && names(&read("package.json")).is_subset(&listed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestTempDir;

    fn environment(root: &Path) -> BTreeMap<String, String> {
        [
            ("HOME", "home"),
            ("XDG_CONFIG_HOME", "config"),
            ("OPENCODE_CONFIG_DIR", "own"),
        ]
        .into_iter()
        .map(|(name, folder)| (name.into(), root.join(folder).display().to_string()))
        .collect()
    }

    fn noted(folder: &Path) -> bool {
        std::fs::read_to_string(folder.join(LOCK_FILE)).is_ok_and(|text| text == NOTHING_TO_INSTALL)
    }

    #[test]
    fn folders_without_tools_need_no_install_until_the_person_adds_one() {
        let root = TestTempDir::new("opencode-settings-folder");
        let root = root.path();
        let work = root.join("project/packages/app");
        for folder in ["project/.git", "project/.opencode", "home/.opencode"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        std::fs::create_dir_all(&work).unwrap();
        let environment = environment(root);
        let folders = [
            "config/opencode",
            "own",
            "home/.opencode",
            "project/.opencode",
        ]
        .map(|folder| root.join(folder));

        let hold = || hold_settings_folders(&environment, Some(&work), root.join("state/list"));
        let _before_the_tool = hold();
        for folder in &folders {
            assert!(noted(folder) && installed(folder), "{}", folder.display());
        }
        assert!(!install_pending(&environment, Some(&work)));

        let changed = &folders[0];
        std::fs::create_dir(changed.join("tools")).unwrap();
        std::fs::write(changed.join("tools/build.ts"), "export {}").unwrap();
        assert!(
            install_pending(&environment, Some(&work)),
            "the note of the running server is no install"
        );
        let _with_the_tool = hold();
        assert!(!changed.join(LOCK_FILE).exists() && !installed(changed));
        assert!(
            !tools_name_missing_package(changed),
            "this tool works without the package"
        );
        std::fs::write(
            changed.join("tools/own.ts"),
            r#"import { tool } from "@opencode-ai/plugin""#,
        )
        .unwrap();
        assert!(tools_name_missing_package(changed));
        let above = root.join("config/node_modules").join(PACKAGE);
        std::fs::create_dir_all(&above).unwrap();
        assert!(
            !tools_name_missing_package(changed),
            "found in a folder above"
        );
        std::fs::remove_dir(&above).unwrap();
        assert!(install_pending(&environment, Some(&work)));
        assert!(noted(&folders[1]));

        std::fs::write(
            folders[1].join("opencode.json"),
            r#"{"plugin":["./own.ts"]}"#,
        )
        .unwrap();
        let _with_the_plugin = hold();
        assert!(!folders[1].join(LOCK_FILE).exists());
    }

    #[test]
    fn a_folder_is_as_before_once_no_server_uses_it() {
        let root = TestTempDir::new("opencode-settings-folder-left");
        let list = root.path().join("state/list");
        let environment = environment(root.path());
        let folder = root.path().join("config/opencode");
        let files = |folder: &Path| std::fs::read_dir(folder).unwrap().count();
        let hold = || hold_settings_folders(&environment, None, list.clone());

        let (first, second) = (hold(), hold());
        assert!(noted(&folder));
        assert!(listed_folders(&list).contains(&folder));
        drop(first);
        assert!(noted(&folder), "the second server still runs");
        take_back_listed(&list);
        assert!(noted(&folder), "a kernel that starts beside it");
        drop(second);
        assert_eq!(files(&folder), 0);
        assert!(listed_folders(&list).is_empty());

        // The kernel ended without its clean-up: the system drops its file locks.
        // Run the crashed holder in its own child process so sibling test threads
        // calling `fork()` cannot inherit its `flock` descriptor across drop.
        let helper = format!(
            "{}::hold_settings_folder_and_exit_without_cleanup",
            module_path!().split_once("::").unwrap().1
        );
        let output = crate::process_spawn::command(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", &helper, "--test-threads=1"])
            .env("CHARIOX_TEST_SETTINGS_FOLDER_ROOT", root.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "crashed-kernel helper failed: {}\nstdout: {}\nstderr: {}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        assert!(noted(&folder));
        assert!(listed_folders(&list).contains(&folder));
        take_back_listed(&list);
        assert_eq!(files(&folder), 0);
        assert!(listed_folders(&list).is_empty());

        // What the person or OpenCode put there meanwhile stays.
        let running = hold();
        std::fs::write(folder.join(LOCK_FILE), r#"{"packages":{}}"#).unwrap();
        std::fs::create_dir(folder.join("node_modules/own")).unwrap();
        drop(running);
        assert_eq!(files(&folder), 2);
        assert!(folder.join("node_modules/own").is_dir());
    }

    #[test]
    #[ignore = "subprocess-only: holds settings folder notes and exits without running Drop"]
    fn hold_settings_folder_and_exit_without_cleanup() {
        let Some(root) = std::env::var_os("CHARIOX_TEST_SETTINGS_FOLDER_ROOT") else {
            return;
        };
        let root = PathBuf::from(root);
        let environment = environment(&root);
        let list = root.join("state/list");
        let crashed = hold_settings_folders(&environment, None, list);
        assert!(!crashed.held.is_empty());
        std::mem::forget(crashed);
        std::process::exit(0);
    }

    #[test]
    fn a_folder_the_person_manages_stays_as_it_is() {
        let root = TestTempDir::new("opencode-settings-folder-own");
        let [own_lock, declared] = ["own-lock", "declared"].map(|name| {
            let folder = root.path().join(name);
            std::fs::create_dir(&folder).unwrap();
            folder
        });
        std::fs::write(own_lock.join(LOCK_FILE), r#"{"packages":{}}"#).unwrap();
        std::fs::write(
            declared.join("package.json"),
            r#"{"dependencies":{"left":"1"}}"#,
        )
        .unwrap();

        let list = root.path().join("list");
        assert!(hold(&own_lock, &list).unwrap().is_none());
        assert!(hold(&declared, &list).unwrap().is_none());

        assert_eq!(
            std::fs::read_to_string(own_lock.join(LOCK_FILE)).unwrap(),
            r#"{"packages":{}}"#
        );
        assert!(!declared.join(LOCK_FILE).exists());

        std::fs::create_dir(declared.join("node_modules")).unwrap();
        let lock = |names: &str| {
            std::fs::write(
                declared.join(LOCK_FILE),
                format!(r#"{{"packages":{{"":{{"dependencies":{names}}}}}}}"#),
            )
            .unwrap()
        };
        lock(r#"{"@opencode-ai/plugin":"1"}"#);
        assert!(!installed(&declared), "`left` is still missing");
        lock(r#"{"@opencode-ai/plugin":"1","left":"1"}"#);
        assert!(installed(&declared));
    }

    #[test]
    fn an_install_runs_while_opencode_holds_its_lock() {
        let root = TestTempDir::new("opencode-install-lock");
        let locks = root.path().join("opencode/locks");
        assert!(!holds_lock(&locks), "no server has run yet");
        let lock = locks.join("6ced1a9e.lock");
        std::fs::create_dir_all(&lock).unwrap();
        assert!(holds_lock(&locks));
        std::fs::File::open(&lock)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - LOCK_IS_LEFT_BEHIND * 2)
            .unwrap();
        assert!(!holds_lock(&locks), "left behind by a killed server");
        std::fs::remove_dir(&lock).unwrap();
        assert!(!holds_lock(&locks));
    }
}

//! Row 2144: OpenCode installs its own package `@opencode-ai/plugin` into every settings folder
//! whose `package-lock.json` does not list it. The install runs inside the server, which answers
//! nothing until it has ended (200 s measured). OpenCode has no setting that turns it off, and
//! the kernel ends a silent server sooner, so the install never ended and the next start began
//! it again. Only the tools and plugins a person keeps in a folder need the package.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

const PACKAGE: &str = "@opencode-ai/plugin";
const LOCK_FILE: &str = "package-lock.json";
const LOCK_IS_LEFT_BEHIND: std::time::Duration = std::time::Duration::from_secs(15 * 60);
const TOOL_FOLDERS: [&str; 4] = ["plugin", "plugins", "tool", "tools"];
/// What OpenCode reads to see that nothing has to be installed. The name says who wrote it.
const NOTHING_TO_INSTALL: &str = r#"{
  "name": "chariox-nothing-to-install",
  "lockfileVersion": 3,
  "packages": { "": { "dependencies": { "@opencode-ai/plugin": "*" } } }
}
"#;

/// Before a start: notes in each folder that holds no tools or plugins that nothing has to be
/// installed, and takes the note back once there are some. A folder that cannot be prepared does
/// not stop the start: OpenCode then does what it does by itself.
pub(super) fn settle_settings_folders(
    environment: &BTreeMap<String, String>,
    working_directory: Option<&Path>,
) {
    for folder in settings_folders(environment, working_directory) {
        if let Err(error) = settle(&folder) {
            crate::logging::warn_with_fields(
                "daemon.provider.opencode",
                "could not prepare the OpenCode settings folder",
                serde_json::json!({ "folder": folder, "error": error.to_string() }),
            );
        }
    }
}

/// Whether the server of this run first has to install what a person's own tools or plugins need.
pub(crate) fn opencode_install_pending(run: &crate::provider::RuntimeProviderRun) -> bool {
    pending_folders_of(run).next().is_some()
}

/// Whether an OpenCode server of this account installs right now: it holds a lock meanwhile. One
/// that was killed leaves its lock behind; the next server replaces it.
pub(crate) fn opencode_install_running(run: &crate::provider::RuntimeProviderRun) -> bool {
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

/// Whether a tool or plugin of this run names the package that is not there. OpenCode answers no
/// message then; without such a file it works, also when the install failed.
pub(crate) fn opencode_tools_lack_their_package(run: &crate::provider::RuntimeProviderRun) -> bool {
    pending_folders_of(run).any(|folder| tools_lack_package(&folder))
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
        && !installed(folder)
        && !folder
            .metadata()
            .is_ok_and(|folder| folder.permissions().readonly())
}

fn tools_lack_package(folder: &Path) -> bool {
    // A tool also finds the package in a folder above its own.
    let found = folder
        .ancestors()
        .any(|folder| folder.join("node_modules").join(PACKAGE).is_dir());
    !found
        && TOOL_FOLDERS
            .iter()
            .filter_map(|name| std::fs::read_dir(folder.join(name)).ok())
            .flatten()
            .filter_map(|entry| std::fs::read_to_string(entry.ok()?.path()).ok())
            .any(|text| text.contains(PACKAGE))
}

pub(super) fn install_pending(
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
pub(super) fn list_without_installing(launch_environment: &mut BTreeMap<String, String>) {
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

fn settle(folder: &Path) -> io::Result<()> {
    let lock = folder.join(LOCK_FILE);
    let noted = match std::fs::read_to_string(&lock) {
        Ok(text) if text == NOTHING_TO_INSTALL => true,
        // A real install, or a file of the person's own.
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    match (needs_package(folder)?, noted) {
        (true, true) => std::fs::remove_file(&lock),
        (false, false) => {
            std::fs::create_dir_all(folder.join("node_modules"))?;
            std::fs::write(&lock, NOTHING_TO_INSTALL)
        }
        (true, false) | (false, true) => Ok(()),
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

        settle_settings_folders(&environment, Some(&work));
        for folder in &folders {
            assert!(noted(folder) && installed(folder), "{}", folder.display());
        }
        assert!(!install_pending(&environment, Some(&work)));

        let changed = &folders[0];
        std::fs::create_dir(changed.join("tools")).unwrap();
        std::fs::write(changed.join("tools/build.ts"), "export {}").unwrap();
        settle_settings_folders(&environment, Some(&work));
        assert!(!changed.join(LOCK_FILE).exists() && !installed(changed));
        assert!(
            !tools_lack_package(changed),
            "this tool works without the package"
        );
        std::fs::write(
            changed.join("tools/own.ts"),
            r#"import { tool } from "@opencode-ai/plugin""#,
        )
        .unwrap();
        assert!(tools_lack_package(changed));
        let above = root.join("config/node_modules").join(PACKAGE);
        std::fs::create_dir_all(&above).unwrap();
        assert!(!tools_lack_package(changed), "found in a folder above");
        std::fs::remove_dir(&above).unwrap();
        assert!(install_pending(&environment, Some(&work)));
        assert!(noted(&folders[1]));

        std::fs::write(
            folders[1].join("opencode.json"),
            r#"{"plugin":["./own.ts"]}"#,
        )
        .unwrap();
        settle_settings_folders(&environment, Some(&work));
        assert!(!folders[1].join(LOCK_FILE).exists());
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

        settle(&own_lock).unwrap();
        settle(&declared).unwrap();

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

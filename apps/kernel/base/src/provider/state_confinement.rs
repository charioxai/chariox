// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Agents never see the kernel's private state. Every provider run and every
//! command the kernel starts for an agent runs where the kernel's secrets are
//! out of reach: its state folder (database, relay credential, every provider
//! profile), Vault, credentials, machine identity, relay pairing and history.
//! What is the agent's own stays: the paths its launch names (working folder,
//! provider profile, scratch folder, program) are mounted back, and the
//! chariox CLI keeps the kernel registry read-only. The provider receives its
//! own CLI credential in its launch environment.
//!
//! Secrets live in folders of their own, and exactly those folders are
//! covered, matched by path component: a folder that only shares a name prefix
//! with one, or a file beside one, is never covered. A covered folder is empty
//! and read-only, so a write into it fails instead of vanishing, and a secret
//! the kernel replaces or creates later stays covered. A configured secret file
//! outside the kernel home must sit in a folder of its own, or the kernel
//! refuses to start. Linux covers the folders in a mount namespace made by
//! Bubblewrap, which unprivileged kernels may use where distributions restrict
//! user namespaces. macOS denies them with a Seatbelt profile. A kernel that
//! cannot confine refuses to start the process; nothing runs unconfined.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::ProviderLaunchResult;
use crate::error::DaemonError;

/// Folders of the kernel home that hold its secrets.
const SECRET_HOME_FOLDERS: &[&str] = &[
    "state",
    "credentials",
    "machine",
    "daemon",
    "history",
    "sessions",
    "kernels",
    "vault",
    // Files of the kernel's own local page.
    "private",
    // What the visitors of a trigger's page and their agents wrote.
    super::visitor_place::PLACES,
];

/// Launch environment that names the agent's own folders.
const OWN_PATH_ENVIRONMENT: &[&str] = &[
    "HOME",
    "TMPDIR",
    "TMP",
    "TEMP",
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "OPENCODE_CONFIG_DIR",
    "CHARIOX_ANTIGRAVITY_GEMINI_DIR",
    "GEMINI_HOME",
    "GH_CONFIG_DIR",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
];

/// Set inside every confined process; on Linux it also marks the wrapper's arguments.
pub const STATE_CONFINEMENT_MARKER_ENV: &str = "CHARIOX_KERNEL_STATE_CONFINED";

/// Secret folders the kernel's configuration may place anywhere.
static CONFIGURED_FOLDERS: OnceLock<Vec<PathBuf>> = OnceLock::new();

/// A configured secret file, known with the companions its writer keeps beside it.
enum SecretFile {
    /// Transferred key envelopes and writes in progress.
    Vault(PathBuf),
    /// SQLite's journal and shared-memory files.
    Database(PathBuf),
}

const DATABASE_COMPANION_SUFFIXES: &[&str] = &["-wal", "-shm", "-journal"];

impl SecretFile {
    fn path(&self) -> &Path {
        match self {
            Self::Vault(path) | Self::Database(path) => path,
        }
    }

    fn setting(&self) -> &'static str {
        match self {
            Self::Vault(_) => "credential_vault.path",
            Self::Database(_) => "history.operational.path",
        }
    }

    /// Whether `name` in the file's folder belongs to it.
    fn owns(&self, name: &str) -> bool {
        let Some(own) = self.path().file_name().and_then(|own| own.to_str()) else {
            return false;
        };
        name == own
            || match self {
                Self::Vault(_) => crate::secret::is_vault_companion(own, name),
                Self::Database(_) => name
                    .strip_prefix(own)
                    .is_some_and(|suffix| DATABASE_COMPANION_SUFFIXES.contains(&suffix)),
            }
    }

    /// The file's folder, once it is sure to hold nothing but the file and its
    /// companions.
    fn own_folder(&self) -> Result<PathBuf, DaemonError> {
        let path = self.path();
        let folder = path.parent().unwrap_or(Path::new("/")).to_path_buf();
        let others = std::fs::read_dir(&folder)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| !self.owns(name))
            .take(3)
            .collect::<Vec<_>>();
        if others.is_empty() {
            return Ok(folder);
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        Err(confinement_error(format!(
            "{} ({}) shares {} with other files ({}), so agents could not be kept away from it without hiding them; move it into a folder of its own, e.g. {}, and set {} to the new path",
            path.display(),
            self.setting(),
            folder.display(),
            others.join(", "),
            folder.join("chariox-secret").join(&*name).display(),
            self.setting(),
        )))
    }
}

/// The kernel's secret folders as they are on disk now: outermost first, none
/// inside another.
struct Secrets {
    folders: Vec<PathBuf>,
}

impl Secrets {
    fn cover(&self, path: &Path) -> bool {
        self.folders.iter().any(|folder| path.starts_with(folder))
    }
}

/// Records the secret folders the configuration names, and creates every
/// secret folder, so a secret the kernel writes later is covered from the
/// start. Refuses a configured secret file that does not sit in a folder of
/// its own, and a secret folder that holds the user's home.
pub fn configure(config: &crate::config::DaemonConfig) -> Result<(), DaemonError> {
    let home_folders = home_secret_folders();
    // The durable state's folder also holds the relay credential, provider
    // accounts and other private runtime state.
    let mut folders = [
        Some(config.private_runtime_state_root()),
        Some(config.session_history_root()),
        config.publication_control_state_root.clone(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    for file in [
        SecretFile::Vault(crate::secret::normalize_vault_path(PathBuf::from(
            &config.user_config.credential_vault.path,
        ))),
        SecretFile::Database(config.operational_history_path()),
    ] {
        let covered = home_folders
            .iter()
            .chain(&folders)
            .any(|folder| file.path().starts_with(folder));
        if !covered {
            folders.push(file.own_folder()?);
        }
    }
    if let Some(folder) = folders.iter().find(|folder| is_shared_folder(folder)) {
        return Err(confinement_error(format!(
            "{} holds the kernel's private state and the user's own files, so agents could not be kept away from one without hiding the other; give the kernel's state a folder of its own",
            folder.display()
        )));
    }
    for folder in home_folders.iter().chain(&folders) {
        if !folder.exists() {
            private_folder(folder).map_err(|error| {
                confinement_error(format!(
                    "could not create the kernel's secret folder {}: {error}",
                    folder.display()
                ))
            })?;
        }
    }
    // A running provider can receive a workflow turn later. Keep this mount
    // present from launch so it sees new files without restarting the provider.
    let instructions = crate::config::DaemonConfig::workflow_instruction_mount();
    private_folder(&instructions).map_err(|error| {
        confinement_error(format!(
            "could not create workflow instruction directory {}: {error}",
            instructions.display()
        ))
    })?;
    let _ = CONFIGURED_FOLDERS.set(folders);
    Ok(())
}

/// The secret folders of the kernel home and its default state folder.
fn home_secret_folders() -> Vec<PathBuf> {
    let home = crate::config::default_config_dir();
    SECRET_HOME_FOLDERS
        .iter()
        .map(|folder| home.join(folder))
        .chain([crate::config::default_state_dir()])
        .collect()
}

/// The filesystem root, the user's home or a folder above it.
pub fn is_shared_folder(folder: &Path) -> bool {
    folder.parent().is_none()
        || std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .is_some_and(|home| Path::new(&home).starts_with(folder))
}

fn private_folder(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// This store is mounted back even when its parent is private. Private state
/// must never be configured inside the mount.
pub fn validate_skill_package_store(
    config: &crate::config::DaemonConfig,
    store: &Path,
) -> Result<(), DaemonError> {
    let vault = crate::secret::normalize_vault_path(PathBuf::from(
        &config.user_config.credential_vault.path,
    ));
    for path in [
        Some(config.private_runtime_state_root()),
        Some(config.session_history_root()),
        config.publication_control_state_root.clone(),
        Some(config.operational_history_path()),
        Some(vault),
    ]
    .into_iter()
    .flatten()
    {
        if path.ancestors().any(|ancestor| {
            ancestor
                .canonicalize()
                .is_ok_and(|ancestor| ancestor == store)
        }) {
            return Err(confinement_error(format!(
                "{} is inside the skill package store; move the kernel's private state outside {}",
                path.display(),
                store.display(),
            )));
        }
    }
    Ok(())
}

/// The launch, run so that it and everything it starts cannot read the kernel's
/// secrets. An endpoint the kernel does not start runs no process here.
pub fn confine_launch(
    mut launch: ProviderLaunchResult,
    read_only: &[PathBuf],
) -> Result<ProviderLaunchResult, DaemonError> {
    let Some(program) = launch.pty_program.take() else {
        return Ok(launch);
    };
    let (program, args) = confine_command_with_read_only(
        program,
        std::mem::take(&mut launch.pty_args),
        &launch.pty_env,
        launch.working_directory.iter().cloned().collect(),
        read_only,
    )?;
    launch.pty_program = Some(program);
    launch.pty_args = args;
    #[cfg(target_os = "macos")]
    launch
        .pty_env
        .insert(STATE_CONFINEMENT_MARKER_ENV.to_string(), "1".to_string());
    Ok(launch)
}

/// `program` with `args`, wrapped so it cannot read the kernel's secrets. The
/// folders `environment` names as the agent's own and `own` (its working
/// folder, files the kernel hands it) stay reachable.
pub fn confine_command(
    program: String,
    args: Vec<String>,
    environment: &mut BTreeMap<String, String>,
    own: Vec<PathBuf>,
) -> Result<(String, Vec<String>), DaemonError> {
    let confined = confine_command_with_read_only(program, args, environment, own, &[])?;
    #[cfg(target_os = "macos")]
    environment.insert(STATE_CONFINEMENT_MARKER_ENV.to_string(), "1".to_string());
    Ok(confined)
}

fn confine_command_with_read_only(
    program: String,
    args: Vec<String>,
    environment: &BTreeMap<String, String>,
    own: Vec<PathBuf>,
    read_only: &[PathBuf],
) -> Result<(String, Vec<String>), DaemonError> {
    confine_command_around(secrets(), program, args, environment, own, read_only)
}

/// `confine_command_with_read_only` around exactly the folders `secrets` lists.
fn confine_command_around(
    secrets: Secrets,
    program: String,
    args: Vec<String>,
    environment: &BTreeMap<String, String>,
    own: Vec<PathBuf>,
    read_only: &[PathBuf],
) -> Result<(String, Vec<String>), DaemonError> {
    let effective = effective_program(&program, &args);
    let named = own
        .into_iter()
        .map(|path| {
            (
                "its working folder or a file handed to it".to_string(),
                path,
            )
        })
        .chain(OWN_PATH_ENVIRONMENT.iter().filter_map(|name| {
            environment
                .get(*name)
                .map(|path| (format!("its {name}"), PathBuf::from(path)))
        }))
        .chain(
            Path::new(effective)
                .parent()
                .map(|folder| (format!("the folder of {effective}"), folder.to_path_buf())),
        )
        .collect::<Vec<_>>();
    if let Some((name, path)) = named.iter().find(|(_, path)| {
        path.canonicalize()
            .is_ok_and(|path| secrets.folders.contains(&path))
    }) {
        return Err(confinement_error(format!(
            "{} ({name}) is the kernel's private folder, so no agent process may work in it; use a folder outside it",
            path.display()
        )));
    }
    let own = existing_canonical(named.into_iter().map(|(_, path)| path).collect());
    let mut shared = existing_canonical(cli_paths());
    if let Some(files) = environment
        .get("CHARIOX_CLAUDE_SETTINGS_FILE")
        .and_then(|settings| Path::new(settings).parent())
    {
        for (real, target) in super::claude::claude_hook_binary_bind_paths(files) {
            if secrets.cover(&target) {
                shared.push(target);
            }
            if secrets.cover(&real) && !shared.contains(&real) {
                shared.push(real);
            }
        }
    }
    shared.retain(|path| secrets.cover(path));
    for path in read_only {
        shared.push(path.canonicalize().map_err(|error| {
            confinement_error(format!(
                "could not make {} readable: {error}",
                path.display()
            ))
        })?);
    }
    platform::wrap(program, args, &secrets, &own, &shared)
}

/// `program` with `args`, run where nothing exists but what `view` lists.
#[cfg(target_os = "linux")]
pub fn confine_to_view(
    program: String,
    args: Vec<String>,
    view: &super::visitor_place::View,
) -> Result<(String, Vec<String>), DaemonError> {
    platform::wrap_view(program, args, view)
}

fn effective_program<'a>(program: &'a str, args: &'a [String]) -> &'a str {
    #[cfg(target_os = "macos")]
    if program == macos_seatbelt::SANDBOX_EXEC
        && super::workspace_write_fence::workspace_write_fence_prefix_len(args) == Some(3)
    {
        return &args[2];
    }
    let _ = args;
    program
}

/// The length of a confinement prefix at the start of `args`, through the program.
pub fn confinement_prefix_len(args: &[String]) -> Option<usize> {
    platform::prefix_len(args)
}

/// The process that runs the program of a confined launch led by `leader`,
/// once it has started.
pub fn confined_program(leader: u32) -> Option<u32> {
    platform::confined_program(leader)
}

/// The signal that ended the program of a confined launch, read from its
/// leader's exit status.
#[cfg(unix)]
pub fn confined_program_signal(status: &std::process::ExitStatus) -> Option<i32> {
    platform::confined_program_signal(status)
}

/// The folders that hold the kernel's secrets (state, Vault, credentials,
/// local-auth tokens, keys, machine identity, history), by their real paths.
/// This is the one list of protected paths: the sandbox mask covers exactly
/// these, and any other code that must keep an agent away from the kernel's
/// private files (the kernel's own file operations for agents) calls this
/// instead of keeping a list of its own.
pub fn protected_folders() -> Vec<PathBuf> {
    let mut folders = home_secret_folders()
        .into_iter()
        .chain(CONFIGURED_FOLDERS.get().into_iter().flatten().cloned())
        .chain(crate::agent_temp::private_root())
        .filter_map(|folder| folder.canonicalize().ok())
        .filter(|folder| folder.is_dir())
        .collect::<Vec<_>>();
    folders.sort_by_key(|path| path.components().count());
    let mut outermost: Vec<PathBuf> = Vec::new();
    for folder in folders {
        if !outermost.iter().any(|outer| folder.starts_with(outer)) {
            outermost.push(folder);
        }
    }
    outermost
}

/// Exactly the declared secret folders that exist now, by their real paths.
fn secrets() -> Secrets {
    Secrets {
        folders: protected_folders(),
    }
}

/// What the chariox CLI reads to reach this kernel.
fn cli_paths() -> Vec<PathBuf> {
    vec![crate::config::default_config_dir()
        .join("kernels")
        .join("active")]
}

fn existing_canonical(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut paths = paths
        .into_iter()
        .filter_map(|path| path.canonicalize().ok())
        .collect::<Vec<_>>();
    paths.sort_by_key(|path| path.components().count());
    paths.dedup();
    paths
}

fn confinement_error(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "kernel_state_confinement",
        message: message.into(),
    }
}

/// Whether `error` came from provider state confinement refusing to start.
pub fn is_confinement_error(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::LocalTransport {
            operation: "kernel_state_confinement",
            ..
        }
    )
}

/// Whether `error` specifically reports that this kernel is already inside
/// Bubblewrap (nested confinement) and cannot create its own mount namespace.
pub fn is_nested_confinement_error(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::LocalTransport {
            operation: "kernel_state_confinement",
            message,
        } if message.contains("nested confinement")
    )
}

#[cfg(target_os = "linux")]
mod platform {
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    use super::{confinement_error, Secrets, STATE_CONFINEMENT_MARKER_ENV};
    use crate::error::DaemonError;
    use crate::runtime::bounded_process::BoundedCommandExt as _;

    /// Bubblewrap, the setpriv that ends the program with it, and the env that
    /// keeps the stop signals for the program.
    struct Sandbox {
        bubblewrap: PathBuf,
        setpriv: PathBuf,
        env: PathBuf,
    }

    static WORKING_SANDBOX: OnceLock<Sandbox> = OnceLock::new();

    /// Bubblewrap loses its --die-with-parent for the program it starts, so
    /// setpriv sets the program's parent-death signal itself. The kernel stops
    /// a confined process by stopping its sandbox; the program must not
    /// outlive it.
    const PROGRAM_DEATH: [&str; 3] = ["--pdeathsig", "KILL", "--"];

    /// Bubblewrap shares its program's session and process group, and it dies
    /// of the signals that ask a program to stop. A Stop's Ctrl-C, a hang-up
    /// or a SIGTERM to the session would end the sandbox, and with it the
    /// program at once, instead of letting the program handle them. Bubblewrap
    /// ignores them; the program gets them back. A SIGKILL ends both.
    const SANDBOX_SIGNALS: [&str; 2] = ["--ignore-signal=HUP,INT,QUIT,TERM", "--"];
    const PROGRAM_SIGNALS: [&str; 2] = ["--default-signal=HUP,INT,QUIT,TERM", "--"];

    /// Each secret folder is covered by an empty read-only one. The agent's
    /// own paths inside a covered folder are mounted back.
    pub fn wrap(
        program: String,
        args: Vec<String>,
        secrets: &Secrets,
        own: &[PathBuf],
        shared: &[PathBuf],
    ) -> Result<(String, Vec<String>), DaemonError> {
        let sandbox = working_sandbox()?;
        let mut wrapped = SANDBOX_SIGNALS.map(str::to_string).to_vec();
        wrapped.extend([
            path_arg(&sandbox.bubblewrap),
            "--dev-bind".to_string(),
            "/".to_string(),
            "/".to_string(),
        ]);
        for folder in &secrets.folders {
            wrapped.extend(["--tmpfs".to_string(), path_arg(folder)]);
        }
        for path in own.iter().filter(|path| secrets.cover(path)) {
            wrapped.extend(["--bind".to_string(), path_arg(path), path_arg(path)]);
        }
        for path in shared {
            wrapped.extend(["--ro-bind".to_string(), path_arg(path), path_arg(path)]);
        }
        // A write into a covered folder fails instead of vanishing with the
        // process; the paths mounted back keep their own mode.
        for folder in &secrets.folders {
            wrapped.extend(["--remount-ro".to_string(), path_arg(folder)]);
        }
        // The user's service manager and session bus would start a process
        // outside this sandbox, where the folders above are not covered. Their
        // sockets are replaced here, after the agent's own paths are mounted,
        // so no environment of the agent can name them back.
        let session = user_session_endpoints(
            std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
            // SAFETY: getuid takes no arguments and cannot fail.
            unsafe { libc::getuid() },
            std::env::var("DBUS_SESSION_BUS_ADDRESS").ok(),
            &[PathBuf::from("/tmp")],
        );
        for folder in &session.folders {
            wrapped.extend(["--tmpfs".to_string(), path_arg(folder)]);
            wrapped.extend(["--remount-ro".to_string(), path_arg(folder)]);
        }
        for socket in &session.sockets {
            wrapped.extend([
                "--ro-bind".to_string(),
                "/dev/null".to_string(),
                path_arg(socket),
            ]);
        }
        for name in USER_SESSION_ENVIRONMENT {
            wrapped.extend(["--unsetenv".to_string(), (*name).to_string()]);
        }
        Ok(run_inside(sandbox, wrapped, program, args))
    }

    /// The namespaces of its own keep other processes, their memory and their environment out of
    /// sight, and without capabilities nothing inside can change what is mounted.
    pub fn wrap_view(
        program: String,
        args: Vec<String>,
        view: &crate::provider::visitor_place::View,
    ) -> Result<(String, Vec<String>), DaemonError> {
        let sandbox = working_sandbox()?;
        let mut wrapped = SANDBOX_SIGNALS.map(str::to_string).to_vec();
        wrapped.push(path_arg(&sandbox.bubblewrap));
        wrapped.extend(
            [
                "--unshare-user",
                "--unshare-pid",
                "--unshare-ipc",
                "--unshare-uts",
                "--hostname",
                "visitor",
                "--die-with-parent",
                "--cap-drop",
                "ALL",
                "--proc",
                "/proc",
                "--dev",
                "/dev",
                "--tmpfs",
                "/tmp",
            ]
            .map(str::to_string),
        );
        for (target, link) in &view.links {
            wrapped.extend(["--symlink".to_string(), path_arg(target), path_arg(link)]);
        }
        for entry in &view.mounts {
            match entry {
                crate::provider::visitor_place::Mount::ReadOnly(from, to) => {
                    wrapped.extend(["--ro-bind".to_string(), path_arg(from), path_arg(to)]);
                }
                crate::provider::visitor_place::Mount::Writable(from, to) => {
                    wrapped.extend(["--bind".to_string(), path_arg(from), path_arg(to)]);
                }
                crate::provider::visitor_place::Mount::EmptyDir(at) => {
                    wrapped.extend(["--tmpfs".to_string(), path_arg(at)]);
                }
            }
        }
        for name in &view.env_unset {
            wrapped.extend(["--unsetenv".to_string(), name.clone()]);
        }
        for (name, value) in &view.env_set {
            wrapped.extend(["--setenv".to_string(), name.clone(), value.clone()]);
        }
        wrapped.extend(["--remount-ro".to_string(), "/".to_string()]);
        wrapped.extend(["--chdir".to_string(), path_arg(&view.directory)]);
        Ok(run_inside(sandbox, wrapped, program, args))
    }

    /// Ends Bubblewrap's own arguments and names the program it runs.
    fn run_inside(
        sandbox: &Sandbox,
        mut wrapped: Vec<String>,
        program: String,
        args: Vec<String>,
    ) -> (String, Vec<String>) {
        wrapped.extend([
            "--setenv".to_string(),
            STATE_CONFINEMENT_MARKER_ENV.to_string(),
            "1".to_string(),
            "--".to_string(),
            path_arg(&sandbox.setpriv),
        ]);
        wrapped.extend(PROGRAM_DEATH.map(str::to_string));
        wrapped.push(path_arg(&sandbox.env));
        wrapped.extend(PROGRAM_SIGNALS.map(str::to_string));
        wrapped.push(program);
        wrapped.extend(args);
        (path_arg(&sandbox.env), wrapped)
    }

    /// Environment that names the user's session bus.
    const USER_SESSION_ENVIRONMENT: &[&str] = &["DBUS_SESSION_BUS_ADDRESS"];

    /// What reaches the user's service manager or session bus from a process
    /// that shares the user's runtime folder.
    #[derive(Debug, Default, PartialEq, Eq)]
    pub struct UserSessionEndpoints {
        /// Folders of sockets, replaced by empty read-only ones.
        pub folders: Vec<PathBuf>,
        /// Socket files, replaced by an empty file.
        pub sockets: Vec<PathBuf>,
    }

    /// The user manager's sockets (`systemd/`), the session bus (`bus`,
    /// `dbus-1/`) and the bus the environment names, of the runtime folder
    /// `XDG_RUNTIME_DIR` names and of `/run/user/<uid>`, and the session buses
    /// `dbus-launch` leaves as `dbus-*` sockets in the temp folders, where they
    /// exist. A call to any of them can start a service outside the sandbox
    /// (D-Bus activation), so each is replaced. The rest of the runtime
    /// folder stays the agent's.
    pub fn user_session_endpoints(
        runtime: Option<PathBuf>,
        uid: u32,
        bus_address: Option<String>,
        temp_folders: &[PathBuf],
    ) -> UserSessionEndpoints {
        let mut endpoints = UserSessionEndpoints::default();
        let runtimes = runtime
            .into_iter()
            .chain([PathBuf::from(format!("/run/user/{uid}"))])
            .filter(|runtime| runtime.is_absolute());
        let mut sockets = Vec::new();
        for runtime in runtimes {
            for folder in ["systemd", "dbus-1"] {
                endpoints.folders.push(runtime.join(folder));
            }
            sockets.push(runtime.join("bus"));
        }
        sockets.extend(bus_address.iter().flat_map(|address| {
            address
                .split(',')
                .flat_map(|part| part.split(';'))
                .filter_map(|part| part.strip_prefix("unix:path="))
                .map(|path| PathBuf::from(path.split(',').next().unwrap_or(path)))
        }));
        for folder in temp_folders {
            sockets.extend(
                std::fs::read_dir(folder)
                    .into_iter()
                    .flatten()
                    .filter_map(Result::ok)
                    .filter(|entry| entry.file_name().to_string_lossy().starts_with("dbus-"))
                    .filter(|entry| {
                        entry
                            .file_type()
                            .is_ok_and(|kind| std::os::unix::fs::FileTypeExt::is_socket(&kind))
                    })
                    .map(|entry| entry.path()),
            );
        }
        endpoints.folders.retain(|folder| folder.is_dir());
        endpoints.folders.sort();
        endpoints.folders.dedup();
        sockets.retain(|socket| {
            socket.is_absolute()
                && std::fs::symlink_metadata(socket).is_ok_and(|meta| !meta.is_dir())
                && !endpoints
                    .folders
                    .iter()
                    .any(|folder| socket.starts_with(folder))
        });
        sockets.sort();
        sockets.dedup();
        endpoints.sockets = sockets;
        endpoints
    }

    pub fn prefix_len(args: &[String]) -> Option<usize> {
        let separator = args
            .windows(4)
            .position(|window| window == ["--setenv", STATE_CONFINEMENT_MARKER_ENV, "1", "--"])?
            + 3;
        let death = separator + 2;
        let signals = death + PROGRAM_DEATH.len() + 1;
        let program = signals + PROGRAM_SIGNALS.len();
        (args.get(death..death + PROGRAM_DEATH.len())? == PROGRAM_DEATH
            && args.get(signals..program)? == PROGRAM_SIGNALS
            && program < args.len())
        .then_some(program + 1)
    }

    /// Bubblewrap stays the leader and runs the program as its only child.
    pub fn confined_program(leader: u32) -> Option<u32> {
        let children =
            std::fs::read_to_string(format!("/proc/{leader}/task/{leader}/children")).ok()?;
        let mut children = children.split_whitespace();
        match (children.next(), children.next()) {
            (Some(program), None) => program.parse().ok(),
            _ => None,
        }
    }

    pub fn confined_program_signal(status: &std::process::ExitStatus) -> Option<i32> {
        use std::os::unix::process::ExitStatusExt as _;
        // Bubblewrap cannot re-raise its program's signal n and exits 128 + n
        // instead, so a program that exits 129..=192 itself is named as that
        // signal too: the convention a shell's $? follows.
        status.signal().or_else(|| {
            status
                .code()
                .map(|code| code - 128)
                .filter(|signal| (1..=libc::SIGRTMAX()).contains(signal))
        })
    }

    fn path_arg(path: &Path) -> String {
        path.display().to_string()
    }

    fn on_path(name: &str) -> Option<PathBuf> {
        std::env::var_os("PATH")
            .into_iter()
            .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
            .map(|directory| directory.join(name))
            .find(|candidate| candidate.is_file())
    }

    fn in_bubblewrap_profile(profile: &str) -> bool {
        profile.split_whitespace().next().is_some_and(|name| {
            name.split("//&")
                .any(|part| matches!(part, "bwrap" | "unpriv_bwrap"))
        })
    }

    fn namespace_probe_refusal(stderr: &str, nested: bool) -> Option<&'static str> {
        let denied = stderr.contains("bwrap:")
            && stderr.contains("namespace")
            && (stderr.contains("Operation not permitted")
                || stderr.contains("Permission denied")
                || stderr.contains("No permissions to create"));
        if !denied {
            return None;
        }
        Some(if nested {
            "provider confinement could not start: the kernel is already inside Bubblewrap (nested confinement) and cannot create its own mount namespace. For a drill, ask the host operator to start a dedicated drill kernel as a host service with its own Chariox home, or use a dedicated lab machine"
        } else {
            "provider confinement could not start: Linux denied Bubblewrap a mount namespace. Ask the host operator to check the AppArmor policy for unprivileged user namespaces and the kernel service's namespace restrictions and capabilities, then retry from an authorized host service or dedicated lab machine"
        })
    }

    /// Bubblewrap, setpriv and env from PATH, once they have run a program in
    /// a namespace on this machine.
    fn working_sandbox() -> Result<&'static Sandbox, DaemonError> {
        if let Some(sandbox) = WORKING_SANDBOX.get() {
            return Ok(sandbox);
        }
        let bubblewrap = on_path("bwrap").ok_or_else(|| {
            confinement_error(
                "agents run inside Bubblewrap so they cannot read the kernel's secrets, and bwrap is not installed; install bubblewrap (apt install bubblewrap, dnf install bubblewrap) and retry",
            )
        })?;
        let setpriv = on_path("setpriv").ok_or_else(|| {
            confinement_error(
                "agents run inside Bubblewrap and end with it through setpriv, which is not installed; install util-linux (apt install util-linux, dnf install util-linux-core) and retry",
            )
        })?;
        let env = on_path("env").ok_or_else(|| {
            confinement_error(
                "agents run inside Bubblewrap and get their stop signals through env, which is not installed; install coreutils 8.31 or later and retry",
            )
        })?;
        let output = crate::process_spawn::command(&env)
            .args(SANDBOX_SIGNALS)
            .arg(&bubblewrap)
            .args(["--dev-bind", "/", "/", "--"])
            .arg(&setpriv)
            .args(PROGRAM_DEATH)
            .arg(&env)
            .args(PROGRAM_SIGNALS)
            .arg(&bubblewrap)
            .arg("--version")
            .bounded_output()
            .map_err(|error| {
                confinement_error(format!("could not run {}: {error}", bubblewrap.display()))
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let profile = std::fs::read_to_string("/proc/self/attr/current").unwrap_or_default();
            let nested = std::env::var_os(STATE_CONFINEMENT_MARKER_ENV).is_some()
                || in_bubblewrap_profile(&profile);
            if let Some(reason) = namespace_probe_refusal(&stderr, nested) {
                return Err(confinement_error(reason));
            }
            return Err(confinement_error(format!(
                "{} with {} and {} could not run the provider confinement probe ({}); check the Bubblewrap and util-linux installation and that env is from coreutils 8.31 or later",
                bubblewrap.display(),
                setpriv.display(),
                env.display(),
                stderr.trim()
            )));
        }
        Ok(WORKING_SANDBOX.get_or_init(|| Sandbox {
            bubblewrap,
            setpriv,
            env,
        }))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_user_manager_and_session_bus_are_named_where_they_exist() {
            // A socket path must fit in SUN_LEN, which a test temp folder may not.
            let root = PathBuf::from(format!("/tmp/smu-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            let runtime = root.join("run-user");
            std::fs::create_dir_all(runtime.join("systemd")).unwrap();
            std::fs::write(runtime.join("bus"), "").unwrap();
            let other = root.join("other-bus");
            std::fs::write(&other, "").unwrap();
            let temp = root.join("tmp");
            std::fs::create_dir_all(&temp).unwrap();
            let launched = temp.join("dbus-AbC123");
            let _listener = std::os::unix::net::UnixListener::bind(&launched).unwrap();
            std::fs::write(temp.join("dbus-not-a-socket"), "").unwrap();
            let endpoints = user_session_endpoints(
                Some(runtime.clone()),
                4_000_000_000,
                Some(format!("unix:path={},guid=1", other.display())),
                std::slice::from_ref(&temp),
            );
            assert_eq!(endpoints.folders, vec![runtime.join("systemd")]);
            assert_eq!(
                endpoints.sockets,
                vec![other, runtime.join("bus"), launched]
            );
            assert_eq!(
                user_session_endpoints(None, 4_000_000_000, None, &[]),
                UserSessionEndpoints::default()
            );
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn namespace_probe_names_nested_confinement_and_the_supported_drill_path() {
            assert!(in_bubblewrap_profile("bwrap//&unpriv_bwrap (enforce)"));
            assert!(!in_bubblewrap_profile("unconfined"));
            let reason = namespace_probe_refusal(
                "bwrap: Creating new namespace failed: Operation not permitted",
                true,
            )
            .unwrap();
            assert!(reason.contains("nested confinement"));
            assert!(reason.contains("dedicated drill kernel as a host service"));
        }

        #[test]
        fn namespace_probe_distinguishes_host_policy_from_other_startup_failures() {
            let reason =
                namespace_probe_refusal("bwrap: No permissions to create a new namespace", false)
                    .unwrap();
            assert!(reason.contains("AppArmor") && reason.contains("capabilities"));
            assert!(namespace_probe_refusal("env: unrecognized option", false).is_none());
            assert!(
                namespace_probe_refusal("bwrap: Can't bind mount: Permission denied", true)
                    .is_none()
            );
        }
    }
}

#[cfg(any(test, target_os = "macos"))]
mod macos_seatbelt {
    use std::path::{Path, PathBuf};

    use super::{confinement_error, Secrets};
    use crate::error::DaemonError;

    pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
    pub const PROFILE_HEADER: &str = ";; chariox kernel state confinement\n";

    /// Seatbelt forbids nested `sandbox_init()` calls (`EPERM`), so when a
    /// launch already carries a macOS workspace write fence (`sandbox-exec -f
    /// <workspace-*.sb> <program> ...`), its rules are merged into this single
    /// profile before kernel secret confinement. Because SBPL evaluates matching
    /// rules last-rule-wins, placing kernel secret denials after the workspace
    /// fence rules keeps kernel secrets authoritative.
    pub fn wrap_with_merged_fence(
        program: String,
        args: Vec<String>,
        secrets: &Secrets,
        own: &[PathBuf],
        shared: &[PathBuf],
    ) -> Result<(String, Vec<String>), DaemonError> {
        let (effective_program, effective_args, fence_rules) = if program == SANDBOX_EXEC
            && super::super::workspace_write_fence::workspace_write_fence_prefix_len(&args)
                == Some(3)
        {
            let rules = extract_workspace_fence_rules(&args[1])?;
            let inner_program = args[2].clone();
            let inner_args = args[3..].to_vec();
            (inner_program, inner_args, Some(rules))
        } else {
            (program, args, None)
        };

        let mut profile = format!("{PROFILE_HEADER}(version 1)\n(allow default)\n");
        if let Some(rules) = fence_rules {
            profile.push_str(&rules);
            profile.push('\n');
        }
        for folder in &secrets.folders {
            profile.push_str(&format!(
                "(deny file-read* file-write* (regex #\"^{}(/|$)\"))\n",
                escaped(folder)
            ));
        }
        for path in own.iter().filter(|path| secrets.cover(path)) {
            profile.push_str(&format!(
                "(allow file-read* file-write* (regex #\"^{}(/|$)\"))\n",
                escaped(path)
            ));
        }
        for path in shared {
            let path = escaped(path);
            profile.push_str(&format!(
                "(allow file-read* (regex #\"^{path}(/|$)\"))\n(deny file-write* (regex #\"^{path}(/|$)\"))\n",
            ));
        }
        let mut wrapped = vec!["-p".to_string(), profile, effective_program];
        wrapped.extend(effective_args);
        Ok((SANDBOX_EXEC.to_string(), wrapped))
    }

    fn extract_workspace_fence_rules(fence_path: &str) -> Result<String, DaemonError> {
        let raw = std::fs::read_to_string(fence_path).map_err(|error| {
            confinement_error(format!(
                "could not read workspace write fence profile `{fence_path}` to merge into macOS Seatbelt confinement: {error}"
            ))
        })?;
        let trimmed = raw.trim();
        let Some(without_version) = trimmed.strip_prefix("(version 1)") else {
            return Err(confinement_error(format!(
                "workspace write fence profile `{fence_path}` is malformed: missing leading `(version 1)`"
            )));
        };
        let Some(body) = without_version.trim().strip_suffix("(allow default)") else {
            return Err(confinement_error(format!(
                "workspace write fence profile `{fence_path}` is malformed: missing trailing `(allow default)`"
            )));
        };
        let rules = body.trim();
        if rules.is_empty() {
            return Err(confinement_error(format!(
                "workspace write fence profile `{fence_path}` is malformed: contains no fence rules"
            )));
        }
        Ok(rules.to_string())
    }

    pub fn prefix_len(args: &[String]) -> Option<usize> {
        (args.len() >= 3 && args[0] == "-p" && args[1].starts_with(PROFILE_HEADER)).then_some(3)
    }

    fn escaped(path: &Path) -> String {
        let mut escaped = String::new();
        for character in path.display().to_string().chars() {
            if "\\.+*?()|[]{}^$\"".contains(character) {
                escaped.push('\\');
            }
            escaped.push(character);
        }
        escaped
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::path::{Path, PathBuf};

    use super::{confinement_error, macos_seatbelt, Secrets};
    use crate::error::DaemonError;

    pub fn wrap(
        program: String,
        args: Vec<String>,
        secrets: &Secrets,
        own: &[PathBuf],
        shared: &[PathBuf],
    ) -> Result<(String, Vec<String>), DaemonError> {
        if !Path::new(macos_seatbelt::SANDBOX_EXEC).exists() {
            return Err(confinement_error(format!(
                "agents run inside Seatbelt so they cannot read the kernel's secrets, and {} is missing",
                macos_seatbelt::SANDBOX_EXEC
            )));
        }
        macos_seatbelt::wrap_with_merged_fence(program, args, secrets, own, shared)
    }

    pub fn prefix_len(args: &[String]) -> Option<usize> {
        macos_seatbelt::prefix_len(args)
    }

    /// sandbox-exec becomes the program it confines.
    pub fn confined_program(leader: u32) -> Option<u32> {
        Some(leader)
    }

    pub fn confined_program_signal(status: &std::process::ExitStatus) -> Option<i32> {
        use std::os::unix::process::ExitStatusExt as _;
        status.signal()
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod platform {
    use std::path::PathBuf;

    use super::{confinement_error, Secrets};
    use crate::error::DaemonError;

    pub fn wrap(
        _program: String,
        _args: Vec<String>,
        _secrets: &Secrets,
        _own: &[PathBuf],
        _shared: &[PathBuf],
    ) -> Result<(String, Vec<String>), DaemonError> {
        Err(confinement_error(
            "this operating system cannot keep agents away from the kernel's secrets, so the kernel starts no agent processes on it",
        ))
    }

    pub fn prefix_len(_args: &[String]) -> Option<usize> {
        None
    }

    pub fn confined_program(_leader: u32) -> Option<u32> {
        None
    }

    #[cfg(unix)]
    pub fn confined_program_signal(_status: &std::process::ExitStatus) -> Option<i32> {
        None
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "state_confinement_tests.rs"]
pub mod tests;

#[cfg(test)]
mod macos_seatbelt_tests {
    use std::path::PathBuf;

    use crate::test_temp_dir::TestTempDir;

    use super::{macos_seatbelt, Secrets};

    #[test]
    fn macos_state_confinement_merges_workspace_write_fence_into_single_sandbox_exec() {
        let temp = TestTempDir::new("macos-seatbelt-merge");
        let fence_dir = temp.path().join("chariox-workspace-write-fences");
        std::fs::create_dir_all(&fence_dir).unwrap();
        let fence_path = fence_dir.join("workspace-deadbeef.sb");
        let fence_profile = super::super::workspace_write_fence::macos_seatbelt_profile(
            &[PathBuf::from("/repo/selected")],
            &[PathBuf::from("/repo/selected/nested-git")],
        );
        std::fs::write(&fence_path, &fence_profile).unwrap();

        let secrets = Secrets {
            folders: vec![
                PathBuf::from("/Users/test/.chariox/state"),
                PathBuf::from("/Users/test/.chariox/vault"),
            ],
        };
        let own = vec![PathBuf::from(
            "/Users/test/.chariox/state/provider-accounts/own",
        )];
        let shared = vec![PathBuf::from("/Users/test/.chariox/kernels/active")];

        let (program, args) = macos_seatbelt::wrap_with_merged_fence(
            macos_seatbelt::SANDBOX_EXEC.to_string(),
            vec![
                "-f".to_string(),
                fence_path.display().to_string(),
                "/opt/claude".to_string(),
                "--print".to_string(),
            ],
            &secrets,
            &own,
            &shared,
        )
        .expect("merged Seatbelt profile should succeed");

        assert_eq!(program, macos_seatbelt::SANDBOX_EXEC);
        assert_eq!(args[0], "-p");
        assert_eq!(args[2], "/opt/claude");
        assert_eq!(args[3], "--print");
        assert!(
            args.iter().all(|arg| arg != macos_seatbelt::SANDBOX_EXEC),
            "macOS Seatbelt cannot nest sandbox-exec: {args:?}"
        );
        assert!(
            !args.iter().any(|arg| arg == "-f"),
            "inner -f workspace fence wrapper must be merged into -p profile: {args:?}"
        );
        assert_eq!(macos_seatbelt::prefix_len(&args), Some(3));

        let merged = &args[1];
        assert!(
            merged.starts_with(macos_seatbelt::PROFILE_HEADER),
            "{merged}"
        );
        let fence_deny = merged
            .find("(deny file-write* (subpath \"/repo/selected\"))")
            .expect("merged profile must preserve workspace write denial");
        let fence_allow = merged
            .find("(allow file-write* (subpath \"/repo/selected/nested-git\"))")
            .expect("merged profile must preserve nested git exception");
        let secret_deny = merged
            .find("(deny file-read* file-write* (regex #\"^/Users/test/\\.chariox/state(/|$)\"))")
            .expect("merged profile must preserve kernel secret denial");
        let own_allow = merged
            .find("(allow file-read* file-write* (regex #\"^/Users/test/\\.chariox/state/provider-accounts/own(/|$)\"))")
            .expect("merged profile must preserve agent-owned path allowance");
        let shared_read = merged
            .find("(allow file-read* (regex #\"^/Users/test/\\.chariox/kernels/active(/|$)\"))")
            .expect("merged profile must preserve shared read-only path");
        assert!(
            fence_deny < fence_allow && fence_allow < secret_deny && secret_deny < own_allow,
            "SBPL last-rule-wins ordering must keep kernel secret confinement authoritative:\n{merged}"
        );
        assert!(shared_read > secret_deny);
    }

    #[test]
    fn macos_state_confinement_fails_closed_on_missing_or_malformed_workspace_fence_profile() {
        let temp = TestTempDir::new("macos-seatbelt-malformed");
        let fence_dir = temp.path().join("chariox-workspace-write-fences");
        std::fs::create_dir_all(&fence_dir).unwrap();
        let missing = fence_dir.join("workspace-missing.sb");
        let secrets = Secrets {
            folders: vec![PathBuf::from("/Users/test/.chariox/state")],
        };

        let missing_err = macos_seatbelt::wrap_with_merged_fence(
            macos_seatbelt::SANDBOX_EXEC.to_string(),
            vec![
                "-f".to_string(),
                missing.display().to_string(),
                "/opt/claude".to_string(),
            ],
            &secrets,
            &[],
            &[],
        )
        .expect_err("missing workspace fence profile must fail closed");
        assert!(
            missing_err.to_string().contains("workspace write fence"),
            "{missing_err}"
        );

        let malformed = fence_dir.join("workspace-bad.sb");
        std::fs::write(&malformed, "(deny default)\n").unwrap();
        let bad_err = macos_seatbelt::wrap_with_merged_fence(
            macos_seatbelt::SANDBOX_EXEC.to_string(),
            vec![
                "-f".to_string(),
                malformed.display().to_string(),
                "/opt/claude".to_string(),
            ],
            &secrets,
            &[],
            &[],
        )
        .expect_err("malformed workspace fence profile must fail closed");
        assert!(
            bad_err.to_string().contains("workspace write fence"),
            "{bad_err}"
        );
    }

    #[test]
    fn macos_state_confinement_without_workspace_fence_emits_single_sandbox_exec() {
        let secrets = Secrets {
            folders: vec![PathBuf::from("/Users/test/.chariox/vault")],
        };
        let (program, args) = macos_seatbelt::wrap_with_merged_fence(
            "/opt/claude".to_string(),
            vec!["--version".to_string()],
            &secrets,
            &[],
            &[],
        )
        .expect("ordinary macOS confinement should succeed");
        assert_eq!(program, macos_seatbelt::SANDBOX_EXEC);
        assert_eq!(args[0], "-p");
        assert_eq!(args[2], "/opt/claude");
        assert_eq!(args[3], "--version");
        assert_eq!(macos_seatbelt::prefix_len(&args), Some(3));
    }
}

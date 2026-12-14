use std::env;
use std::path::{Path, PathBuf};

use super::{persisted_daemon, DaemonConfig};

impl DaemonConfig {
    pub fn default_local_socket_path(daemon_id: &str) -> PathBuf {
        super::socket_path::default_socket_path(daemon_id, &default_config_dir(), unsafe {
            libc::geteuid()
        })
    }

    pub fn default_session_history_root() -> PathBuf {
        default_config_dir().join("sessions")
    }

    pub fn operational_history_path(&self) -> PathBuf {
        if let Some(root) = &self.publication_control_state_root {
            return root.join("history").join("operational.db");
        }
        self.user_config
            .history
            .operational
            .path
            .as_deref()
            .map(expand_user_path)
            .unwrap_or_else(|| default_config_dir().join("history").join("operational.db"))
    }

    pub fn operational_artifact_root(&self) -> PathBuf {
        if let Some(root) = &self.publication_control_state_root {
            return root.join("artifacts");
        }
        self.user_config
            .artifacts
            .operational
            .root
            .as_deref()
            .map(expand_user_path)
            .unwrap_or_else(|| default_state_dir().join("artifacts"))
    }

    pub fn operational_artifact_index_path(&self) -> PathBuf {
        if self.publication_control_state_root.is_some() {
            return self.operational_artifact_root().join("index.db");
        }
        self.user_config
            .artifacts
            .operational
            .index_path
            .as_deref()
            .map(expand_user_path)
            .unwrap_or_else(|| self.operational_artifact_root().join("index.db"))
    }

    pub fn durable_state_path(&self) -> PathBuf {
        if let Some(root) = &self.publication_control_state_root {
            return root.join("state.db");
        }
        self.user_config
            .state
            .path
            .as_deref()
            .map(expand_user_path)
            .unwrap_or_else(|| default_durable_state_path(&default_config_dir(), &self.daemon_id))
    }

    /// The person's files (`crate::person_assets`), beside the durable state that holds the person document.
    pub fn person_asset_root(&self) -> PathBuf {
        self.durable_state_path()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(default_config_dir)
            .join("person-assets")
    }

    pub fn account_profile_registry_path(&self) -> PathBuf {
        self.private_runtime_state_root()
            .join("provider-accounts.json")
    }

    pub fn private_runtime_state_root(&self) -> PathBuf {
        if self.publication_control_state_root.is_some() {
            return self
                .user_config_path
                .parent()
                .unwrap_or(Path::new("."))
                .join("kernels")
                .join(&self.daemon_id);
        }
        self.durable_state_path()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(default_config_dir)
    }

    pub fn session_history_root(&self) -> PathBuf {
        self.publication_control_state_root
            .as_ref()
            .map(|root| root.join("sessions"))
            .unwrap_or_else(|| self.session_history_root_default.clone())
    }

    pub fn workflow_runtime_artifact_root(&self) -> PathBuf {
        self.durable_state_path()
            .parent()
            .map(|root| root.join("workflow-runtime"))
            .unwrap_or_else(|| {
                default_state_dir()
                    .join("workflow-runtime")
                    .join(&self.daemon_id)
            })
    }

    /// Where workflow node instruction files live: in the kernel home, outside
    /// the state agents cannot read, because each node's agent rereads its own.
    pub fn workflow_instruction_root(&self) -> PathBuf {
        Self::workflow_instruction_mount().join(&self.daemon_id)
    }

    pub(crate) fn workflow_instruction_mount() -> PathBuf {
        default_config_dir().join("workflow-instructions")
    }

    pub fn workflow_code_artifact_root(&self) -> PathBuf {
        self.durable_state_path()
            .parent()
            .map(|root| root.join("workflow-code"))
            .unwrap_or_else(|| default_config_dir().join("workflow-code"))
    }

    pub fn workflow_registry_root(&self) -> PathBuf {
        self.durable_state_path()
            .parent()
            .map(|root| root.join("workflows"))
            .unwrap_or_else(|| default_config_dir().join("workflows"))
    }

    pub fn slice_root(&self) -> PathBuf {
        if let Some(root) = std::env::var_os("CHARIOX_SLICE_ROOT") {
            return PathBuf::from(root);
        }
        self.user_config
            .slices
            .root
            .as_deref()
            .map(expand_user_path)
            .unwrap_or_else(|| default_config_dir().join("slices"))
    }

    pub fn kernel_event_counter_path(&self) -> PathBuf {
        self.event_counter_root()
            .join(&self.daemon_id)
            .join("event-counter.json")
    }

    pub fn kernel_relay_event_counter_path(&self) -> PathBuf {
        self.event_counter_root()
            .join(&self.daemon_id)
            .join("relay-event-counter.json")
    }

    pub fn kernel_prompt_counter_path(&self) -> PathBuf {
        self.event_counter_root()
            .join(&self.daemon_id)
            .join("prompt-counter.json")
    }

    fn event_counter_root(&self) -> PathBuf {
        if let Some(root) = &self.publication_control_state_root {
            return root.join("kernel-events");
        }
        self.user_config
            .state
            .path
            .as_deref()
            .filter(|path| !path.trim().is_empty())
            .map(expand_user_path)
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .map(|root| root.join("kernel-events"))
            .unwrap_or_else(|| default_state_dir().join("kernel-events"))
    }

    pub fn default_machine_identity_path() -> PathBuf {
        default_config_dir().join("machine").join("identity.json")
    }

    pub fn default_kernel_registry_path() -> PathBuf {
        default_config_dir().join("kernels").join("registry.json")
    }

    pub fn default_active_kernel_registry_dir() -> PathBuf {
        default_config_dir().join("kernels").join("active")
    }

    /// The owner-only file where a laptop kernel listening on `port` writes
    /// its local auth token. Local clients derive the same path from
    /// `CHARIOX_HOME`, `XDG_STATE_HOME` or `HOME` and the port they connect to.
    pub fn default_kernel_local_auth_token_path(port: u16) -> PathBuf {
        default_state_dir()
            .join("kernel-local-auth")
            .join(format!("{port}.token"))
    }

    /// The file where the kernel listening on `port` names its own process,
    /// so anything that supervises it reads the running kernel's PID from it.
    pub fn default_kernel_pid_path(port: u16) -> PathBuf {
        default_state_dir()
            .join("kernel-pid")
            .join(format!("{port}.pid"))
    }

    pub fn default_daemon_config_path() -> PathBuf {
        persisted_daemon::default_daemon_config_path()
    }

    pub fn default_user_config_path() -> PathBuf {
        default_config_dir().join("config.toml")
    }
}

pub(crate) fn default_state_dir() -> PathBuf {
    if let Some(home_dir) = chariox_home_dir() {
        return home_dir.join("state");
    }

    if let Some(state_dir) = env::var_os("XDG_STATE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    {
        return state_dir.join("chariox");
    }

    if let Some(home_dir) = env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    {
        return home_dir.join(".local").join("state").join("chariox");
    }

    env::temp_dir().join("chariox")
}

/// Where what every kernel of this computer shares for this OS user is kept, whichever
/// `CHARIOX_HOME` a kernel runs in.
#[cfg(not(test))]
pub(super) fn machine_wide_config_dir() -> PathBuf {
    #[cfg(windows)]
    if let Some(program_data) = env::var_os("ProgramData").filter(|value| !value.is_empty()) {
        return PathBuf::from(program_data).join("Chariox");
    }
    if let Some(config_dir) = env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    {
        return config_dir.join("chariox");
    }
    if let Some(home_dir) = env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    {
        return home_dir.join(".chariox");
    }
    env::temp_dir().join("chariox").join("config")
}

pub(crate) fn default_config_dir() -> PathBuf {
    if let Some(home_dir) = chariox_home_dir() {
        return home_dir;
    }

    if let Some(config_dir) = env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    {
        return config_dir.join("chariox");
    }

    if let Some(home_dir) = env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    {
        return home_dir.join(".chariox");
    }

    env::temp_dir().join("chariox").join("config")
}

pub(super) fn default_durable_state_path(home: &Path, daemon_id: &str) -> PathBuf {
    home.join("kernels").join(daemon_id).join("state.db")
}

fn expand_user_path(value: &str) -> PathBuf {
    expand_user_path_from_home(value, chariox_home_dir().as_deref())
}

pub(super) fn expand_user_path_from_home(value: &str, chariox_home: Option<&Path>) -> PathBuf {
    let value = value.trim();
    if let Some(home_dir) = chariox_home {
        if value == "~/.chariox" {
            return home_dir.to_path_buf();
        }
        if let Some(suffix) = value.strip_prefix("~/.chariox/") {
            return home_dir.join(suffix);
        }
    }
    if value == "~" {
        return env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(value));
    }
    if let Some(suffix) = value.strip_prefix("~/") {
        if let Some(home_dir) = env::var_os("HOME").map(PathBuf::from) {
            return home_dir.join(suffix);
        }
    }
    PathBuf::from(value)
}

/// Every folder where this kernel keeps its own state: its home, config, state and logs. Files on
/// the machine never reach into them.
pub(crate) fn kernel_state_roots() -> Vec<PathBuf> {
    let mut roots = vec![
        default_config_dir(),
        default_state_dir(),
        crate::logging::default_log_root(),
    ];
    roots.extend(chariox_home_dir());
    roots.extend(
        env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(|home| PathBuf::from(home).join(".chariox")),
    );
    roots
}

pub(super) fn chariox_home_dir() -> Option<PathBuf> {
    env::var_os("CHARIOX_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::DaemonError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct UserProviderConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default)]
    pub workspace_live_sync: WorkspaceLiveSyncConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceLiveSyncConfig {
    pub mode: WorkspaceLiveSyncMode,
}

impl Default for WorkspaceLiveSyncConfig {
    fn default() -> Self {
        Self {
            mode: WorkspaceLiveSyncMode::Unrestricted,
        }
    }
}

impl WorkspaceLiveSyncConfig {
    pub fn from_mode(mode: WorkspaceLiveSyncMode) -> Self {
        Self { mode }
    }

    pub fn requires_workspace_live_sync(&self) -> bool {
        self.mode.requires_workspace_live_sync()
    }

    pub fn tracks_workspace_live_sync(&self) -> bool {
        self.mode.tracks_workspace_live_sync()
    }

    pub(super) fn validate(&self) -> Result<(), DaemonError> {
        Ok(())
    }

    /// MP-08 OWNER-20 discontinued Workspace Live Sync in UI and commands.
    /// Existing `config.toml` files that still say `workspace_live_sync = "managed"`
    /// stay bootable instead of panicking, and must not force default Rooms into
    /// managed write fencing (which refuses provider launches on Linux and cannot
    /// be turned off through retired UI/commands).
    pub(super) fn clamp_discontinued(&mut self) -> Option<String> {
        if self.mode == WorkspaceLiveSyncMode::Managed {
            self.mode = WorkspaceLiveSyncMode::Unrestricted;
            return Some(
                "providers.workspace_live_sync = \"managed\" is discontinued; ignoring it and using \"off\" for default Rooms"
                    .to_string(),
            );
        }
        None
    }
}

impl From<WorkspaceLiveSyncMode> for WorkspaceLiveSyncConfig {
    fn from(mode: WorkspaceLiveSyncMode) -> Self {
        Self::from_mode(mode)
    }
}

impl From<WorkspaceLiveSyncConfig> for WorkspaceLiveSyncMode {
    fn from(value: WorkspaceLiveSyncConfig) -> Self {
        value.mode
    }
}

impl Serialize for WorkspaceLiveSyncConfig {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(match self.mode {
            WorkspaceLiveSyncMode::Managed => "managed",
            WorkspaceLiveSyncMode::Tracked => "tracked",
            WorkspaceLiveSyncMode::Unrestricted => "off",
        })
    }
}

impl<'de> Deserialize<'de> for WorkspaceLiveSyncConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        WorkspaceLiveSyncMode::parse_config_policy(&value)
            .map(Self::from_mode)
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceLiveSyncMode {
    Managed,
    Tracked,
    Unrestricted,
}

impl WorkspaceLiveSyncMode {
    pub fn as_config_str(&self) -> &'static str {
        match self {
            Self::Managed => "managed",
            Self::Tracked => "tracked",
            Self::Unrestricted => "off",
        }
    }

    pub(super) fn parse_config_policy(value: &str) -> Result<Self, DaemonError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "managed" => Ok(Self::Managed),
            "tracked" => Ok(Self::Tracked),
            "off" | "unrestricted" => Ok(Self::Unrestricted),
            _ => Err(DaemonError::InvalidConfig {
                field: "providers.workspace_live_sync",
                message: "value must be `off`, `managed`, or `tracked`",
            }),
        }
    }

    pub fn requires_workspace_live_sync(&self) -> bool {
        matches!(self, Self::Managed)
    }

    pub fn tracks_workspace_live_sync(&self) -> bool {
        matches!(self, Self::Tracked)
    }
}

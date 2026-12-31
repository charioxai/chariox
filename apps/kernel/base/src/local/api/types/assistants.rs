//! Row 1134: assistants (`docs/ASSISTANTS.md`). One request with an `action`, answered by one result.
use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AssistantsRequest {
    List,
    Create {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(flatten)]
        choices: AssistantChoices,
        #[serde(default)]
        make_default: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_ms: Option<u64>,
    },
    /// The default for a prompt sent with nothing focused: this machine's default, or a new one made
    /// the default with these choices. Two clients asking at once get the same assistant.
    EnsureDefault {
        #[serde(flatten)]
        choices: AssistantChoices,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_ms: Option<u64>,
    },
    SetDefault {
        assistant_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_ms: Option<u64>,
    },
    /// Clears the person's default mark on this machine without assigning another assistant as default.
    /// `after_ms` carries the highest decision timestamp seen across machines on explicit clear;
    /// `sync_cleared_at_ms` propagates an existing clear timestamp from another machine without advancing it.
    ClearDefault {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assistant_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sync_cleared_at_ms: Option<u64>,
    },
    Rename {
        assistant_id: String,
        name: String,
    },
    /// Ends the assistant's thread and removes its folder.
    Delete {
        assistant_id: String,
    },
}

/// The composer's choices for an assistant; everything else is the machine's default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssistantChoices {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AssistantsResult {
    Listed {
        assistants: Vec<AssistantView>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_cleared_at_ms: Option<u64>,
    },
    Created {
        assistant: AssistantView,
    },
    Ensured {
        assistant: AssistantView,
        created: bool,
    },
    Updated {
        assistant: AssistantView,
    },
    DefaultCleared {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assistant: Option<AssistantView>,
        default_cleared_at_ms: u64,
    },
    Deleted {
        assistant_id: String,
    },
}

/// What a client shows of an assistant without opening its thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssistantView {
    pub assistant_id: String,
    pub name: String,
    pub provider: String,
    pub model: Option<String>,
    pub account_profile: Option<String>,
    pub effort: Option<String>,
    pub is_default: bool,
    pub default_since_ms: Option<u64>,
    /// The hidden Room and agent of its thread: prompt and read it with the Room requests.
    pub thread: AssistantThread,
    pub machine_alias: String,
    pub activity: AssistantActivity,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssistantThread {
    pub session_id: String,
    pub agent_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssistantActivity {
    Idle,
    Working,
    /// A card or a question waits for an answer.
    Waiting,
}

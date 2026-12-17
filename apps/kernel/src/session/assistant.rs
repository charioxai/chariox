//! Row 1134: the hidden Room that hosts an assistant's thread carries the assistant's record
//! (`docs/ASSISTANTS.md`). It is durable with the Room, so a restart keeps the assistant, its thread
//! and whether it is this machine's default.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionAssistant {
    pub assistant_id: String,
    pub name: String,
    /// When this assistant became this machine's default; none when it is not the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_since_ms: Option<u64>,
}

/// How every assistant id starts; its folder under the Chariox home is named by its id.
pub const ASSISTANT_ID_PREFIX: &str = "assistant-";

impl SessionAssistant {
    pub fn new(name: String) -> Self {
        Self {
            assistant_id: format!("{ASSISTANT_ID_PREFIX}{:032x}", rand::random::<u128>()),
            name,
            default_since_ms: None,
        }
    }

    pub fn is_default(&self) -> bool {
        self.default_since_ms.is_some()
    }
}

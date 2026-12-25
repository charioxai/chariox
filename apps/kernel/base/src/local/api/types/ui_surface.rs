//! Protocol 1025: a person's client (a browser tab of the shell) offers its UI to agents. The tab registers
//! the shell actions it handles on a `ui_surface` relay subscription, and the kernel pushes calls to it there.
use chariox_app_package::v2::UiActionDeclaration;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What a client is, so an agent can say "my desktop" or "my phone".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiSurfaceKind {
    Desktop,
    Phone,
    Tablet,
}

impl UiSurfaceKind {
    pub fn word(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Phone => "phone",
            Self::Tablet => "tablet",
        }
    }
}

/// Binds the surface to the `ui_surface` subscription with this relay id. The client is the requester's
/// authenticated identity, so no client id is sent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterUiSurfaceRequest {
    pub subscription_request_id: String,
    pub name: String,
    pub kind: UiSurfaceKind,
    pub registrations: Vec<UiActionDeclaration>,
    pub state: Value,
    /// Protocol 1078: resume an existing surface of this client across a link switch, keeping open calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_surface_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateUiStateRequest {
    pub surface_id: String,
    pub revision: u64,
    pub state: Value,
}

/// The client's answer to one `ui_action_requested`: `value` when `ok`, else `code` and `message`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnswerUiActionRequest {
    pub call_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnregisterUiSurfaceRequest {
    pub surface_id: String,
}

/// The agent a pushed call acts for, as the person's pointer shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiActionAgent {
    pub id: String,
    pub name: String,
    pub colour: crate::session::EnvironmentActorColor,
}

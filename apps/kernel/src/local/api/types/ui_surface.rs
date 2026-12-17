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

/// The Room (on this kernel) that a pushed UI call is bound to, sent outside `input` so the
/// screen verifies the target right before executing the action (after pointer glide and ring).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiActionRoomScope {
    pub kernel: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    /// True when the action targets a window (`input.window` or focused window) and the screen
    /// must re-check that window's Room immediately before running it.
    #[serde(default)]
    pub check_window: bool,
    /// True when that window must show this Room (a window showing no Room is refused). False when
    /// a standalone non-Room window is allowed, while another Room's window is still refused.
    #[serde(default)]
    pub room_bound: bool,
}

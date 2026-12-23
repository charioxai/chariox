//! What an App says about the actions agents can use: named groups with plain facts, in the
//! signed manifest. The person switches a group, the device decides from its facts; the App
//! never says when to ask (docs/APPS_V2_CONTRACTS.md §8).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::{display::validate_display_name, UiActionDeclaration, MAX_DISPLAY_NAME_CHARS};
use crate::{manifest::valid_function_name, Declarations, ErrorCode, Limits, PackageError, Result};

/// The backend functions Chariox itself uses to show an App to an agent. They are no actions:
/// what `view_state` and `view_changes` show counts as everything the App's groups can read.
pub const VIEW_TOOLS: [&str; 4] = ["view_account", "view_actions", "view_changes", "view_state"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionDoes {
    /// Nothing is different afterwards.
    Read,
    Change,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionLabel {
    /// Returns messages, health, money, identity papers or where someone has been.
    Private,
    /// Someone else receives or sees it.
    ReachesPeople,
    /// Costs money.
    Spends,
    /// The App cannot undo it.
    Permanent,
    /// Changes accounts, access or secrets.
    Security,
}

impl ActionLabel {
    pub fn word(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::ReachesPeople => "reaches_people",
            Self::Spends => "spends",
            Self::Permanent => "permanent",
            Self::Security => "security",
        }
    }

    fn asks_at_first(self) -> bool {
        matches!(self, Self::Spends | Self::Permanent | Self::Security)
    }
}

/// An App can only suggest something stricter than Chariox's own start value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuggestedStart {
    Ask,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentActionGroup {
    /// Stays the same when the name changes, so the person's switch does too.
    pub id: String,
    /// What a person would call it; the words beside the switch.
    pub name: String,
    pub does: ActionDoes,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub labels: BTreeSet<ActionLabel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<SuggestedStart>,
    /// Input fields that limit a lasting permission, for example to one account.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub per: Vec<String>,
    pub actions: Vec<String>,
}

impl AgentActionGroup {
    /// The one group of a v1 package, which cannot say what its actions do: the person still
    /// gets a switch for it, and Off holds for the whole App.
    pub(crate) fn undeclared<'a>(tools: impl Iterator<Item = &'a str>) -> Vec<Self> {
        let actions: Vec<String> = tools.map(str::to_owned).collect();
        if actions.is_empty() {
            return Vec::new();
        }
        vec![Self {
            id: "everything".into(),
            name: "Everything this App does".into(),
            does: ActionDoes::Change,
            labels: BTreeSet::new(),
            start: None,
            per: Vec::new(),
            actions,
        }]
    }

    pub fn asks_at_first(&self) -> bool {
        self.start.is_some() || self.labels.iter().any(|label| label.asks_at_first())
    }
}

/// The group an action belongs to; every action of a verified package has exactly one.
pub fn group_of<'a>(groups: &'a [AgentActionGroup], action: &str) -> Option<&'a AgentActionGroup> {
    groups
        .iter()
        .find(|group| group.actions.iter().any(|name| name == action))
}

fn invalid(message: impl Into<String>) -> PackageError {
    PackageError::new(ErrorCode::InvalidManifest, message)
}

pub(super) fn validate_groups(groups: &[AgentActionGroup], limits: &Limits) -> Result<()> {
    if groups.len() > limits.max_declarations {
        return Err(invalid("too many agentActions groups"));
    }
    let mut seen = BTreeSet::new();
    for (index, group) in groups.iter().enumerate() {
        let id = &group.id;
        if !valid_function_name(id) || groups[..index].iter().any(|other| &other.id == id) {
            return Err(invalid(format!(
                "agentActions: `{id}` must be a distinct lowercase id"
            )));
        }
        validate_display_name(&group.name).map_err(|_| {
            invalid(format!(
                "agentActions `{id}`: name must be 1 to {MAX_DISPLAY_NAME_CHARS} characters, trimmed, without control characters"
            ))
        })?;
        if let (ActionDoes::Read, Some(label)) = (
            group.does,
            group
                .labels
                .iter()
                .find(|label| **label != ActionLabel::Private),
        ) {
            return Err(invalid(format!(
                "agentActions `{id}`: an action with the label `{}` changes something; write \"does\": \"change\"",
                label.word()
            )));
        }
        if group.actions.is_empty() {
            return Err(invalid(format!("agentActions `{id}` lists no action")));
        }
        for action in &group.actions {
            if !seen.insert(action.as_str()) {
                return Err(invalid(format!(
                    "agentActions: `{action}` stands more than once; put it into one group"
                )));
            }
        }
    }
    Ok(())
}

/// Every action an agent can use stands in a group, and every group names real actions.
pub(super) fn check_groups(
    groups: &[AgentActionGroup],
    declarations: &Declarations,
    ui_actions: &[UiActionDeclaration],
) -> Result<()> {
    let previews: BTreeSet<_> = ui_actions
        .iter()
        .filter_map(|action| action.confirmation_view.as_deref())
        .collect();
    for preview in &previews {
        if !declarations.tools.iter().any(|tool| tool.name == *preview) {
            return Err(invalid(format!(
                "confirmationView `{preview}` is no function of the App's tools"
            )));
        }
    }
    let schemas: Vec<_> = declarations
        .tools
        .iter()
        .map(|tool| (tool.name.as_str(), &tool.input_schema))
        .filter(|(name, _)| !VIEW_TOOLS.contains(name) && !previews.contains(name))
        .chain(
            ui_actions
                .iter()
                .map(|action| (action.name.as_str(), &action.input_schema)),
        )
        .collect();
    let forgotten: BTreeSet<_> = schemas
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| group_of(groups, name).is_none())
        .collect();
    if !forgotten.is_empty() {
        return Err(invalid(format!(
            "agentActions: put these actions into a group and say what they do: {}",
            forgotten.into_iter().collect::<Vec<_>>().join(", ")
        )));
    }
    for group in groups {
        for action in &group.actions {
            if VIEW_TOOLS.contains(&action.as_str()) || previews.contains(action.as_str()) {
                return Err(invalid(format!(
                    "agentActions `{}`: remove `{action}`, only Chariox uses it",
                    group.id
                )));
            }
            if !schemas.iter().any(|(name, _)| name == action) {
                return Err(invalid(format!(
                    "agentActions `{}`: the App has no action `{action}`",
                    group.id
                )));
            }
        }
        for (index, field) in group.per.iter().enumerate() {
            let is_text_input = schemas.iter().any(|(name, schema)| {
                group.actions.iter().any(|action| action == name)
                    && schema["properties"][field]["type"] == "string"
            });
            if !is_text_input || group.per[..index].contains(field) {
                return Err(invalid(format!(
                    "agentActions `{}`: per names `{field}`, which is no text input of its actions or stands twice",
                    group.id
                )));
            }
        }
    }
    Ok(())
}

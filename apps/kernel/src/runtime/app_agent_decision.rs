// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Whether an agent's call of an App's action runs, asks the person or is off. One function for
//! every agent and every way to call: by the function's name, through the App's window, in a
//! batch. It reads only the signed groups and the person's rules, never the App.
use crate::durable_state::app_agent_rules::{AgentRules, AgentSwitch, ExceptionScope};
use chariox_app_package::v2::{
    group_of, ActionDoes, AgentActionGroup, UiActionDeclaration, VIEW_TOOLS,
};
use serde_json::Value;
use std::collections::BTreeSet;

/// What the active release says about its actions.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct AppFacts {
    pub(crate) publisher_id: String,
    pub(crate) app_id: String,
    pub(crate) app_name: String,
    pub(crate) groups: Vec<AgentActionGroup>,
    pub(crate) declared: Vec<UiActionDeclaration>,
    /// Functions of a group that do not take one of its `per` fields: (function, field).
    pub(crate) without_field: BTreeSet<(String, String)>,
    /// The App signed a way to reach something outside this machine.
    pub(crate) leaves_the_machine: bool,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Decision<'a> {
    Run(Because),
    Ask(&'a AgentActionGroup),
    Off(&'a AgentActionGroup),
}

#[derive(Debug, PartialEq)]
pub(crate) enum Because {
    /// It starts allowed and the person left it there.
    StartsAllowed,
    /// The person's switch.
    Allowed,
    /// The person's exception for this agent, by its id.
    Exception(String),
}

impl AppFacts {
    pub(crate) fn of(catalog: &chariox_app_runtime::app_catalog::AppCatalog) -> Self {
        let functions = catalog
            .tools()
            .map(|tool| (tool.local_name.as_str(), &tool.input_schema));
        Self {
            publisher_id: catalog.publisher_id().to_owned(),
            app_id: catalog.app_id().to_owned(),
            app_name: catalog.app_name().to_owned(),
            groups: catalog.agent_actions().to_vec(),
            declared: catalog.ui_actions().to_vec(),
            without_field: without_field(catalog.agent_actions(), functions),
            leaves_the_machine: catalog.leaves_the_machine(),
        }
    }

    /// Whether `action` takes `field` in its input, by every schema a call of it is checked with.
    pub(crate) fn takes(&self, action: &str, field: &str) -> bool {
        !VIEW_TOOLS.contains(&action)
            && !self
                .without_field
                .contains(&(action.to_owned(), field.to_owned()))
            && self
                .declared
                .iter()
                .filter(|declared| declared.name == action)
                .all(|declared| has_field(&declared.input_schema, field))
    }

    /// The backend function that shows a call of `action` to the person.
    pub(crate) fn preview_of(&self, action: &str) -> Option<&str> {
        self.declared
            .iter()
            .find(|declared| declared.name == action)
            .and_then(|declared| declared.confirmation_view.as_deref())
    }

    /// What a device needs to know about `action` (row 1409: does it wait on the locked phone).
    pub(crate) fn waits_while_locked(&self, action: &str) -> bool {
        super::action_facts::app_action_waits_while_locked(
            &self.publisher_id,
            &self.app_id,
            &self.groups,
            self.leaves_the_machine,
            action,
        )
    }

    pub(crate) fn decide(
        &self,
        rules: &AgentRules,
        agent_id: &str,
        action: &str,
        input: &Value,
    ) -> Decision<'_> {
        if let Some(group) = group_of(&self.groups, action) {
            return decide_group(group, rules, agent_id, input);
        }
        if VIEW_TOOLS.contains(&action) {
            return self.decide_overview(rules, agent_id, input);
        }
        // A preview answers what a call would do; it is off with the action it belongs to.
        let previewed = self
            .declared
            .iter()
            .filter(|declared| declared.confirmation_view.as_deref() == Some(action))
            .find_map(|declared| group_of(&self.groups, &declared.name));
        match previewed {
            Some(group) if rules.switch(group) == AgentSwitch::Off => Decision::Off(group),
            _ => Decision::Run(Because::StartsAllowed),
        }
    }

    /// An App's state and changes show whatever its groups can read, so they follow the
    /// strictest of the reading groups.
    fn decide_overview(&self, rules: &AgentRules, agent_id: &str, input: &Value) -> Decision<'_> {
        let mut strictest = Decision::Run(Because::StartsAllowed);
        for group in &self.groups {
            if group.does != ActionDoes::Read {
                continue;
            }
            match decide_group(group, rules, agent_id, input) {
                off @ Decision::Off(_) => return off,
                ask @ Decision::Ask(_) if matches!(strictest, Decision::Run(_)) => strictest = ask,
                run @ Decision::Run(Because::Exception(_))
                    if matches!(strictest, Decision::Run(_)) =>
                {
                    strictest = run;
                }
                _ => {}
            }
        }
        strictest
    }
}

/// The `per` fields that `functions` (name and input schema) of these groups do not take.
pub(crate) fn without_field<'a>(
    groups: &[AgentActionGroup],
    functions: impl Iterator<Item = (&'a str, &'a Value)>,
) -> BTreeSet<(String, String)> {
    let mut missing = BTreeSet::new();
    for (name, schema) in functions {
        for field in group_of(groups, name)
            .into_iter()
            .flat_map(|group| &group.per)
        {
            if !has_field(schema, field) {
                missing.insert((name.to_owned(), field.clone()));
            }
        }
    }
    missing
}

fn has_field(schema: &Value, field: &str) -> bool {
    schema["properties"].get(field).is_some()
}

/// What an exception made for this call covers: the values of the group's `per` fields. A field
/// the call leaves out counts as left out, so it never covers a call that names something else.
pub(crate) fn scope_of(group: &AgentActionGroup, input: &Value) -> ExceptionScope {
    group
        .per
        .iter()
        .map(|field| {
            (
                field.clone(),
                input.get(field).and_then(Value::as_str).map(str::to_owned),
            )
        })
        .collect()
}

fn decide_group<'a>(
    group: &'a AgentActionGroup,
    rules: &AgentRules,
    agent_id: &str,
    input: &Value,
) -> Decision<'a> {
    match rules.switch(group) {
        AgentSwitch::Off => Decision::Off(group),
        AgentSwitch::Allow if rules.switches.contains_key(&group.id) => {
            Decision::Run(Because::Allowed)
        }
        AgentSwitch::Allow => Decision::Run(Because::StartsAllowed),
        AgentSwitch::Ask => {
            let scope = scope_of(group, input);
            rules
                .exceptions
                .iter()
                .find(|exception| {
                    exception.group == group.id
                        && exception.agent_id == agent_id
                        && exception.scope == scope
                })
                .map_or(Decision::Ask(group), |exception| {
                    Decision::Run(Because::Exception(exception.id.clone()))
                })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable_state::app_agent_rules::AgentException;
    use serde_json::json;

    fn facts() -> AppFacts {
        AppFacts {
            publisher_id: "com.chariox".into(),
            app_id: "com.chariox.mail".into(),
            app_name: "Mail".into(),
            groups: serde_json::from_value(json!([
                {"id": "read", "name": "Read mail", "does": "read", "labels": ["private"], "actions": ["search"]},
                {"id": "rules", "name": "See rules", "does": "read", "actions": ["rules"]},
                {"id": "send", "name": "Send mail", "does": "change", "labels": ["reaches_people"],
                 "per": ["account"], "actions": ["send"]},
                {"id": "pay", "name": "Buy stamps", "does": "change", "labels": ["spends"],
                 "per": ["account"], "actions": ["pay"]}
            ]))
            .unwrap(),
            declared: serde_json::from_value(json!([
                {"name": "send", "description": "Send", "inputSchema": {"type": "object"}, "confirmationView": "send_preview"}
            ]))
            .unwrap(),
            without_field: BTreeSet::new(),
            leaves_the_machine: true,
        }
    }

    fn rules(switches: &[(&str, AgentSwitch)]) -> AgentRules {
        AgentRules {
            switches: switches
                .iter()
                .map(|(group, value)| (group.to_string(), *value))
                .collect(),
            exceptions: vec![AgentException {
                id: "e1".into(),
                group: "send".into(),
                agent_id: "agent-1".into(),
                scope: [("account".to_owned(), Some("work".to_owned()))].into(),
                created_at_ms: 1,
                uses: 0,
                last_used_ms: None,
            }],
        }
    }

    fn said(decision: Decision<'_>) -> String {
        match decision {
            Decision::Run(because) => format!("run {because:?}"),
            Decision::Ask(group) => format!("ask {}", group.id),
            Decision::Off(group) => format!("off {}", group.id),
        }
    }

    #[test]
    fn a_call_follows_its_groups_switch() {
        let facts = facts();
        let decide = |switches: &[(&str, AgentSwitch)], action: &str| {
            said(facts.decide(&rules(switches), "agent-2", action, &json!({})))
        };
        assert_eq!(decide(&[], "search"), "run StartsAllowed");
        assert_eq!(decide(&[], "send"), "run StartsAllowed");
        assert_eq!(decide(&[], "pay"), "ask pay");
        assert_eq!(decide(&[("send", AgentSwitch::Ask)], "send"), "ask send");
        assert_eq!(decide(&[("read", AgentSwitch::Ask)], "search"), "ask read");
        assert_eq!(decide(&[("read", AgentSwitch::Off)], "search"), "off read");
        assert_eq!(
            decide(&[("send", AgentSwitch::Allow)], "send"),
            "run Allowed"
        );
        assert_eq!(
            decide(&[("send", AgentSwitch::Off)], "send_preview"),
            "off send"
        );
        assert_eq!(decide(&[], "send_preview"), "run StartsAllowed");
    }

    #[test]
    fn an_exception_covers_only_its_agent_and_its_account() {
        let facts = facts();
        let decide = |agent: &str, input: Value| {
            said(facts.decide(&rules(&[("send", AgentSwitch::Ask)]), agent, "send", &input))
        };
        let covered = "run Exception(\"e1\")";
        assert_eq!(decide("agent-1", json!({"account": "work"})), covered);
        assert_eq!(decide("agent-1", json!({"account": "home"})), "ask send");
        assert_eq!(
            decide("agent-1", json!({})),
            "ask send",
            "it names no account"
        );
        assert_eq!(decide("agent-2", json!({"account": "work"})), "ask send");
        let off = rules(&[("send", AgentSwitch::Off)]);
        let call = json!({"account": "work"});
        assert_eq!(
            said(facts.decide(&off, "agent-1", "send", &call)),
            "off send"
        );
    }

    #[test]
    fn the_overview_follows_the_strictest_reading_group() {
        let facts = facts();
        let decide = |switches: &[(&str, AgentSwitch)]| {
            said(facts.decide(&rules(switches), "agent-1", "view_state", &json!({})))
        };
        assert_eq!(decide(&[("send", AgentSwitch::Off)]), "run StartsAllowed");
        assert_eq!(decide(&[("rules", AgentSwitch::Ask)]), "ask rules");
        let both = [("read", AgentSwitch::Ask), ("rules", AgentSwitch::Off)];
        assert_eq!(decide(&both), "off rules");
    }

    #[test]
    fn an_app_that_says_nothing_runs() {
        let nothing = AppFacts::default();
        let decision = nothing.decide(&rules(&[]), "agent-1", "anything", &json!({}));
        assert_eq!(decision, Decision::Run(Because::StartsAllowed));
    }

    #[test]
    fn a_field_is_taken_only_where_every_schema_of_the_action_has_it() {
        let mut facts = facts();
        facts.declared = serde_json::from_value(json!([
            {"name": "send", "description": "Send", "inputSchema": {"type": "object", "properties": {"account": {"type": "string"}}}},
            {"name": "unsubscribe", "description": "Leave a list", "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}}}}
        ]))
        .unwrap();
        assert!(facts.takes("send", "account"));
        assert!(!facts.takes("unsubscribe", "account"));
        assert!(!facts.takes("view_state", "account"));
        facts
            .without_field
            .insert(("send".into(), "account".into()));
        assert!(
            !facts.takes("send", "account"),
            "the function itself lacks it"
        );
    }
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 3317: whose words a workflow gives to its agents. What a guest wrote into a node, a schema or a waiting start
//! stays theirs until somebody else writes it anew, so a run that hands it to an agent is that guest's as well.
use super::*;
use crate::session::TurnGuest;
use std::collections::BTreeMap;

/// The words of a Room's workflows and of the starts waiting there, as they were before a request.
#[derive(Debug, Default)]
pub struct WorkflowWords {
    parts: BTreeMap<String, BTreeMap<String, String>>,
    waiting: BTreeMap<String, Option<String>>,
}

impl WorkflowDefinition {
    /// Each part of it that puts words into a turn, by a name of its own.
    fn words(&self) -> BTreeMap<String, String> {
        let nodes = self.nodes().iter().filter_map(|node| {
            let words = node.instructions().filter(|words| !words.is_empty())?;
            Some((format!("node:{}", node.id()), words.to_owned()))
        });
        let schemas = self.schemas().iter().map(|schema| {
            let words = serde_json::json!([schema.alias(), schema.description(), schema.schema()]);
            (format!("schema:{}", schema.id()), words.to_string())
        });
        let gate = self
            .gate()
            .and_then(|gate| serde_json::to_string(gate).ok())
            .map(|words| ("gate".to_owned(), words));
        let prompt = self
            .prompt()
            .map(|words| ("prompt".to_owned(), words.to_owned()));
        nodes.chain(schemas).chain(gate).chain(prompt).collect()
    }

    /// The guest whose words are in it.
    pub fn guest_who_wrote(&self) -> Option<TurnGuest> {
        self.guest_words
            .values()
            .cloned()
            .fold(None, |one, other| TurnGuest::joined(one, Some(other)))
    }
}

impl RuntimeSession {
    pub fn workflow_words(&self) -> WorkflowWords {
        let parts = self.workflows.iter();
        let waiting = self.workflow_queued_prompts.iter();
        WorkflowWords {
            parts: parts
                .map(|workflow| (workflow.id().to_owned(), workflow.words()))
                .collect(),
            waiting: waiting
                .map(|start| (start.id().to_owned(), start.prompt().map(str::to_owned)))
                .collect(),
        }
    }

    pub fn a_guest_wrote_workflow_words(&self) -> bool {
        self.workflows
            .iter()
            .any(|workflow| !workflow.guest_words.is_empty())
            || self
                .workflow_queued_prompts
                .iter()
                .any(|start| start.guest().is_some())
    }

    /// Notes who wrote what is different from `before`: `guest`, or without one somebody of the owner's. Returns
    /// whether a mark changed.
    pub fn note_who_wrote_workflow_words(
        &mut self,
        before: &WorkflowWords,
        guest: Option<&TurnGuest>,
    ) -> bool {
        let mut changed = false;
        let none = BTreeMap::new();
        for workflow in &mut self.workflows {
            let before = before.parts.get(workflow.id()).unwrap_or(&none);
            let mut marks = BTreeMap::new();
            for (part, words) in workflow.words() {
                let wrote = if before.get(&part) == Some(&words) {
                    workflow.guest_words.get(&part)
                } else {
                    guest
                };
                if let Some(wrote) = wrote {
                    marks.insert(part, wrote.clone());
                }
            }
            changed |= marks != workflow.guest_words;
            workflow.guest_words = marks;
        }
        for start in &mut self.workflow_queued_prompts {
            // A start that was not there before names who made it already.
            let known = before.waiting.get(start.id());
            if known.is_some_and(|words| words.as_deref() != start.prompt()) {
                changed |= start.guest() != guest;
                start.set_guest(guest.cloned());
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::WorkflowNodeDefinition;

    #[test]
    fn row_3317_the_words_of_a_guest_stay_theirs_until_somebody_writes_them_anew() {
        let mut room = RuntimeSession::new(
            "room",
            crate::session::ProjectId::new("project").unwrap(),
            None,
            "workspace",
            "worktree",
            "machine",
            "daemon",
        );
        let mut workflow = WorkflowDefinition::new("workflow", None);
        for node in ["one", "two"] {
            let mut node = WorkflowNodeDefinition::new(node, format!("agent-{node}"));
            node.set_instructions(Some("the owner's".into()));
            workflow.add_node(node);
        }
        room.workflows.push(workflow);
        let writes = |room: &mut RuntimeSession, node: &str, words: &str, guest: Option<&str>| {
            let before = room.workflow_words();
            let workflow = room.workflow_mut("workflow").unwrap();
            let node = workflow.node_mut(node).unwrap();
            node.set_instructions(Some(words.into()));
            let guest = guest.map(TurnGuest::named);
            room.note_who_wrote_workflow_words(&before, guest.as_ref());
            room.workflow("workflow").unwrap().guest_who_wrote()
        };
        let ada = Some(TurnGuest::named("ada"));
        assert_eq!(writes(&mut room, "one", "the owner's", Some("ada")), None);
        assert_eq!(writes(&mut room, "one", "a guest's", Some("ada")), ada);
        // What the owner writes elsewhere does not make it theirs; a second guest makes it nobody's.
        assert_eq!(writes(&mut room, "two", "again the owner's", None), ada);
        let both = writes(&mut room, "two", "another guest's", Some("ben"));
        assert_eq!(both, Some(TurnGuest::unnamed()));
        assert!(room.a_guest_wrote_workflow_words());
        // It is kept with the workflow.
        let kept = serde_json::to_value(room.workflow("workflow").unwrap()).unwrap();
        let kept: WorkflowDefinition = serde_json::from_value(kept).unwrap();
        assert_eq!(kept.guest_who_wrote(), Some(TurnGuest::unnamed()));
        assert_eq!(writes(&mut room, "two", "the owner's", None), ada);
        assert_eq!(writes(&mut room, "one", "the owner's too", None), None);
        assert!(!room.a_guest_wrote_workflow_words());
    }
}

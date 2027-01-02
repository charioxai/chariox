//! The App tool calls a person approved. An agent's call acts with the
//! person's authority over routing only while its operation is listed here,
//! for exactly the tool call the person approved and no longer.

use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

#[derive(Clone, Default)]
pub struct ApprovedOperations {
    approvals: Arc<Mutex<HashSet<String>>>,
    recipients: Arc<Mutex<HashMap<String, Recipient>>>,
}

#[derive(PartialEq, Eq)]
enum Recipient {
    Agent(String),
    Workflow(String, String, Option<String>),
}

impl Recipient {
    fn parse(target: &Value) -> Option<Self> {
        let field = |key: &str| {
            target
                .get(key)?
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        match target.get("kind")?.as_str()? {
            "agent" | "room" => Some(Self::Agent(field("agentId")?)),
            "workflow" => Some(Self::Workflow(
                field("sessionId")?,
                field("publicationRef")?,
                match target.get("queueRef") {
                    None | Some(Value::Null) => None,
                    Some(_) => Some(field("queueRef")?),
                },
            )),
            _ => None,
        }
    }
}

/// A named notification never conveys approval to other brokers, even during the same call.
pub struct RecipientCall(ApprovedOperations, String);

impl Drop for RecipientCall {
    fn drop(&mut self) {
        self.0
            .recipients
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.1);
    }
}

pub(crate) fn schedules_for_others(action: &str) -> bool {
    matches!(
        action,
        "create_subscription_for_others" | "update_subscription_for_others"
    )
}

impl ApprovedOperations {
    pub fn recipient(&self, operation: &str, action: &str, input: &Value) -> Option<RecipientCall> {
        if !schedules_for_others(action) {
            return None;
        }
        let recipient = Recipient::parse(input.get("target")?)?;
        self.recipients
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(operation.into(), recipient);
        Some(RecipientCall(self.clone(), operation.into()))
    }

    pub(crate) fn names(&self, operation: &str, target: &Value) -> bool {
        Recipient::parse(target).is_some_and(|recipient| {
            self.recipients
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(operation)
                == Some(&recipient)
        })
    }
}

/// Approval of one operation; it ends when the call does.
pub struct Approval {
    operations: ApprovedOperations,
    operation_id: String,
}

impl ApprovedOperations {
    pub fn approve(&self, operation_id: &str) -> Approval {
        self.approvals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(operation_id.to_owned());
        Approval {
            operations: self.clone(),
            operation_id: operation_id.to_owned(),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn len(&self) -> usize {
        self.approvals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn is_empty(&self) -> bool {
        self.approvals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    }

    pub fn covers(&self, operation_id: &str) -> bool {
        self.approvals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(operation_id)
    }
}

impl Drop for Approval {
    fn drop(&mut self) {
        self.operations
            .approvals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.operation_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_approval_covers_its_operation_until_the_call_ends() {
        let operations = ApprovedOperations::default();
        assert!(!operations.covers("op-1"));
        let approval = operations.approve("op-1");
        assert!(operations.covers("op-1"));
        assert!(!operations.covers("op-2"));
        drop(approval);
        assert!(!operations.covers("op-1"));
    }
}

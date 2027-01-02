//! A delivery consumed inside another provider turn points to that turn's durable receipt.
use super::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::provider::AnsweredTurnReceipt;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const ANSWER_TURN_EVENT: &str = "session.prompt.answer_turn";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerTurnRecord {
    pub turn: AnsweredTurnReceipt,
    pub consumed_calls: BTreeSet<String>,
}

impl DurableKernelStateStore {
    pub fn record_provider_background_notifications(
        &self,
        run: &str,
        prompt: &str,
        notifications: &[crate::provider::ProviderBackgroundNotification],
    ) -> Result<(), DaemonError> {
        if notifications.is_empty() {
            return Ok(());
        }
        let mut recorded = self.provider_background_notifications(run, prompt)?;
        let previous_len = recorded.len();
        for notification in notifications {
            if !recorded.contains(notification) {
                recorded.push(notification.clone());
            }
        }
        if recorded.len() != previous_len {
            self.append_event(
                "provider.prompt.background_notifications",
                Some(format!("{run}/{prompt}")),
                serde_json::json!(recorded),
            )?;
        }
        Ok(())
    }

    pub fn provider_background_notifications(
        &self,
        run: &str,
        prompt: &str,
    ) -> Result<Vec<crate::provider::ProviderBackgroundNotification>, DaemonError> {
        self.load_subject_events_by_kind(
            &format!("{run}/{prompt}"),
            "provider.prompt.background_notifications",
            1,
        )?
        .pop()
        .map(|event| {
            serde_json::from_value(event.payload).map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.background_notifications",
                message: format!("The consumed background notifications are invalid: {error}"),
            })
        })
        .transpose()
        .map(Option::unwrap_or_default)
    }

    pub fn record_provider_claimed_steers(
        &self,
        run: &str,
        prompt: &str,
        claimed_steer_prompt_ids: &[String],
    ) -> Result<(), DaemonError> {
        if claimed_steer_prompt_ids.is_empty() {
            return Ok(());
        }
        let mut recorded = self.provider_claimed_steers(run, prompt)?;
        let previous_len = recorded.len();
        for prompt_id in claimed_steer_prompt_ids {
            if !prompt_id.is_empty() && !recorded.iter().any(|existing| existing == prompt_id) {
                recorded.push(prompt_id.clone());
            }
        }
        if recorded.len() != previous_len {
            self.append_event(
                "provider.prompt.claimed_steers",
                Some(format!("{run}/{prompt}")),
                serde_json::json!(recorded),
            )?;
        }
        Ok(())
    }

    pub fn provider_claimed_steers(
        &self,
        run: &str,
        prompt: &str,
    ) -> Result<Vec<String>, DaemonError> {
        self.load_subject_events_by_kind(
            &format!("{run}/{prompt}"),
            "provider.prompt.claimed_steers",
            1,
        )?
        .pop()
        .map(|event| {
            serde_json::from_value(event.payload).map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.claimed_steers",
                message: format!("The claimed steer prompt IDs are invalid: {error}"),
            })
        })
        .transpose()
        .map(Option::unwrap_or_default)
    }

    pub fn record_answer_turn(
        &self,
        task_id: &str,
        answer: &AnsweredTurnReceipt,
        consumed_call: &str,
    ) -> Result<(), DaemonError> {
        let previous = self.answer_turn(task_id)?;
        let mut record = AnswerTurnRecord {
            turn: answer.clone(),
            consumed_calls: previous
                .as_ref()
                .map(|record| record.consumed_calls.clone())
                .unwrap_or_default(),
        };
        record.consumed_calls.insert(consumed_call.to_string());
        if previous.as_ref() == Some(&record) {
            return Ok(());
        }
        self.append_event(
            ANSWER_TURN_EVENT,
            Some(task_id.to_string()),
            serde_json::json!(record),
        )?;
        Ok(())
    }

    pub fn answer_turn(&self, task_id: &str) -> Result<Option<AnswerTurnRecord>, DaemonError> {
        self.load_subject_events_by_kind(task_id, ANSWER_TURN_EVENT, 1)?
            .pop()
            .map(|event| {
                serde_json::from_value(event.payload).map_err(|error| DaemonError::LocalTransport {
                    operation: "durable_state.answer_turn",
                    message: format!("The answering turn receipt is invalid: {error}"),
                })
            })
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_background_notifications_survive_reopen_and_repeated_delivery() {
        let directory = crate::test_support::TestTempDir::new("provider-background-notifications");
        let path = directory.join("state.db");
        let notification = crate::provider::ProviderBackgroundNotification {
            tool_use_id: Some("background-call".into()),
            task_id: Some("native-task".into()),
        };
        {
            let store = DurableKernelStateStore::open(path.clone()).unwrap();
            store
                .record_provider_background_notifications(
                    "worker-run",
                    "worker-q",
                    std::slice::from_ref(&notification),
                )
                .unwrap();
            store
                .record_provider_background_notifications(
                    "worker-run",
                    "worker-q",
                    std::slice::from_ref(&notification),
                )
                .unwrap();
            assert_eq!(
                store
                    .load_subject_events_by_kind(
                        "worker-run/worker-q",
                        "provider.prompt.background_notifications",
                        10
                    )
                    .unwrap()
                    .len(),
                1
            );
        }
        let store = DurableKernelStateStore::open(path).unwrap();
        assert_eq!(
            store
                .provider_background_notifications("worker-run", "worker-q")
                .unwrap(),
            vec![notification]
        );
        assert!(store
            .provider_background_notifications("worker-run", "different-q")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn answer_turn_receipt_survives_reopen_and_repeated_delivery() {
        let directory = crate::test_support::TestTempDir::new("answer-turn-receipt");
        let path = directory.join("state.db");
        let first = AnsweredTurnReceipt {
            session_id: "room".into(),
            agent_id: "child".into(),
            prompt_id: "q1".into(),
            task_id: "task-q1".into(),
        };
        let last = AnsweredTurnReceipt {
            prompt_id: "q2".into(),
            task_id: "task-q2".into(),
            ..first.clone()
        };
        {
            let store = DurableKernelStateStore::open(path.clone()).unwrap();
            store
                .record_answer_turn("held-h", &first, "background-1")
                .unwrap();
            store
                .record_answer_turn("held-h", &last, "background-2")
                .unwrap();
            store
                .record_answer_turn("held-h", &last, "background-2")
                .unwrap();
            assert_eq!(
                store
                    .load_subject_events_by_kind("held-h", ANSWER_TURN_EVENT, 10)
                    .unwrap()
                    .len(),
                2
            );
        }
        let reopened = DurableKernelStateStore::open(path).unwrap();
        let receipt = reopened.answer_turn("held-h").unwrap().unwrap();
        assert_eq!(receipt.turn, last);
        assert_eq!(
            receipt.consumed_calls,
            BTreeSet::from(["background-1".into(), "background-2".into()])
        );
        assert!(reopened.answer_turn("unrelated").unwrap().is_none());
    }
}

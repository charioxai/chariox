//! MP-08 / MP-09 / MP-10 / MP-11: a message sent into a running turn on another machine is held
//! while nobody knows whether it arrived. The hold ends with the turn it was sent into.
use crate::error::DaemonError;
use std::future::Future;
use std::time::Duration;
use tokio::time::Instant;

/// How long the other machine may still answer once the turn is over. After that the message
/// counts as maybe sent.
pub(super) const ANSWER_LIMIT_AFTER_TURN: Duration = Duration::from_secs(10);

const FIRST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);
/// The pause between questions once the turn is over.
const PAUSE_AFTER_TURN: Duration = Duration::from_millis(500);
/// How soon the end of the turn is seen. Each look reads memory only.
const TURN_LOOK: Duration = Duration::from_millis(200);

/// Asks for the exact receipt of a held message with `ask` until it settles, `Ok(true)`. Returns
/// `false` when the turn is over and no exact answer came within the limit. A question that is
/// dropped half way is safe: the other machine keys its answer by the message.
pub(super) async fn ask_until_settled<Ask, Asked>(
    what: &'static str,
    ids: serde_json::Value,
    turn_runs: impl Fn() -> bool,
    ask: Ask,
) -> bool
where
    Ask: Fn() -> Asked,
    Asked: Future<Output = Result<bool, DaemonError>>,
{
    let turn_end = async {
        while turn_runs() {
            tokio::time::sleep(TURN_LOOK).await;
        }
    };
    let mut log = HoldLog::new(what, ids);
    let settled_in_turn = async {
        let mut pause = FIRST_PAUSE;
        loop {
            match ask().await {
                Ok(true) => return,
                outcome => log.held(outcome.err()),
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(LONGEST_PAUSE);
        }
    };
    tokio::select! {
        biased;
        () = turn_end => {}
        () = settled_in_turn => return true,
    }
    let over = Instant::now();
    let answered = tokio::time::timeout(ANSWER_LIMIT_AFTER_TURN, async {
        loop {
            match ask().await {
                Ok(true) => return,
                outcome => log.held(outcome.err()),
            }
            tokio::time::sleep(PAUSE_AFTER_TURN).await;
        }
    })
    .await
    .is_ok();
    log.ended(answered, over.elapsed());
    answered
}

/// One line for each new reason, not one for each question.
struct HoldLog {
    what: &'static str,
    ids: serde_json::Value,
    last: Option<String>,
}

impl HoldLog {
    fn new(what: &'static str, ids: serde_json::Value) -> Self {
        Self {
            what,
            ids,
            last: None,
        }
    }

    fn held(&mut self, error: Option<DaemonError>) {
        let reason = error.map_or_else(
            || "the other machine is still delivering it".to_string(),
            |error| crate::secret_redaction::redact_secrets(&error.to_string()).into_owned(),
        );
        if self.last.as_ref() == Some(&reason) {
            return;
        }
        crate::logging::warn_with_fields(
            "daemon.held_remote_steer",
            "a message stays held until the other machine says what became of it",
            serde_json::json!({"what": self.what, "ids": self.ids, "reason": reason}),
        );
        self.last = Some(reason);
    }

    fn ended(&self, answered: bool, after_turn: Duration) {
        crate::logging::info_with_fields(
            "daemon.held_remote_steer",
            "the hold of a message ended with its turn",
            serde_json::json!({
                "what": self.what,
                "ids": self.ids,
                "exact_answer": answered,
                "after_turn_ms": u64::try_from(after_turn.as_millis()).unwrap_or(u64::MAX),
            }),
        );
    }
}

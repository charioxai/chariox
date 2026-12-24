//! Row 818: a turn the kernel stopped ends there. The prompt written next into the restarted
//! process runs until Claude's own result, even when it is written before the stop is drained.
pub use super::super::stopped_turn_fixture::{holds_running_bash, turn_after_a_stopped_one};
use super::*;

#[test]
fn a_prompt_written_after_a_stopped_turn_is_not_ended_by_that_stop() {
    let (_worktree, batches) = turn_after_a_stopped_one("claude-stop-then-long-command");
    assert!(
        batches.iter().all(|batch| !batch.prompt_completed),
        "the stop of the turn before ended the new one: {:?}",
        batches
            .iter()
            .map(|batch| batch.prompt_completed)
            .collect::<Vec<_>>()
    );
}

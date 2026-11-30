//! Row 818: a turn the kernel stopped ends there. The prompt written next into the restarted
//! process runs until Claude's own result, even when it is written before the stop is drained.
use super::*;
use crate::provider::claude_runtime::{abort_claude_turn, drain_claude_events};
use std::time::{Duration, Instant};

/// A Claude that answers its first input with `init`, and the prompt "run the long test" with
/// a foreground Bash call that has not ended.
const FIXTURE: &str = r#"
session_id=''; previous=''
for arg in "$@"; do
  case "$previous" in --session-id|--resume) session_id="$arg" ;; esac
  previous="$arg"
done
started=false
while IFS= read -r line; do
  if [ "$started" = false ]; then
    printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$session_id"
    started=true
  fi
  case "$line" in
    *'run the long test'*)
      printf '%s\n' '{"type":"assistant","message":{"id":"msg-long","role":"assistant","content":[{"type":"tool_use","id":"toolu_long","name":"Bash","input":{"command":"until [ -e done ]; do sleep 30; done"}}]}}' ;;
  esac
done
"#;

fn holds_running_bash(batch: &ProviderPromptSignalBatch) -> bool {
    batch.chunks.iter().any(|chunk| {
        chunk.kind == TerminalOutputKind::ProviderTool
            && serde_json::from_slice::<serde_json::Value>(&chunk.bytes)
                .is_ok_and(|row| row["tool"] == "Bash" && row["status"] == "running")
    })
}

/// What Claude's stream gives the kernel for a prompt written right after the kernel stopped
/// the turn before it, up to the batch that starts the new turn's Bash call.
pub(crate) fn turn_after_a_stopped_one(
    label: &str,
) -> (
    crate::test_support::TestWorktree,
    Vec<ProviderPromptSignalBatch>,
) {
    let worktree = crate::test_support::TestWorktree::new(label);
    let run = RuntimeProviderRun::new(
        &format!("provider-run-{label}"),
        &LaunchProviderRequest::new("room", "claude", "claude", "default", "sonnet"),
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "claude-fixture".to_string(),
            pty_target: None,
            pty_program: Some("/bin/sh".to_string()),
            pty_args: vec!["-c".to_string(), FIXTURE.to_string(), "fixture".to_string()],
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: Some(worktree.path().to_path_buf()),
            structured_endpoint: None,
        },
    );
    let mut binding = initialize_claude_runtime(&run).unwrap();
    let envelope = |text: &str| {
        crate::prompt_assembly::PromptEnvelope::new(
            text,
            "",
            Vec::new(),
            crate::prompt_assembly::PromptManifest::current(),
        )
    };
    submit_claude_prompt(&run, &mut binding.state, &envelope("start")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while binding.state.session_id().is_none() {
        drain_claude_events(&run, &mut binding.state).unwrap();
        assert!(Instant::now() < deadline, "the fixture names its session");
        std::thread::sleep(Duration::from_millis(5));
    }
    abort_claude_turn(&run, &mut binding.state).unwrap();
    // The kernel settled the stopped turn itself and writes the next prompt at once.
    submit_claude_prompt(&run, &mut binding.state, &envelope("run the long test")).unwrap();
    let mut batches = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !batches.iter().any(holds_running_bash) {
        batches.push(drain_claude_events(&run, &mut binding.state).unwrap());
        assert!(
            Instant::now() < deadline,
            "the fixture starts its Bash call"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(binding);
    (worktree, batches)
}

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

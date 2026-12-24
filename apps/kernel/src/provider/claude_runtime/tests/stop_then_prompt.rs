//! MP-08 / MP-10 / MP-11: the person's Stop, then their next prompt. The kernel settles the stopped turn from its
//! drained output and then sends the next prompt; that prompt's turn must not be reported finished on its first drain.
use super::*;
use crate::provider::{AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult};

#[test]
fn the_prompt_after_a_stop_is_not_settled_by_the_stopped_turn() {
    stop_then_prompt(false);
}

/// The Stop met a turn that a hot reload handed over and that no prompt had continued yet.
#[test]
fn the_prompt_after_a_stop_does_not_continue_a_handed_over_turn() {
    stop_then_prompt(true);
}

fn stop_then_prompt(handed_over: bool) {
    let worktree = crate::test_support::TestWorktree::new("claude-stop-then-prompt");
    let run = RuntimeProviderRun::new(
        "stop-then-prompt-run",
        &LaunchProviderRequest::new("room", "claude", "claude", "default", "sonnet"),
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "claude-stop-then-prompt".into(),
            pty_target: None,
            pty_program: Some("/bin/sh".into()),
            // Reads every prompt and answers none: each turn runs until it is stopped.
            pty_args: vec!["-c".into(), "exec cat >/dev/null".into(), "fixture".into()],
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(worktree.path().into()),
            structured_endpoint: None,
        },
    );
    let prompt = |text: &str| {
        crate::prompt_assembly::PromptEnvelope::new(
            text,
            "",
            Vec::new(),
            crate::prompt_assembly::PromptManifest::current(),
        )
    };
    let mut binding = initialize_claude_runtime(&run).unwrap();
    submit_claude_prompt(
        &run,
        &mut binding.state,
        &prompt("open the Vault and Files"),
    )
    .unwrap();

    if handed_over {
        binding.state.adopted_turn = Some(super::handover::AdoptedTurn {
            turn_id: binding.state.active_turn_id.take(),
            prompt_message: binding.state.active_prompt_message.take(),
            start: binding.state.turn_watchdog.start_state(Instant::now(), 0),
        });
    }

    // The Stop: the turn is interrupted, the process restarted, and the kernel settles the stopped turn from the
    // output the interrupt drained.
    abort_claude_turn(&run, &mut binding.state).unwrap();
    drain_claude_events(&run, &mut binding.state).unwrap();
    assert!(binding.state.adopted_turn.is_none());

    // The run stays idle (the kernel does not poll it) until the person's next prompt is written.
    submit_claude_prompt(&run, &mut binding.state, &prompt("open the terminal")).unwrap();
    let first = drain_claude_events(&run, &mut binding.state).unwrap();
    assert!(
        !first.prompt_completed,
        "the new turn has not run yet; nothing may finish it"
    );
    assert!(binding.state.active_turn_id.is_some());
    binding.state.child.stop();
}

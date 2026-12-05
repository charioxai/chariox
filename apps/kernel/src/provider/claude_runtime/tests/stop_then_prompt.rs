//! MP-08 / MP-10 / MP-11: the person's Stop, then their next prompt. The kernel settles the stopped turn from its
//! drained output and then sends the next prompt; that prompt's turn must not be reported finished on its first drain.
use super::*;
use crate::provider::{AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult};

#[test]
fn the_prompt_after_a_stop_is_not_settled_by_the_stopped_turn() {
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

    // The Stop: the turn is interrupted, the process restarted, and the kernel settles the stopped turn from the
    // output the interrupt drained.
    abort_claude_turn(&run, &mut binding.state).unwrap();
    drain_claude_events(&run, &mut binding.state).unwrap();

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

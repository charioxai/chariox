use super::*;
use crate::slice::hosted_worker_test_support::*;

fn assert_prompt_context(machine: &str, worker: &str, slice: Option<&str>, expected: bool) {
    let environment = Environment::new(machine, worker, slice);
    let registry = PromptTemplateRegistry::new(environment.root.join("prompts"));
    registry.materialize_bundled_defaults().unwrap();
    let envelope = PromptAssemblyService::new(registry)
        .assemble_provider_turn(
            &provider_run("session", "agent"),
            "ordinary prompt",
            None,
            Vec::new(),
            PromptAssemblyMode::NormalProviderTurn,
        )
        .unwrap();
    assert_eq!(
        envelope
            .manifest
            .entries
            .iter()
            .any(|entry| entry.template_id == "runtime/slice"),
        expected
    );
}

#[test]
fn hosted_slice_context_prompt_trusts_only_a_canonical_worker_on_its_machine() {
    crate::test_support::isolated_env_test!();
    {
        // Hosted slice context prompt uses canonical worker and parent machine without room.
        assert_prompt_context(MACHINE, &canonical_worker(0), Some(SLICE), true);
    }
    {
        // Hosted slice context prompt preserves private synthetic machine.
        assert_prompt_context("slice:private", "private-worker", None, true);
    }
    {
        // Hosted slice context prompt does not trust friendly alias on ordinary machine.
        assert_prompt_context(MACHINE, "ordinary-worker", Some(SLICE), false);
    }
    {
        // Hosted slice context prompt rejects canonical worker bound to other machine.
        assert_prompt_context("machine-other", &canonical_worker(0), Some(SLICE), false);
    }
}

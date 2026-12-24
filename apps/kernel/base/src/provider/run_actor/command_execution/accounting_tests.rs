pub use super::accounting_fixture::{batches_and_runs, codex_accounting_runs_for_test};
use super::*;

fn batches(resume: bool, reported: &str, selections: &[&str]) -> Vec<ProviderPromptSignalBatch> {
    batches_and_runs(resume, reported, selections).0
}

#[test]
fn codex_batch_accounts_with_the_thread_start_reported_model() {
    let batch = batches(false, "gpt-6.1-sol", &["default"]).remove(0);
    assert_eq!(batch.accounting_model.as_deref(), Some("gpt-6.1-sol"));
    assert_eq!(batch.resolved_model, None);
    assert_eq!(batch.resolved_model_source, None);
    let usage = batch.resolved_usage.unwrap().turn_accounting.unwrap();
    assert_eq!(usage.input, Some(30));
    assert_eq!(usage.output, Some(7));
}

#[test]
fn codex_batch_accounts_with_the_thread_resume_reported_model() {
    let batch = batches(true, "gpt-6.1-sol", &["codex/gpt-6.1-sol"]).remove(0);
    assert_eq!(batch.accounting_model.as_deref(), Some("gpt-6.1-sol"));
    assert_eq!(
        batch.resolved_usage.unwrap().accounting.unwrap().input,
        Some(30)
    );
    assert_eq!(batch.resolved_usage.unwrap().turn_accounting, None);
}

#[test]
fn codex_batch_keeps_an_unreported_model_unavailable() {
    let batch = batches(false, "", &["gpt-6.1-sol"]).remove(0);
    assert_eq!(batch.resolved_model, None);
    assert_eq!(batch.accounting_model, None);
    assert_eq!(batch.resolved_model_source, None);
    assert_eq!(
        batch.resolved_usage.unwrap().accounting.unwrap().input,
        Some(30)
    );
}

#[test]
fn codex_batch_does_not_reuse_confirmation_after_a_different_turn_selection() {
    let values = batches(
        false,
        "gpt-6.1-sol",
        &["default", "gpt-6.1-sol", "gpt-other", "default"],
    );
    assert_eq!(values[0].accounting_model.as_deref(), Some("gpt-6.1-sol"));
    assert_eq!(values[1].accounting_model.as_deref(), Some("gpt-6.1-sol"));
    assert_eq!(values[2].accounting_model, None);
    assert_eq!(values[3].accounting_model, None);
    assert!(values.iter().all(|batch| batch.resolved_usage.is_some()));
}

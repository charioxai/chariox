//! Interactions stored by kernels before Landing 16 carry no `surface`. Their shapes below come
//! from a Landing 15 kernel's state (ids, keys and kinds kept; the text replaced).
use super::*;
use crate::session::RuntimeSession;

fn decode(record: &str) -> RuntimeInteraction {
    serde_json::from_str(record).expect("a main-era interaction decodes")
}

#[test]
fn a_pending_question_card_stays_a_question_card() {
    let pending = decode(
        r#"{"agent_id":"agent-e1a30d332aa301ea5bd040f0ae72a1e3","asking_task_id":"prompt-1793702164603","choices":[{"id":"missing","label":"No scrollbar","reply":"missing","style":"primary"},{"id":"double","label":"Two scrollbars","reply":"double","style":"secondary"}],"custom_choice":{"id":"other","label":"Other (type it)","placeholder":"exact symptom"},"id":"interaction-da0281b50288c9f7a4d0d0878c5285ac","kind":"choice","level":"info","message":"Which symptom did you mean?","requested_at_ms":1793702170000,"timeout_sec":1800,"title":"Which scrollbar problem?"}"#,
    );
    assert_eq!(pending.card_type(), "Question");
    assert!(!pending.is_pane_status() && !pending.is_hidden());
}

#[test]
fn a_resolved_question_and_a_browser_region_get_their_card_types() {
    // Its wake had exited ("Question timed_out"); the record has no reply box.
    let resolved = decode(
        r#"{"agent_id":"agent-158a93f11d00e11a30c55b0cf0628b9e","asking_task_id":"prompt-1793702164461","choices":[{"id":"ok","label":"Fine","reply":"confirmed","style":"primary"},{"id":"renumber","label":"Use another","reply":"renumber","style":"secondary"}],"default_on_timeout":"ok","id":"interaction-cd6dc20bbdf717ee0a813c879338b5b1","kind":"choice","level":"info","message":"Is that pair yours to assign?","requested_at_ms":1793707892903,"timeout_sec":300,"title":"protocol pair"}"#,
    );
    assert_eq!(resolved.card_type(), "Question");
    let region = decode(
        r#"{"agent_id":"agent-d933bef91204921f3758552807de2606","asking_task_id":"spawn-prompt-agent-d933bef91204921f3758552807de2606","choices":[{"id":"cancel","label":"Cancel","reply":"Cancel"},{"id":"done","label":"Done","reply":"done","style":"primary"}],"id":"interaction-db12e1f9b0d030bd029a33afbef172a0","kind":"choice","level":"info","message":"Complete the challenge in this card.","requested_at_ms":1795791454364,"timeout_sec":1800,"title":"Complete the challenge","view":{"browser_region":{"document_id":"BAD114675D6610D6A0F0560A912044B3","generation":13,"origin":"https://example.com","rect":{"height":597,"width":552,"x":49,"y":0},"ref":"frame:1:backend:1","tab_id":"host-tab-1","viewport_height":1324,"viewport_width":1280}}}"#,
    );
    assert_eq!(region.card_type(), "popup_browser_region");
}

const BLOCKED_TASK: &str = r#"{"choices":[{"id":"cancel","label":"Cancel","reply":"cancel"},{"id":"resume","label":"Resume","reply":"resume"}],"id":"task-blocked-prompt-1793702164750-25","kernel_operation_id":"task-blocked-prompt-1793702164750-25","kind":"permission","level":"warning","message":"Three consecutive wakes without handled progress; owner must resume or cancel","requested_at_ms":1793845442430,"timeout_sec":900,"title":"Agent needs your action"}"#;

#[test]
fn a_blocked_task_decision_is_the_card_this_kernel_opens_for_it() {
    assert_eq!(decode(BLOCKED_TASK).card_type(), "Question");
    let interrupted = BLOCKED_TASK.replace(r#""level":"warning""#, r#""level":"critical""#);
    assert!(decode(&interrupted).is_pane_status());
}

#[test]
fn a_provider_native_permission_gets_its_producers_card_type() {
    let native = decode(
        r#"{"agent_id":"agent-1","choices":[{"id":"allow","label":"Allow","reply":"allow"}],"id":"claude-permission-1","kind":"permission","level":"warning","message":"Run a command?","requested_at_ms":1}"#,
    );
    assert_eq!(native.card_type(), "claude_permission_hook");
}

#[test]
fn a_retired_session_payload_with_a_main_era_interaction_decodes() {
    let session = RuntimeSession::new(
        "18e485ae020c5055",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    );
    let mut payload = serde_json::to_value(&session).unwrap();
    payload["active_interactions"] =
        serde_json::json!([serde_json::from_str::<serde_json::Value>(BLOCKED_TASK).unwrap()]);
    let restored: RuntimeSession = serde_json::from_value(payload).expect("the payload decodes");
    assert_eq!(restored.active_interactions()[0].card_type(), "Question");
}

#[test]
fn a_marked_interaction_keeps_its_surface_and_round_trips() {
    let hidden = decode(BLOCKED_TASK).hidden();
    let stored = serde_json::to_string(&hidden).unwrap();
    assert!(stored.contains(r#""surface":"hidden""#));
    assert_eq!(decode(&stored), hidden);
}

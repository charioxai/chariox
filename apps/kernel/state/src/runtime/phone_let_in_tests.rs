use super::*;
use crate::runtime::command::KernelCommandSource;

fn browser(name: &str) -> KernelCaller {
    let mut caller = KernelCaller::for_source(&KernelCommandSource::RelayClient);
    caller.caller_id = name.into();
    caller.client_id = Some(name.into());
    caller
}

fn told(caller: &KernelCaller, request: serde_json::Value) -> Option<String> {
    let request: LocalDaemonRequest = serde_json::from_value(request.clone())
        .unwrap_or_else(|error| panic!("{request}: {error}"));
    match authorize_let_in_by_phone(caller, &request) {
        Ok(()) => None,
        Err(DaemonError::MachineRequest { code, message }) => {
            assert_eq!(code, "normal_sign_in_needed");
            Some(message)
        }
        Err(other) => panic!("expected a sentence for the person, got {other:?}"),
    }
}

fn answer(card: &str, choice: &str) -> serde_json::Value {
    serde_json::json!({"RespondToInteraction": {
        "session_id": "room", "interaction_id": card, "choice_id": choice,
    }})
}

fn app_answer(card: &str, choice: &str) -> serde_json::Value {
    serde_json::json!({"AnswerUserDomainInteraction": {
        "interaction_id": card, "choice_id": choice,
        "passkey": null, "passkey_remember_minutes": null,
    }})
}

fn prompt(text: &str) -> serde_json::Value {
    serde_json::json!({"SubmitPrompt": {
        "session_id": "room", "attachment_id": "tab", "target_agent_id": null, "prompt": text,
    }})
}

#[test]
fn a_browser_let_in_by_a_phone_neither_rents_nor_adds_through_a_machine() {
    let phones = browser("phone-browser:sam:0123");
    let normal = browser("browser:sam:0123");
    let refused = [
        (
            ADD,
            serde_json::json!({"ControlPlane": {"action": "acquire", "capability_revision": "r", "request_id": "q"}}),
        ),
        (
            ADD,
            serde_json::json!({"ControlPlane": {"action": "acquire_job", "capability_revision": "r", "request_id": "q", "job_ref": "j", "timeout_s": 60}}),
        ),
        (
            ADD,
            serde_json::json!({"MachineAcquisition": {"action": "acquire"}}),
        ),
        (ADD, answer("machine-acquisition-5f", "approve")),
        (ADD, app_answer("machine-acquisition-5f", "approve")),
        (ADD, answer("kernel-enrollment-5f", "approve")),
        (ADD, serde_json::json!({"IssueOwnMachineEnrollment": {}})),
        (
            CHANGE,
            serde_json::json!({"ControlPlane": {"action": "set_limits", "expected_version": 1, "machines_at_once": 9, "spend_per_day_micros": 9}}),
        ),
        (
            CHANGE,
            serde_json::json!({"MachineAcquisition": {"action": "set_limits", "machines_at_once": 9}}),
        ),
        (
            CHANGE,
            serde_json::json!({"CloudAccountKernels": {"action": "unlink", "target_id": "t"}}),
        ),
        (
            CHANGE,
            serde_json::json!({"SetUserConfigValue": {
            "path": "agents.offload_without_asking", "value": "true"}}),
        ),
        (
            CHANGE,
            serde_json::json!({"UnsetUserConfigValue": {"path": "agents.offload_daily_cap_micros"}}),
        ),
        (
            CHANGE,
            prompt("/sudo raise no-ask limits to 15.00 EUR a day"),
        ),
    ];
    for (sentence, request) in refused {
        assert_eq!(
            told(&phones, request.clone()).as_deref(),
            Some(sentence),
            "{request}"
        );
        assert_eq!(told(&normal, request.clone()), None, "{request}");
    }
}

#[test]
fn it_uses_the_machines_like_any_other_browser() {
    let phones = browser("phone-browser:sam:0123");
    for request in [
        prompt("raise the flag"),
        prompt("/sudo install the package"),
        answer("machine-acquisition-5f", "deny"),
        answer("kernel-enrollment-5f", "deny"),
        answer("capability-request-1", "approve"),
        serde_json::json!({"ControlPlane": {"action": "list"}}),
        serde_json::json!({"MachineAcquisition": {"action": "status"}}),
        serde_json::json!({"CloudAccountKernels": {"action": "list"}}),
        serde_json::json!({"SetUserConfigValue": {"path": "agents.max_agents", "value": "3"}}),
    ] {
        assert_eq!(told(&phones, request.clone()), None, "{request}");
    }
}

#[test]
fn only_a_browser_carries_the_mark() {
    let mut machine = browser("phone-browser:sam:0123");
    machine.caller_kind = KernelCallerKind::RemoteKernel;
    assert!(!machine.let_in_by_phone());
    assert!(!browser("browser:phone-browser:0123").let_in_by_phone());
}

/// A gateway passes on the name of the agent it speaks for, which that agent's machine chooses.
#[test]
fn a_forwarded_name_neither_gives_nor_takes_the_mark() {
    let mut gateway = browser("gateway-1");
    gateway.caller_id = "phone-browser:notes/planner".into();
    assert!(!gateway.let_in_by_phone());
    let mut phones = browser("phone-browser:sam:0123");
    phones.caller_id = "Garden/planner".into();
    assert!(phones.let_in_by_phone());
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2823: what only the owner's Assistant did for the owner, every agent of the owner does, also
//! on a timer or as another agent's helper: Location and who may read it, notes, the rules for
//! texts, a Project secret from a Vault entry. A guest's words open none of it, nor does what they
//! started. Payments, unlocking or showing the Vault and accepting an outside agent stay with the
//! owner. A timer that a guest's words set is in `agent_wake_sources.rs`.
use super::owner_consent_tests::{a_guest_writes, the_owner_writes};
use super::tests::{fixture, Fixture};
use crate::local::{LocalDaemonRequest, OnBehalfOf};
use crate::runtime::command::{ForwardedAgent, KernelCommand};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU32, Ordering};

const EVERYTHING: &[&str] = &[
    "location for agents",
    "location on",
    "notes",
    "rules for texts",
    "a Project secret from the Vault",
];
const NOTHING: &[&str] = &[];

fn request(value: Value) -> LocalDaemonRequest {
    serde_json::from_value(value).expect("the request parses")
}

fn location(action: Value) -> LocalDaemonRequest {
    let mut command = action;
    command["op"] = json!("location");
    request(json!({"Device": {"command": command}}))
}

fn note() -> LocalDaemonRequest {
    request(
        json!({"Notes": {"command": {"op": "report_selection", "anchor": {
            "window": {"kind": "panel", "window_id": "draft"},
            "quote": {"exact": "draft text", "prefix": "", "suffix": ""}
        }}}}),
    )
}

fn project_secret(source: Value) -> LocalDaemonRequest {
    request(json!({"SetProjectEnvironmentSecret": {
        "projectId": "project", "name": "API_KEY", "source": source
    }}))
}

/// Lets agents text `peer` without asking.
fn text_rule(f: &Fixture, peer: &str) -> LocalDaemonRequest {
    request(
        json!({"Messages": {"command": {"op": "set_rules", "rules": {
            "contact_rules": [{"peer": peer, "mode": "auto_reply"}],
            "default_agent": {
                "session_id": f.request.session_id,
                "agent_id": f.request.target_agent_id
            }
        }}}}),
    )
}

/// A number that no rule names yet: a rule that is there already grants nothing new.
fn next_number() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!("+1202555{:04}", 100 + NEXT.fetch_add(1, Ordering::Relaxed))
}

/// As the agent whose run this is sends it.
fn from_the_agent(f: &Fixture, run_id: &str, request: &LocalDaemonRequest) -> KernelCommand {
    let mut command = KernelCommand::from_local_request("owner-rights", None, None, request);
    let reach = f.state.reach_caller_for_run(run_id).unwrap();
    f.state.act_as_owner_agent(&reach, &mut command, request);
    command
}

/// The run of a helper that the fixture's agent starts now, in a turn with the owner's words.
async fn a_helper_starts(f: &Fixture) -> String {
    let room = &f.request.session_id;
    let parent = f.request.target_agent_id.as_deref().unwrap();
    let helper = f
        .state
        .owned
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(room, "dev-stub").with_parent_agent_id(parent),
        )
        .unwrap();
    let mut app = f.app.lock().await;
    crate::test_support::admit_room_test_turn(&mut app, room, helper.id());
    let run = app.providers().get_run_for_agent(room, helper.id());
    run.unwrap().id().to_owned()
}

/// As an agent on another machine of the owner sends it, with what that machine says about it.
fn from_another_machine(
    request: &LocalDaemonRequest,
    person_asked: bool,
    owners_consent: Option<bool>,
) -> KernelCommand {
    let sender = OnBehalfOf {
        origin_kernel: "laptop".into(),
        origin_name: None,
        grant_id: "reach:run-there".into(),
        harness: "Room/agent (Chariox agent)".into(),
        assistant: false,
        person_asked,
        owners_consent,
        agent_id: None,
    };
    let mut command = KernelCommand::from_local_request("owner-rights", None, None, request);
    command.caller.connection_class = Some(crate::local::KernelConnectionClass::ExternalAgent);
    command.caller.caller_kind = crate::runtime::command::KernelCallerKind::RemoteClient;
    command.caller.caller_id = sender.grant_id.clone();
    command.caller.user_id = Some(crate::session::DEFAULT_LOCAL_USER_ID.into());
    command.forwarded_for_agent = Some(ForwardedAgent::of(&sender));
    command
}

async fn is_done(
    f: &Fixture,
    request: &LocalDaemonRequest,
    from: &impl Fn(&LocalDaemonRequest) -> KernelCommand,
) -> bool {
    let command = from(request);
    let state = &f.state;
    match request.clone() {
        LocalDaemonRequest::Device(device) => state
            .device_request_for_caller(state.device_services(), &command, device.command)
            .await
            .is_ok(),
        LocalDaemonRequest::Notes(notes) => state
            .notes_terminal_request(&command, notes.command)
            .await
            .is_ok(),
        LocalDaemonRequest::Messages(messages) => state
            .messages_for_caller(&command, messages.command)
            .await
            .is_ok(),
        _ => state.ensure_vault_change_allowed(&command, request).is_ok(),
    }
}

async fn what_is_done(
    f: &Fixture,
    from: impl Fn(&LocalDaemonRequest) -> KernelCommand,
) -> Vec<&'static str> {
    let requests = [
        location(json!({"action": "set_agents", "allowed": true})),
        location(json!({"action": "set_enabled", "enabled": true})),
        note(),
        text_rule(f, &next_number()),
        project_secret(json!({"vaultEntry": "entry"})),
    ];
    let mut done = Vec::new();
    for (what, request) in EVERYTHING.iter().zip(&requests) {
        if is_done(f, request, &from).await {
            done.push(*what);
        }
    }
    done
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_of_the_owner_acts_for_the_owner_and_never_on_a_guests_words() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let agent = |request: &LocalDaemonRequest| from_the_agent(&f, f.run.id(), request);

    // Nobody wrote: it works on a timer, a schedule or an event.
    assert_eq!(what_is_done(&f, agent).await, EVERYTHING);
    the_owner_writes(&f).await;
    assert_eq!(what_is_done(&f, agent).await, EVERYTHING);

    // Who asked for a job that nobody knows is not known either.
    assert_eq!(
        what_is_done(&f, |request| {
            let mut command = agent(request);
            command.caller.background_work = Some("a-job-nobody-knows".into());
            command
        })
        .await,
        NOTHING
    );

    a_guest_writes(&f);
    assert_eq!(what_is_done(&f, agent).await, NOTHING);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_helper_acts_for_the_owner_unless_a_guests_words_started_it() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    the_owner_writes(&f).await;
    let helper = a_helper_starts(&f).await;
    assert_eq!(
        what_is_done(&f, |request| from_the_agent(&f, &helper, request)).await,
        EVERYTHING
    );
    a_guest_writes(&f);
    let helper = a_helper_starts(&f).await;
    assert_eq!(
        what_is_done(&f, |request| from_the_agent(&f, &helper, request)).await,
        NOTHING,
        "the owner's words in its own turn do not change who started it"
    );
}

/// Only the agent's own machine knows who wrote in its turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_on_another_machine_acts_for_the_owner_when_that_machine_says_so() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    for (person_asked, owners_consent, done) in [
        (true, Some(true), EVERYTHING),
        (true, None, EVERYTHING),
        (false, Some(true), EVERYTHING),
        (false, None, NOTHING),
        (true, Some(false), NOTHING),
        (false, Some(false), NOTHING),
    ] {
        assert_eq!(
            what_is_done(&f, |request| from_another_machine(
                request,
                person_asked,
                owners_consent
            ))
            .await,
            done,
            "asked: {person_asked}, consent: {owners_consent:?}"
        );
    }
}

/// The tool call of an agent in its Room goes another way than its kernel request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_rules_for_texts_follow_the_same_rule_in_a_tool_call() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let sets_a_rule = || async {
        let LocalDaemonRequest::Messages(messages) = text_rule(&f, &next_number()) else {
            unreachable!("a rule for texts is a Messages request");
        };
        let owned = &f.state.owned;
        let session = owned.session_store.get_session(&f.request.session_id);
        let agent = owned
            .agent_store
            .get_agent(f.request.target_agent_id.as_deref().unwrap());
        f.state
            .messages_agent_request(&session.unwrap(), &agent.unwrap(), messages.command)
            .await
            .is_ok()
    };
    assert!(sets_a_rule().await);
    the_owner_writes(&f).await;
    assert!(sets_a_rule().await);
    a_guest_writes(&f);
    assert!(!sets_a_rule().await);
}

/// What stays with the owner in person, also in a turn the owner wrote in. Accepting an outside
/// agent does too: `router/tests/assistant_authority.rs`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn payments_and_the_vault_stay_with_the_owner() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    the_owner_writes(&f).await;
    let agent = |request: &LocalDaemonRequest| from_the_agent(&f, f.run.id(), request);

    // A text to such a number costs extra; only the owner makes that a rule.
    assert!(!is_done(&f, &text_rule(&f, "+19005551234"), &agent).await);
    // A value the owner types never comes from an agent.
    assert!(!is_done(&f, &project_secret(json!({"value": "typed"})), &agent).await);

    let reach = f.state.reach_caller_for_run(f.run.id()).unwrap();
    for request in [
        LocalDaemonRequest::OwnerVault(crate::local::OwnerVaultRequest::Reveal {
            id: "entry".into(),
        }),
        LocalDaemonRequest::UnlockCredentialVault(crate::local::UnlockCredentialVaultRequest {
            passphrase: crate::local::VaultPassphrase::new("passphrase"),
            duration: crate::local::VaultUnlockDuration::Once,
            surface: crate::local::VaultUnlockSurface::VaultWindow,
        }),
    ] {
        assert!(
            f.state
                .authorize_reach_request_policy(&reach.id, &request)
                .is_err(),
            "{request:?}"
        );
    }
}

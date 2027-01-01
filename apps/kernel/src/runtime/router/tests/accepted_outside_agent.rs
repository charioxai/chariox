// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2776: an outside agent that the owner accepted acts for the owner with the message rules, the
//! microphone and the phone, and does what the owner's own agents do in their place, except
//! pairing. One that was not accepted, and one that a guest accepted, does not. Taking the
//! acceptance back ends it. The Vault, signing in, radio and Bluetooth are in `state_tests/sudo`,
//! running calls in `call_agent/accepted_outside_agent.rs`, running conversations in
//! `voice_conversation.rs`, App views in `state_tests/tool_dispatch/app/view_agent`.
use crate::calls::watcher::ModemSignal;
use crate::error::DaemonError;
use crate::local::test_support::{outside_agent_there as from, LocalRouterTestHarness};
use crate::local::{
    CallActor, CallCommand, CallHandlerChoice, CallRequest, CallResult, DictationCommand,
    DictationRequest, KernelConnectionClass, LocalDaemonRequest, LocalDaemonResponse,
    LockCredentialVaultRequest, MessagesCommand, MessagesRequest, OnBehalfOf, VoiceCommand,
    VoiceRequest,
};
use crate::messages::sms_backend::MockSmsBackend;
use crate::runtime::command::{KernelCaller, KernelCommand};
use crate::session::DEFAULT_LOCAL_USER_ID;
use serde_json::{json, Value};

const GUEST: &str = "a-guest";

struct Rig {
    harness: LocalRouterTestHarness,
    /// The grant of an outside agent the owner accepted.
    accepted: String,
    /// The grant of one that a guest accepted.
    of_a_guest: String,
}

impl Rig {
    fn new() -> Self {
        let harness = LocalRouterTestHarness::new();
        harness
            .runtime_state()
            .set_messages_backend(std::sync::Arc::new(MockSmsBackend::capable("mock-modem")) as _);
        let state = harness.runtime_state();
        harness.block_on_test_task(async { state.reconcile_calls(ModemSignal::Modems).await });
        let accepted_by = |owner: &str| {
            let request = harness
                .fixture_session_request(&format!("accepted-by-{owner}"))
                .with_owner_user_id(owner);
            let room = harness.with_app_mut(|app| {
                crate::app::KernelSessionService::new(app)
                    .create_session(request)
                    .unwrap()
                    .0
            });
            state.insert_access_grant_for_test(room.id())
        };
        Self {
            accepted: accepted_by(DEFAULT_LOCAL_USER_ID),
            of_a_guest: accepted_by(GUEST),
            harness,
        }
    }

    fn ask(
        &self,
        grant: &str,
        user: &str,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.harness
            .dispatch_with_caller(request, outside(grant, user))
    }

    /// Everyone whom `request` is not refused to, before anything looks at what it names.
    fn who_may(&self, request: &LocalDaemonRequest) -> Vec<&'static str> {
        let state = self.harness.runtime_state();
        let own_agent = |assistant, owners_consent| OnBehalfOf {
            grant_id: "reach:run".into(),
            assistant,
            ..from(owners_consent)
        };
        let there = |sender: OnBehalfOf| {
            state
                .authorize_on_behalf_of_request(&sender, request)
                .is_ok()
        };
        let here = |grant: &str| {
            let may = state.authorize_external_request(grant, request).is_ok();
            assert_eq!(
                state.authorize_gateway_request(grant, request).is_ok(),
                may,
                "to another machine as here: {request:?}"
            );
            may
        };
        [
            ("an agent of the owner", there(own_agent(false, Some(true)))),
            (
                "an agent of the owner on a guest's words",
                there(own_agent(false, Some(false))),
            ),
            (
                "an agent of the owner whose machine does not say",
                there(own_agent(false, None)),
            ),
            ("the owner's Assistant", there(own_agent(true, Some(true)))),
            ("accepted here", here(&self.accepted)),
            ("accepted there", there(from(Some(true)))),
            ("a machine that does not say", there(from(None))),
            ("a guest's, here", here(&self.of_a_guest)),
            ("a guest's, there", there(from(Some(false)))),
        ]
        .into_iter()
        .filter_map(|(who, may)| may.then_some(who))
        .collect()
    }

    fn ask_accepted(
        &self,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.ask(&self.accepted, DEFAULT_LOCAL_USER_ID, request)
    }

    fn take_acceptance_back(&self) {
        let state = self.harness.runtime_state();
        self.harness.block_on_test_task(async {
            state
                .revoke_kernel_access(
                    Some(DEFAULT_LOCAL_USER_ID),
                    Some(&self.accepted),
                    "test_done",
                )
                .unwrap()
        });
    }

    /// Only the outside agent the owner accepted may, and only until the owner takes that back.
    fn only_while_accepted(&self, requests: &[LocalDaemonRequest]) {
        for request in requests {
            for (who, grant, user) in [
                ("not accepted", "no-such-grant", DEFAULT_LOCAL_USER_ID),
                ("accepted by a guest", self.of_a_guest.as_str(), GUEST),
                (
                    "a guest's grant under the owner's name",
                    self.of_a_guest.as_str(),
                    DEFAULT_LOCAL_USER_ID,
                ),
            ] {
                assert!(
                    self.ask(grant, user, request.clone()).is_err(),
                    "{who}: {request:?}"
                );
            }
            self.ask_accepted(request.clone())
                .unwrap_or_else(|error| panic!("{request:?}: {error}"));
        }
        self.take_acceptance_back();
        for request in requests {
            assert!(
                self.ask_accepted(request.clone()).is_err(),
                "after it was taken back: {request:?}"
            );
        }
    }
}

fn outside(grant: &str, user: &str) -> KernelCaller {
    let mut caller =
        KernelCaller::default().with_connection_class(KernelConnectionClass::ExternalAgent);
    caller.caller_id = grant.into();
    caller.user_id = Some(user.into());
    caller
}

fn request(value: Value) -> LocalDaemonRequest {
    serde_json::from_value(value).unwrap()
}

fn entry_for_a_project() -> LocalDaemonRequest {
    request(json!({"SetProjectEnvironmentSecret": {
        "projectId": "project", "name": "API_KEY", "source": {"vaultEntry": "entry"}
    }}))
}

fn agents_may_read_the_location(allowed: bool) -> LocalDaemonRequest {
    request(json!({"Device": {"command": {
        "op": "location", "action": "set_agents", "allowed": allowed
    }}}))
}

fn set_rules() -> LocalDaemonRequest {
    LocalDaemonRequest::Messages(MessagesRequest {
        command: MessagesCommand::SetRules {
            rules: Default::default(),
        },
    })
}

fn call(command: CallCommand) -> LocalDaemonRequest {
    LocalDaemonRequest::Call(CallRequest { command })
}

fn place(number: &str) -> LocalDaemonRequest {
    call(CallCommand::Place {
        number: number.into(),
        handler: CallHandlerChoice::Person,
    })
}

#[test]
fn it_sets_the_rules_for_messages() {
    Rig::new().only_while_accepted(&[set_rules()]);
}

#[test]
fn it_uses_the_microphone_and_the_voice() {
    Rig::new().only_while_accepted(&[
        LocalDaemonRequest::Dictation(DictationRequest {
            command: DictationCommand::AppendAudio {
                upload_id: "rec-1".into(),
                offset: 0,
                pcm_base64: "AAAAAA==".into(),
            },
        }),
        LocalDaemonRequest::Voice(VoiceRequest {
            command: VoiceCommand::SetLanguage {
                language: Some("es".into()),
            },
        }),
    ]);
}

#[test]
fn it_calls_and_reads_what_was_said_until_the_owner_takes_that_back() {
    let rig = Rig::new();
    assert!(rig
        .ask(
            "no-such-grant",
            DEFAULT_LOCAL_USER_ID,
            place("+491701234567")
        )
        .is_err());
    assert!(rig
        .ask(&rig.of_a_guest, GUEST, place("+491701234567"))
        .is_err());
    let LocalDaemonResponse::Call {
        result: CallResult::Call { call: placed, .. },
    } = rig.ask_accepted(place("+491701234567")).unwrap()
    else {
        panic!("the call is placed");
    };
    assert!(
        matches!(
            placed.audit.handler_chosen_by,
            Some(CallActor::Agent { .. })
        ),
        "the history says that an agent did it: {:?}",
        placed.audit.handler_chosen_by
    );
    rig.only_while_accepted(&[
        call(CallCommand::Hangup {
            call_id: placed.call_id.clone(),
        }),
        call(CallCommand::Read {
            call_id: placed.call_id.clone(),
            after_seq: 0,
        }),
        call(CallCommand::Delete {
            call_id: placed.call_id,
        }),
    ]);
}

#[test]
fn it_never_calls_an_emergency_number() {
    let rig = Rig::new();
    let response = rig.ask_accepted(place("112")).unwrap();
    assert!(
        matches!(
            &response,
            LocalDaemonResponse::Call {
                result: CallResult::EmergencyNumber { number },
            } if number == "112"
        ),
        "{response:?}"
    );
}

/// An outside agent on another machine of the owner: that machine says whether the owner accepted it.
#[test]
fn from_another_machine_it_needs_that_machines_word() {
    let rig = Rig::new();
    let state = rig.harness.runtime_state();
    state
        .authorize_on_behalf_of_request(&from(Some(true)), &set_rules())
        .expect("accepted there");
    for unknown_or_guest in [None, Some(false)] {
        assert!(state
            .authorize_on_behalf_of_request(&from(unknown_or_guest), &set_rules())
            .is_err());
    }
    state
        .authorize_gateway_request(&rig.accepted, &set_rules())
        .expect("this machine passes on what an accepted one asks");
    assert!(state
        .authorize_gateway_request(&rig.of_a_guest, &set_rules())
        .is_err());

    let places = |owners_consent, command: &str| {
        rig.harness
            .dispatch_on_behalf_of(&from(owners_consent), command, place("+491701234567"))
    };
    places(None, "place-unknown").unwrap_err();
    places(Some(false), "place-guest").unwrap_err();
    places(Some(true), "place-accepted").unwrap();
}

#[test]
fn it_does_what_the_owners_own_agents_do_in_their_place() {
    let rig = Rig::new();
    let requests = [
        agents_may_read_the_location(true),
        request(json!({"Device": {"command": {
            "op": "location", "action": "set_enabled", "enabled": true
        }}})),
        request(json!({"SetAppAgentPermission": {
            "installation_id": "app", "agent_id": "an-agent", "decision": "always"
        }})),
        entry_for_a_project(),
    ];
    for request in &requests {
        assert_eq!(
            rig.who_may(request),
            [
                "an agent of the owner",
                "the owner's Assistant",
                "accepted here",
                "accepted there"
            ],
            "{request:?}"
        );
    }
    rig.take_acceptance_back();
    for request in &requests {
        assert_eq!(
            rig.who_may(request),
            [
                "an agent of the owner",
                "the owner's Assistant",
                "accepted there"
            ],
            "after it was taken back here: {request:?}"
        );
    }
}

/// A pairing lets someone else in, as accepting an outside agent does. The owner's own agent pairs
/// only when its machine says that nobody but the owner asked it (row 2823).
#[test]
fn it_never_lets_anyone_else_in() {
    let rig = Rig::new();
    let sign_in = request(json!({"ApproveCloudRelayLogin": {"user_code": "ABCD-EFGH"}}));
    assert_eq!(
        rig.who_may(&sign_in),
        ["an agent of the owner", "the owner's Assistant"]
    );
    let state = rig.harness.runtime_state();
    for pairing in [
        json!({"CreateTerminalPairingLink": {}}),
        json!({"JoinTerminalPairingLink": {"pairing_link": "a-link"}}),
        json!({"JoinKernelLink": {"link": "a-link"}}),
        json!({"CreatePairingInvite": {"intent": "client"}}),
        json!({"JoinPairingInvite": {"invite_token": "an-invite"}}),
        json!({"RecordPairedClient": {"client_id": "client", "public_key_thumbprint": "key"}}),
    ] {
        let pairing = request(pairing);
        assert!(rig.who_may(&pairing).is_empty(), "{pairing:?}");
        for (grant, assistant, owners_consent, may) in [
            ("reach:run", false, true, true),
            ("reach:run", true, true, true),
            ("reach:run", false, false, false),
            ("grant-there", false, true, false),
        ] {
            let sender = OnBehalfOf {
                grant_id: grant.into(),
                assistant,
                person_asked: true,
                ..from(Some(owners_consent))
            };
            assert_eq!(
                state
                    .authorize_on_behalf_of_request(&sender, &pairing)
                    .is_ok(),
                may,
                "{sender:?} {pairing:?}"
            );
        }
    }
}

#[test]
fn it_changes_who_reads_the_location_and_uses_notes() {
    crate::test_support::isolated_env_test!();
    Rig::new().only_while_accepted(&[
        agents_may_read_the_location(false),
        request(
            json!({"Notes": {"command": {"op": "report_selection", "anchor": {
                "window": {"kind": "panel", "window_id": "draft"},
                "quote": {"exact": "draft text", "prefix": "", "suffix": ""}
            }}}}),
        ),
    ]);
}

/// It never types a value into a Project: that has no way for an agent, the owner's own included.
#[test]
fn it_locks_the_vault_and_gives_a_project_one_of_its_entries() {
    let rig = Rig::new();
    let state = rig.harness.runtime_state();
    let may = |grant: &str, user: &str, request: &LocalDaemonRequest| {
        let mut command = KernelCommand::from_local_request("outside-vault", None, None, request);
        command.caller = outside(grant, user);
        state.ensure_vault_change_allowed(&command, request).is_ok()
    };
    let requests = [
        LocalDaemonRequest::LockCredentialVault(LockCredentialVaultRequest),
        entry_for_a_project(),
    ];
    for request in &requests {
        assert!(may(&rig.accepted, DEFAULT_LOCAL_USER_ID, request));
        assert!(!may(&rig.of_a_guest, GUEST, request), "{request:?}");
        assert!(!may(&rig.of_a_guest, DEFAULT_LOCAL_USER_ID, request));
    }
    let typed = request(json!({"SetProjectEnvironmentSecret": {
        "projectId": "project", "name": "API_KEY", "source": {"value": "typed"}
    }}));
    assert!(!may(&rig.accepted, DEFAULT_LOCAL_USER_ID, &typed));
    rig.take_acceptance_back();
    for request in &requests {
        assert!(!may(&rig.accepted, DEFAULT_LOCAL_USER_ID, request));
    }
}

/// Row 2776: opening Notes, Dictation, Call, Voice, VoiceConversation, and App views to an
/// accepted outside agent gives a guest's outside agent none of them, leaks no owner call phone
/// number to a guest, and leaves Vault reveals withheld by `external_response`.
#[test]
fn it_keeps_vault_values_and_guest_access_closed_on_opened_surfaces() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new();
    // Place one owner call so a real phone number exists in the owner's call log.
    const OWNER_CONTACT_NUMBER: &str = "+15550100";
    const VAULT_SENTINEL: &str = "vault-secret-sentinel-row2776";
    let placed = rig.ask_accepted(place(OWNER_CONTACT_NUMBER)).unwrap();
    let call_id = match placed {
        LocalDaemonResponse::Call {
            result: CallResult::Call { call, .. },
        } => call.call_id,
        other => panic!("expected placed call: {other:?}"),
    };

    // A guest's outside agent and an unaccepted grant get none of the opened surfaces and never
    // see the owner's contact phone number in call history or call reads.
    let opened = [
        request(
            json!({"Notes": {"command": {"op": "report_selection", "anchor": {
                "window": {"kind": "panel", "window_id": "draft"},
                "quote": {"exact": "draft text", "prefix": "", "suffix": ""}
            }}}}),
        ),
        LocalDaemonRequest::Dictation(DictationRequest {
            command: DictationCommand::AppendAudio {
                upload_id: "guest-rec".into(),
                offset: 0,
                pcm_base64: "AAAAAA==".into(),
            },
        }),
        LocalDaemonRequest::Voice(VoiceRequest {
            command: VoiceCommand::SetLanguage {
                language: Some("en".into()),
            },
        }),
        request(json!({"VoiceConversation": {"command": {"op": "list"}}})),
        call(CallCommand::History {
            before_ms: None,
            limit: 10,
        }),
        call(CallCommand::Read {
            call_id,
            after_seq: 0,
        }),
        request(json!({"OpenUserAppView": {"installation_id": "com.chariox.mail"}})),
    ];
    for req in &opened {
        for (who, grant, user) in [
            ("not accepted", "no-such-grant", DEFAULT_LOCAL_USER_ID),
            ("guest grant as guest", rig.of_a_guest.as_str(), GUEST),
            (
                "guest grant as owner",
                rig.of_a_guest.as_str(),
                DEFAULT_LOCAL_USER_ID,
            ),
        ] {
            let err = rig
                .ask(grant, user, req.clone())
                .expect_err(&format!("{who} must be refused {req:?}"));
            assert!(
                !err.to_string().contains(OWNER_CONTACT_NUMBER),
                "{who} leaked contact number on {req:?}: {err}"
            );
        }
    }

    // OwnerVault responses remain strictly withheld at the external response boundary.
    let mut reveal_wire = serde_json::to_value(LocalDaemonResponse::OwnerVault {
        result: crate::local::OwnerVaultResult::Revealed {
            id: "entry".into(),
            username: None,
            value: crate::local::VaultPassphrase::new(VAULT_SENTINEL),
        },
    })
    .unwrap();
    let err = crate::runtime::external_response::project_response_value(&mut reveal_wire)
        .expect_err("OwnerVault reveal must remain withheld from external grants");
    assert!(!err.to_string().contains(VAULT_SENTINEL));

    // VoiceConversation works for the owner's accepted outside agent until acceptance is revoked.
    rig.only_while_accepted(&[request(
        json!({"VoiceConversation": {"command": {"op": "list"}}}),
    )]);
}

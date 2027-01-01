// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2776: an outside agent that the owner accepted uses the person's App views as their Assistant
//! does, here and from another machine of the owner. It never counts as the person: their switches
//! hold for it, and what they have to be asked about asks on their own card, which names it. Taking
//! the acceptance back ends it, also while a card is open.
use super::remote_assistant::{in_the_inbox, owner, person_answers};
use super::*;
use crate::local::test_support::outside_agent_there;
use crate::local::{
    AppAgentRuleChange, KernelConnectionClass, LocalDaemonRequest, LocalDaemonResponse,
    SetAppAgentRuleRequest,
};
use crate::runtime::command::KernelCommand;
use crate::runtime::state::tool_dispatch::app::view_agent::backend::test_backend;
use crate::runtime::user_app_views::CLIENT_LEASE;
use crate::transport::relay_client::forwarded_answer_to;

pub(super) struct Fixture {
    pub(super) rig: Rig,
    /// The grant of an outside agent the owner accepted.
    pub(super) accepted: String,
    /// The grant of one that a guest accepted.
    of_a_guest: String,
}

/// The accepted outside agent, by where it runs.
#[derive(Clone, Copy, Debug)]
enum On {
    ThisMachine,
    AnotherMachine,
}

pub(super) fn fixture() -> Fixture {
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        relay_url: "wss://cloud-relay".into(),
        user_id: "alice".into(),
        realm_id: "test".into(),
        ..Default::default()
    });
    let rig = rig_from(false, false, config);
    let action = |name: &str| UiActionDeclaration {
        name: name.into(),
        description: name.into(),
        input_schema: json!({"type": "object", "additionalProperties": false}),
        output_schema: None,
        confirmation_view: None,
    };
    let group = |id: &str, does: &str, action: &str| -> AgentActionGroup {
        serde_json::from_value(json!({
            "id": id, "name": id, "does": does, "actions": [action]
        }))
        .unwrap()
    };
    rig.install_signed_v2_app_with_groups(
        "com.example.calendar",
        "1.0.0",
        &[action("calendar_list"), action("calendar_wipe")],
        vec![
            group("look", "read", "calendar_list"),
            group("danger", "change", "calendar_wipe"),
        ],
        json!({}),
        false,
    );
    let guests_room = rig
        .runtime
        .owned
        .session_store
        .write()
        .create_session(
            CreateSessionRequest::new(rig.root.to_string_lossy(), rig.root.to_string_lossy())
                .with_owner_user_id("a-guest"),
        )
        .unwrap();
    Fixture {
        accepted: rig.runtime.insert_access_grant_for_test(&rig.session),
        of_a_guest: rig.runtime.insert_access_grant_for_test(guests_room.id()),
        rig,
    }
}

pub(super) fn call(view: &str, method: &str) -> Value {
    json!({"CallUserAppView": {"view_id": view, "method": method, "input": {}}})
}

impl Fixture {
    pub(super) async fn under_grant(
        &self,
        grant: &str,
        user: &str,
        request: Value,
    ) -> Result<Value, String> {
        let request: LocalDaemonRequest = serde_json::from_value(request).unwrap();
        let id = format!("outside-{:016x}", rand::random::<u64>());
        let mut command = KernelCommand::from_local_request(&id, None, None, &request);
        command.caller.caller_id = grant.into();
        command.caller.connection_class = Some(KernelConnectionClass::ExternalAgent);
        command.caller.user_id = Some(user.into());
        self.rig
            .router
            .dispatch(command, request)
            .await
            .map(|response| serde_json::to_value(response).unwrap())
            .map_err(|error| error.to_string())
    }

    async fn ask_from_another_machine(
        &self,
        owners_consent: Option<bool>,
        request: Value,
    ) -> Result<Value, String> {
        forwarded_answer_to(
            &self.rig.router,
            "alice",
            &outside_agent_there(owners_consent),
            &format!("forwarded-{:016x}", rand::random::<u64>()),
            serde_json::from_value(request).unwrap(),
        )
        .await
    }

    async fn ask(&self, on: On, request: Value) -> Result<Value, String> {
        match on {
            On::ThisMachine => self.under_grant(&self.accepted, "alice", request).await,
            On::AnotherMachine => self.ask_from_another_machine(Some(true), request).await,
        }
    }

    async fn open(&self, on: On) -> String {
        let opened = self
            .ask(on, json!({"OpenUserAppView": {"installation_id": APP}}))
            .await
            .unwrap();
        opened["UserAppViewOpened"]["view"]["view_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{on:?}: {opened}"))
            .to_owned()
    }

    async fn take_acceptance_back(&self, on: On) {
        match on {
            On::ThisMachine => {
                self.rig
                    .runtime
                    .revoke_kernel_access(Some("alice"), Some(&self.accepted), "test_done")
                    .unwrap();
            }
            On::AnotherMachine => {
                let grant_id = outside_agent_there(Some(true)).grant_id;
                self.ask_from_another_machine(
                    Some(true),
                    json!({"RevokeKernelAccessGrant": {"grant_id": grant_id}}),
                )
                .await
                .unwrap();
            }
        }
    }

    /// The person wants to be asked before an agent wipes the calendar.
    pub(super) async fn ask_before_wiping(&self) {
        self.rules(Some(AppAgentRuleChange::Switch {
            group: "danger".into(),
            value: AgentSwitch::Ask,
        }))
        .await;
    }

    /// The person's own view of who may do what.
    pub(super) async fn rules(
        &self,
        change: Option<AppAgentRuleChange>,
    ) -> Vec<crate::local::AppAgentException> {
        let request = match change {
            Some(change) => LocalDaemonRequest::SetAppAgentRule(SetAppAgentRuleRequest {
                installation_id: APP.into(),
                change,
            }),
            None => LocalDaemonRequest::ListAppAgentRules(crate::local::AppWorkerRequest {
                installation_id: APP.into(),
            }),
        };
        let answer = self
            .rig
            .runtime
            .app_agent_rule_request("alice".into(), APP.into(), RuleSetter::Person, request)
            .await
            .unwrap();
        let LocalDaemonResponse::AppAgentRules { exceptions, .. } = answer else {
            panic!("{answer:?}");
        };
        exceptions
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_accepted_outside_agent_uses_the_persons_app_views_until_that_is_taken_back() {
    let f = fixture();
    for on in [On::ThisMachine, On::AnotherMachine] {
        let view = f.open(on).await;
        test_backend::serve(&view, "calendar_list", json!({"events": []}));
        let answered = |answer: Value| answer["UserAppViewCallResult"]["result"].clone();
        let lease = answered(f.ask(on, call(&view, "chariox.lease")).await.unwrap());
        assert!(
            lease["lease_ms"].as_u64().unwrap() > CLIENT_LEASE.as_millis() as u64,
            "{on:?}: it has no client that keeps the view: {lease}"
        );
        let listed = f.ask(on, json!({"ListUserAppViews": {}})).await.unwrap();
        assert!(listed.to_string().contains(&view), "{on:?}: {listed}");
        let inspected = f
            .ask(
                on,
                json!({"InspectAppView": {"session_id": "", "target_id": view}}),
            )
            .await
            .unwrap();
        assert_eq!(
            inspected["AppViewInspected"]["installation_id"], APP,
            "{on:?}: {inspected}"
        );
        assert_eq!(
            answered(f.ask(on, call(&view, "calendar_list")).await.unwrap()),
            json!({"events": []}),
            "{on:?}"
        );
        for request in [
            json!({"OpenUserAppView": {"installation_id": APP}}),
            json!({"ListUserAppViews": {}}),
            json!({"InspectAppView": {"session_id": "", "target_id": view}}),
            call(&view, "calendar_list"),
            json!({"CloseUserAppView": {"view_id": view}}),
        ] {
            for (grant, user) in [
                ("no-such-grant", "alice"),
                (f.of_a_guest.as_str(), "a-guest"),
                (f.of_a_guest.as_str(), "alice"),
            ] {
                assert!(
                    f.under_grant(grant, user, request.clone()).await.is_err(),
                    "{grant} as {user}: {request}"
                );
            }
            for unknown_or_guest in [None, Some(false)] {
                assert!(
                    f.ask_from_another_machine(unknown_or_guest, request.clone())
                        .await
                        .is_err(),
                    "{unknown_or_guest:?}: {request}"
                );
            }
        }
        assert_eq!(test_backend::asked(&view, "calendar_list").len(), 1);
        f.ask(on, json!({"CloseUserAppView": {"view_id": view}}))
            .await
            .unwrap();
    }
    f.take_acceptance_back(On::ThisMachine).await;
    assert!(f
        .ask(
            On::ThisMachine,
            json!({"OpenUserAppView": {"installation_id": APP}})
        )
        .await
        .is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_person_wants_to_be_asked_about_asks_them_and_names_the_agent() {
    for on in [On::ThisMachine, On::AnotherMachine] {
        let f = fixture();
        f.ask_before_wiping().await;
        let view = f.open(on).await;
        test_backend::serve(&view, "calendar_wipe", json!({"wiped": true}));
        let (answer, ()) = tokio::join!(f.ask(on, call(&view, "calendar_wipe")), async {
            let owner = owner(&f.rig);
            let card = in_the_inbox(&f.rig, &owner).await;
            let asks = card.message().lines().next().unwrap().to_owned();
            match on {
                On::ThisMachine => assert!(asks.ends_with(" asks for this."), "{asks}"),
                On::AnotherMachine => {
                    assert_eq!(asks, "An agent on laptop asks for this on this machine.");
                }
            }
            assert!(
                test_backend::asked(&view, "calendar_wipe").is_empty(),
                "nothing happens before the person answered"
            );
            person_answers(&f.rig, &owner, card.id(), "always").await;
        });
        assert_eq!(
            answer.unwrap()["UserAppViewCallResult"]["result"],
            json!({"wiped": true}),
            "{on:?}"
        );
        assert_eq!(test_backend::approvals(&view, "calendar_wipe"), [true]);
        let who = match on {
            On::ThisMachine => format!("outside@{}", f.accepted),
            On::AnotherMachine => "outside@laptop:grant-there".to_owned(),
        };
        let kept = f.rules(None).await;
        assert_eq!(
            kept.iter().map(|kept| &kept.agent_id).collect::<Vec<_>>(),
            [&who],
            "the person's yes holds for this acceptance alone"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_that_waits_for_the_person_ends_with_the_acceptance() {
    for on in [On::ThisMachine, On::AnotherMachine] {
        let f = fixture();
        f.ask_before_wiping().await;
        let view = f.open(on).await;
        test_backend::serve(&view, "calendar_wipe", json!({"wiped": true}));
        let owner = owner(&f.rig);
        let (answer, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(f.ask(on, call(&view, "calendar_wipe")), async {
                in_the_inbox(&f.rig, &owner).await;
                f.take_acceptance_back(on).await;
            })
        })
        .await
        .unwrap_or_else(|_| panic!("{on:?}: the call ends with the acceptance"));
        assert!(
            answer.map_or(true, |answer| {
                answer["UserAppViewCallResult"]["result"].is_null()
            }),
            "{on:?}"
        );
        assert!(test_backend::asked(&view, "calendar_wipe").is_empty());
        for _ in 0..400 {
            if f.rig
                .runtime
                .open_kernel_wide_inbox_interactions(&owner)
                .is_empty()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(
            f.rig
                .runtime
                .open_kernel_wide_inbox_interactions(&owner)
                .is_empty(),
            "{on:?}: its card is gone"
        );
    }
}

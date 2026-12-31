// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! What another of the owner's machines may pass on for its Assistant when that machine is older
//! than the check for a guest's words. It vouches for its Assistant also while a guest wrote, and
//! says nothing about it, so here "an older machine and a guest" is simply its word for an
//! Assistant (`OnBehalfOf.assistant`).
use super::*;
use crate::runtime::state::kernel_access::policy::ASSISTANT_GUEST_CHECK_PROTOCOL;
use crate::session::{
    NativeInteractionOrigin, RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionKind,
    RuntimeInteractionLevel,
};
use chariox_relay::protocol::RelayKernelPresence;
use serde_json::json;
use std::time::{Duration, Instant};

const REFUSED: &str = "kernel_access_human_only";
const OLDER: &str = "The other computer needs the current version of Chariox for this.";
const UNKNOWN: &str =
    "This computer does not know yet which version the other one runs. Try again in a moment.";
const CARD: &str = "codex-file-change-approval-older-machine";

fn listed(kernel_id: &str, local_protocol: Option<u32>) -> RelayKernelPresence {
    RelayKernelPresence {
        kernel_id: kernel_id.into(),
        machine_id: format!("machine-{kernel_id}"),
        machine_alias: None,
        relay_alias: None,
        kernel_alias: None,
        available_providers: vec![],
        provider_accounts: vec![],
        capabilities: vec!["kernel_gateway_v1".into()],
        accepting_remote_leases: false,
        leased_agent_count: 0,
        local_session_count: 0,
        public_key: format!("key-{kernel_id}"),
        local_protocol,
        kernel_started_at_ms: None,
    }
}

/// What the renewal of the machine list does in a test.
#[derive(Clone, Copy)]
enum Renewal {
    /// It ends at once with the list there is.
    Same,
    /// It ends with every machine on the current version.
    AllUpdated,
    /// The Cloud never answers.
    Silent,
}

struct Target {
    router: CommandRouter,
    passes: Arc<std::sync::atomic::AtomicUsize>,
    owner: String,
    session: String,
    agent: String,
    run: String,
    _root: crate::test_support::TestWorktree,
}

impl Target {
    /// This kernel, with a list that names one machine of every kind a request can come from.
    fn new(renewal: Renewal) -> Self {
        let root = crate::test_support::TestWorktree::new("older-assistant");
        let mut config = crate::DaemonConfig::for_tests();
        config.user_config_path = root.path().join("config.toml");
        config.user_config.providers.default = Some("dev-stub".into());
        let mut app = crate::DaemonApp::bootstrap(config).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(root.session_request())
            .unwrap();
        // A new agent has no provider run yet, and the card belongs to one.
        let run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "model",
                )
                .with_agent_id(agent.id()),
            )
            .unwrap();
        app.update_provider_run_projection(run.clone());
        let run = run.id().to_string();
        let list = app.remote_relay_inventory_projection_store();
        list.update(
            Default::default(),
            vec![
                listed("v0.1.2", Some(1103)),
                listed("one-below", Some(ASSISTANT_GUEST_CHECK_PROTOCOL - 1)),
                listed("silent", None),
                listed("first", Some(ASSISTANT_GUEST_CHECK_PROTOCOL)),
                listed("current", Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION)),
            ],
        );
        let passes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (renewed, counted) = (list.clone(), Arc::clone(&passes));
        // Every request joins this pass: it counts as begun later than all of them.
        list.renewal().request(0, u64::MAX, move || async move {
            counted.fetch_add(1, Ordering::SeqCst);
            match renewal {
                Renewal::Same => {}
                Renewal::AllUpdated => {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    let now = Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION);
                    renewed.update(
                        Default::default(),
                        vec![listed("v0.1.2", now), listed("not-in-the-list", now)],
                    );
                }
                Renewal::Silent => std::future::pending().await,
            }
            Ok(())
        });
        Self {
            passes,
            owner: session.owner_user_id().to_string(),
            session: session.id().to_string(),
            agent: agent.id().to_string(),
            run,
            router: CommandRouter::with_interactive_capacity(
                Arc::new(tokio::sync::Mutex::new(app)),
                8,
            ),
            _root: root,
        }
    }

    async fn forwarded(
        &self,
        origin_kernel: &str,
        assistant: bool,
        request: &Value,
    ) -> Result<Value, (String, String, bool)> {
        let outcome = dispatch_on_behalf_of(
            &self.router,
            &AtomicU64::new(1),
            KernelCaller::for_relay_request(Some(RelayCallerIdentity {
                realm_id: "test".into(),
                subject: "paired-gateway".into(),
                subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
                expires_at_ms: u64::MAX,
                token_id: None,
                user_id: Some(self.owner.clone()),
                public_key_thumbprint: None,
            }))
            .with_connection_class(crate::local::KernelConnectionClass::Terminal),
            serde_json::from_value(request.clone()).unwrap(),
            Some(format!("older-{:016x}", rand::random::<u64>())),
            &CommandResultCache::default(),
            &crate::local::OnBehalfOf {
                origin_kernel: origin_kernel.into(),
                origin_name: None,
                grant_id: "reach:run-there".into(),
                harness: "claude".into(),
                assistant,
                person_asked: false,
            },
            "paired-gateway-key",
        )
        .await;
        match outcome {
            RelayDispatchOutcome::Response(value) => Ok(value),
            RelayDispatchOutcome::RelayError(error) => {
                Err((error.code, error.message, error.retryable))
            }
        }
    }

    /// A card on which another agent waits for a yes to its command.
    async fn card(
        &self,
    ) -> tokio::sync::oneshot::Receiver<crate::runtime::state::PendingInteractionResolution> {
        let card = RuntimeInteraction::new(
            CARD,
            self.agent.as_str(),
            RuntimeInteractionKind::Permission,
            RuntimeInteractionLevel::Critical,
            Some("Allow edit?".into()),
            "Edit the draft?",
            vec![
                RuntimeInteractionChoice::new("allow", "Allow once", "allow", None),
                RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
            ],
            None,
            None,
            None,
        )
        .with_native_origin(Some(NativeInteractionOrigin::ProviderStartup {
            provider_run_id: self.run.clone(),
        }));
        self.router
            .runtime_state()
            .create_runtime_interaction(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                &self.session,
                card,
            )
            .await
            .unwrap()
    }

    /// What v0.1.3 newly lets an Assistant do, each with whether it can run to its end here (the
    /// others name an App or a Project that does not exist and end in that answer).
    fn new_rights(&self) -> Vec<(&'static str, Value, bool)> {
        vec![
            (
                "Location",
                json!({"Device":{"command":{"op":"location","action":"set_agents","allowed":false}}}),
                true,
            ),
            (
                "always allow for an App",
                json!({"SetAppAgentPermission":{
                    "installation_id":"app","agent_id":self.agent,"decision":"deny"
                }}),
                false,
            ),
            (
                "Vault entry as a Project secret",
                json!({"SetProjectEnvironmentSecret":{
                    "projectId":"project","name":"API_KEY","source":{"vaultEntry":"entry"}
                }}),
                false,
            ),
            (
                "text rules",
                json!({"Messages":{"command":{"op":"set_rules","rules":{
                    "contact_rules":[],
                    "default_agent":{"session_id":self.session,"agent_id":self.agent}
                }}}}),
                true,
            ),
            (
                "Notes",
                json!({"Notes":{"command":{"op":"report_selection","anchor":{
                    "window":{"kind":"panel","window_id":"draft"},
                    "quote":{"exact":"draft text","prefix":"","suffix":""}
                }}}}),
                true,
            ),
            (
                "another agent's command",
                json!({"RespondToInteraction":{
                    "session_id":self.session,"interaction_id":CARD,"choice_id":"allow"
                }}),
                true,
            ),
        ]
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_older_machines_assistant_gets_no_right_that_its_own_version_did_not_have() {
    crate::test_support::isolated_env_test!();
    let target = Target::new(Renewal::Same);
    let mut answer = target.card().await;
    let mut wrong = Vec::new();
    for (what, request, _) in target.new_rights() {
        if target.forwarded("current", false, &request).await.is_ok() {
            wrong.push(format!("{what}: an ordinary agent got it"));
        }
        for (origin, reason, again) in [
            ("v0.1.2", OLDER, false),
            ("one-below", OLDER, false),
            ("silent", UNKNOWN, true),
            ("not-in-the-list", UNKNOWN, true),
        ] {
            let got = target.forwarded(origin, true, &request).await;
            if got != Err((REFUSED.into(), reason.into(), again)) {
                wrong.push(format!("{what} from {origin}: {got:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(answer.try_recv().is_err(), "the card still waits");
}

/// The list never answers here: whoever waited for it would be seen.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_that_checks_for_guests_keeps_every_right_of_its_assistant() {
    crate::test_support::isolated_env_test!();
    for origin in ["first", "current"] {
        let target = Target::new(Renewal::Silent);
        let mut wrong = Vec::new();
        let mut answer = target.card().await;
        for (what, request, ends) in target.new_rights() {
            let agents = target.forwarded(origin, false, &request).await;
            let began = Instant::now();
            let got = target.forwarded(origin, true, &request).await;
            if got == agents || (ends && got.is_err()) || began.elapsed() > Duration::from_secs(2) {
                wrong.push(format!("{what} from {origin}: {got:?}"));
            }
        }
        assert_eq!(
            answer.try_recv().ok().and_then(|given| given.choice_id),
            Some("allow".into()),
            "{origin}: {wrong:#?}"
        );
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}

/// What v0.1.2 allowed stays, and does not wait: App views, pairing, and what any agent may do.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_older_machines_assistant_keeps_what_its_own_version_allowed() {
    crate::test_support::isolated_env_test!();
    let target = Target::new(Renewal::Silent);
    let began = Instant::now();
    for origin in ["v0.1.2", "not-in-the-list"] {
        let views = target
            .forwarded(origin, true, &json!({"ListUserAppViews":{}}))
            .await
            .unwrap();
        assert!(views.get("UserAppViewsListed").is_some(), "{views}");
        let client = json!({"RecordPairedClient":{
            "client_id":format!("cli-{origin}"),"public_key_thumbprint":"c".repeat(64),
            "alias":"Phone","paired_at_ms":null,"terminal_type":"cli"
        }});
        assert!(target.forwarded(origin, false, &client).await.is_err());
        let paired = target.forwarded(origin, true, &client).await.unwrap();
        assert!(paired.get("PairedClientRecorded").is_some(), "{paired}");
        let cards = json!({"ListOwnerInteractions":{}});
        assert!(target.forwarded(origin, true, &cards).await.is_ok());
    }
    assert!(began.elapsed() < Duration::from_secs(2), "nothing waited");
}

/// The list is older than the other machine's update. Both requests wait for one new list.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_updated_since_the_list_was_read_is_asked_for_once_and_then_allowed() {
    crate::test_support::isolated_env_test!();
    let target = Target::new(Renewal::AllUpdated);
    let location = target.new_rights().remove(0).1;
    let (known, unknown) = tokio::join!(
        target.forwarded("v0.1.2", true, &location),
        target.forwarded("not-in-the-list", true, &location)
    );
    assert!(known.is_ok() && unknown.is_ok(), "{known:?} {unknown:?}");
    let state = target.router.runtime_state();
    assert!(state.kernel_checks_for_guests("v0.1.2"), "the list is new");
    assert_eq!(target.passes.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_cloud_holds_only_the_refused_request_and_at_most_three_seconds() {
    crate::test_support::isolated_env_test!();
    let target = Target::new(Renewal::Silent);
    let _card = target.card().await;
    let answer = target.new_rights().pop().unwrap().1;
    let began = Instant::now();
    let refused = async {
        let got = target.forwarded("v0.1.2", true, &answer).await;
        (got, began.elapsed())
    };
    let other = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let room = json!({"ListAgents":{"session_id":target.session}});
        let got = target.forwarded("v0.1.2", true, &room).await;
        (got, began.elapsed())
    };
    let ((refused, waited), (other, answered)) = tokio::join!(refused, other);
    assert_eq!(refused, Err((REFUSED.into(), UNKNOWN.into(), true)));
    assert!(other.is_ok(), "{other:?}");
    assert!(answered < Duration::from_secs(2), "{answered:?}");
    assert!(
        waited >= Duration::from_secs(3) && waited < Duration::from_secs(5),
        "{waited:?}"
    );
}

/// Row 2782: forwarded debug bundle export is open to any owner's agent from a kernel that checks
/// for a guest's words, and stays refused from older or unknown kernels (both ordinary agent and
/// Assistant).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2782_forwarded_debug_bundle_allows_owners_agent_only_from_guest_checking_kernel() {
    crate::test_support::isolated_env_test!();
    let target = Target::new(Renewal::Same);
    let request = json!({"ExportDebugBundle":{
        "session_id": target.session, "bundle_label": null, "limit": 1
    }});
    for origin in ["first", "current"] {
        for assistant in [false, true] {
            let got = target.forwarded(origin, assistant, &request).await;
            assert!(
                got.is_ok(),
                "debug bundle from {origin} (assistant={assistant}) must succeed: {got:?}"
            );
        }
    }
    for (origin, reason, again) in [
        ("v0.1.2", OLDER, false),
        ("one-below", OLDER, false),
        ("silent", UNKNOWN, true),
        ("not-in-the-list", UNKNOWN, true),
    ] {
        for assistant in [false, true] {
            let got = target.forwarded(origin, assistant, &request).await;
            assert_eq!(
                got,
                Err((REFUSED.into(), reason.into(), again)),
                "debug bundle from older/unknown {origin} (assistant={assistant}) must stay refused"
            );
        }
    }
}

//! Row 1012: what the device services report reaches the notification centre: events as
//! occurrences of the machine's `device` source for the agents that follow it, and the
//! conditions only the person can end as Inbox notices.
use super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config;
use super::*;
use crate::config::DaemonConfig;
use crate::device::{DeviceCondition, DeviceEvent, DeviceSignal};
use crate::local::{
    LocalDaemonResponse, PersonInboxCardBody, PersonInboxNotice, PersonInboxNoticeOrigin,
    PersonInboxPriority,
};
use serde_json::json;

struct Rig {
    _root: crate::test_support::TestWorktree,
    runtime: KernelRuntimeState,
    session_id: String,
    agent_id: String,
}

async fn rig() -> Rig {
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let (root, runtime, session_id, agent_id, _, _, _) =
        runtime_with_active_prompt_and_config(config, &[]).await;
    Rig {
        _root: root,
        runtime,
        session_id,
        agent_id,
    }
}

impl Rig {
    async fn tool(&self, name: &str, arguments: serde_json::Value) -> serde_json::Value {
        self.runtime
            .dispatch_meta_runtime_tool_call_for_agent(
                &self.session_id,
                &self.agent_id,
                name,
                arguments,
            )
            .await
            .unwrap()
            .payload
    }

    /// The machine's device source as the agent's own source list shows it.
    async fn device_source(&self) -> Option<serde_json::Value> {
        let sources = self.tool("chariox.notification_sources", json!({})).await;
        sources["workflows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|source| source["display_name"] == "Device events")
            .cloned()
    }

    fn report(&self, event: DeviceEvent) {
        self.runtime
            .take_device_signal(DeviceSignal::Event(event))
            .unwrap();
    }

    async fn deliver(&self) {
        for _ in 0..2 {
            self.runtime.owned.route_workflow_notifications();
            self.runtime.route_agent_notifications().await;
        }
    }

    fn queued_prompts(&self) -> Vec<String> {
        let session = self
            .runtime
            .owned
            .session_snapshot(&self.session_id)
            .unwrap();
        let (_, queued) = self
            .runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &self.agent_id);
        queued.iter().map(|p| p.prompt().to_owned()).collect()
    }

    /// The owner's Inbox notices the kernel raised about its own machine.
    fn device_notices(&self) -> Vec<PersonInboxNotice> {
        self.notices("device:")
    }

    fn notices(&self, prefix: &str) -> Vec<PersonInboxNotice> {
        let inbox = crate::runtime::person_inbox::execute_person_inbox_request(
            &self.runtime,
            &crate::runtime::command::KernelCaller::default(),
        )
        .unwrap();
        let LocalDaemonResponse::PersonInbox { cards, .. } = inbox else {
            panic!("expected the Inbox, got {inbox:?}");
        };
        cards
            .into_iter()
            .filter(|card| card.card_id.starts_with(prefix))
            .map(|card| match card.body {
                PersonInboxCardBody::Notice(notice) => notice,
                other => panic!("expected a notice, got {other:?}"),
            })
            .collect()
    }
}

#[tokio::test]
async fn a_machine_whose_device_services_never_reported_has_no_device_source() {
    let rig = rig().await;

    assert_eq!(rig.device_source().await, None);
}

#[tokio::test]
async fn an_agent_follows_the_events_it_picked_of_the_machines_device_source() {
    let rig = rig().await;
    rig.runtime
        .take_device_signal(DeviceSignal::Present)
        .unwrap();

    let source = rig.device_source().await.expect("the source is listed");
    assert_eq!(
        source["options"],
        json!([{"name": "event", "label": "Event", "type": "text", "field": "event"}])
    );
    assert_eq!(source["available"], true);
    rig.tool(
        "chariox.notification_subscribe",
        json!({
            "source": source["source"],
            "prompt": "Miguel asked: tell me when the phone needs its charger.",
            "options": [{"name": "event", "value": "battery_low"}],
        }),
    )
    .await;

    rig.report(DeviceEvent::ConnectivityLost);
    rig.report(DeviceEvent::BatteryLow { percent: 14 });
    rig.deliver().await;

    let prompts = rig.queued_prompts();
    let about = |text: &str| prompts.iter().filter(|p| p.contains(text)).count();
    assert_eq!(about("The battery is low: 14%."), 1, "{prompts:?}");
    assert_eq!(
        about("The internet connection is lost."),
        0,
        "an event the agent did not pick wakes nobody: {prompts:?}"
    );

    // The source is the same one after the services are seen again, as after a kernel start.
    rig.runtime
        .take_device_signal(DeviceSignal::Present)
        .unwrap();
    assert_eq!(
        rig.device_source().await.unwrap()["source"],
        source["source"]
    );
}

#[tokio::test]
async fn a_low_battery_and_a_locked_sim_are_inbox_notices_for_as_long_as_they_last() {
    let rig = rig().await;
    let says = |condition, holds| {
        rig.runtime
            .take_device_signal(DeviceSignal::Condition { condition, holds })
            .unwrap();
    };
    says(DeviceCondition::BatteryLow, false);
    assert_eq!(rig.device_notices(), vec![]);

    let inbox = rig.runtime.person_inbox_change_sequence();
    says(DeviceCondition::BatteryLow, true);
    says(DeviceCondition::SimPinRequired, true);

    assert!(rig.runtime.person_inbox_change_sequence() > inbox);
    let notices = rig.device_notices();
    let mut titles: Vec<_> = notices.iter().map(|n| n.title.as_str()).collect();
    titles.sort_unstable();
    assert_eq!(titles, ["Battery is low", "The SIM card needs its PIN"]);
    for notice in &notices {
        assert_eq!(notice.origin, PersonInboxNoticeOrigin::Kernel);
        assert_eq!(notice.priority, PersonInboxPriority::High);
        assert_eq!(notice.card_type, "notify_person_notice_origin_agent");
        assert!(notice.body.as_deref().is_some_and(|body| !body.is_empty()));
        assert!(!notice.read);
    }

    // Said again while it lasts, as after a kernel start: the card that is there stays as it is.
    let created: Vec<_> = notices.iter().map(|n| n.created_at_ms).collect();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    says(DeviceCondition::BatteryLow, true);
    let again: Vec<_> = rig
        .device_notices()
        .iter()
        .map(|n| n.created_at_ms)
        .collect();
    assert_eq!(again, created);

    says(DeviceCondition::BatteryLow, false);
    let left: Vec<_> = rig
        .device_notices()
        .into_iter()
        .map(|notice| notice.title)
        .collect();
    assert_eq!(left, ["The SIM card needs its PIN"]);
    says(DeviceCondition::SimPinRequired, false);
    assert_eq!(rig.device_notices(), vec![]);
}

#[tokio::test]
async fn the_battery_saving_question_stands_alone_and_leaves_when_it_is_answered() {
    let rig = rig().await;
    let kernel_id = rig.runtime.owned.config_projection.snapshot().daemon_id;
    let titles = || -> Vec<String> {
        let notices = rig.device_notices();
        notices.into_iter().map(|notice| notice.title).collect()
    };
    let low = |holds| {
        rig.runtime
            .take_device_signal(DeviceSignal::Condition {
                condition: DeviceCondition::BatteryLow,
                holds,
            })
            .unwrap();
    };
    let question = |asks| {
        rig.runtime.device_services().ask_battery_saving(asks);
        rig.runtime.reconcile_battery_question().unwrap();
    };
    low(true);
    assert_eq!(titles(), ["Battery is low"]);

    question(Some(20));
    let notices = rig.device_notices();
    assert_eq!(notices.len(), 1, "never two cards about one battery");
    assert_eq!(notices[0].title, "Turn on battery saving?");
    assert_eq!(
        notices[0].body.as_deref(),
        Some("The battery is at 20%. Movement on the screen gets simpler, so it lasts longer.")
    );
    assert_eq!(
        notices[0].action,
        Some(crate::local::PersonInboxNoticeAction::TurnOnBatterySaving {
            kernel_id,
            label: "Turn on".into(),
            dismiss_label: "Not now".into(),
        })
    );

    // Turned on: the low battery was said already.
    question(None);
    assert_eq!(titles(), Vec::<String>::new());
    low(true);
    assert_eq!(titles(), Vec::<String>::new());
    low(false);

    // Both at once, the low battery first: the question is the one card, and "Not now" ends both.
    rig.runtime.device_services().ask_battery_saving(Some(15));
    low(true);
    assert_eq!(titles(), ["Turn on battery saving?"]);
    rig.runtime
        .durable_state_store()
        .set_person_inbox_card_state(
            &rig.runtime
                .provider_account_authority_owner_user_id(&rig.runtime.kernel_owner_user_id()),
            vec!["device:battery_saving_question".into()],
            crate::local::InboxCardChange::Dismiss {},
            crate::session::unix_epoch_ms(),
        )
        .unwrap();
    rig.runtime.reconcile_battery_question().unwrap();
    low(true);
    assert_eq!(titles(), Vec::<String>::new());
    // Charged and low again without a question, as with battery saving on.
    question(None);
    low(false);
    low(true);
    assert_eq!(titles(), ["Battery is low"]);
}

#[tokio::test]
async fn a_failed_call_recovery_is_one_inbox_notice_and_a_recovery_is_none() {
    let rig = rig().await;
    let failed = |holds| {
        rig.runtime
            .take_device_signal(DeviceSignal::Condition {
                condition: DeviceCondition::IncomingCallsFailed,
                holds,
            })
            .unwrap();
    };
    failed(false);
    assert_eq!(rig.device_notices(), vec![]);

    failed(true);
    // Said again after a kernel start: still the one notice.
    failed(true);
    let notices = rig.device_notices();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].title, "Incoming calls may not ring");
    assert_eq!(
        notices[0].body.as_deref(),
        Some("The mobile connection could not be repaired. Restart this phone to get calls again.")
    );
    assert_eq!(notices[0].origin, PersonInboxNoticeOrigin::Kernel);
    assert_eq!(notices[0].priority, PersonInboxPriority::High);

    failed(false);
    assert_eq!(rig.device_notices(), vec![]);
    // The next failure is a new notice, unread.
    failed(true);
    assert_eq!(rig.device_notices().len(), 1);
    assert!(!rig.device_notices()[0].read);
}

#[tokio::test]
async fn recovered_lost_calls_post_one_plain_notification_once_and_format_wording() {
    use crate::device::RecoveredCallLoss;
    use crate::runtime::person_inbox::format_recovered_calls_sentence;

    assert_eq!(
        format_recovered_calls_sentence(1, "02:17", "02:17").as_deref(),
        Some("A call at 02:17 did not come through. It works again.")
    );
    assert_eq!(
        format_recovered_calls_sentence(2, "02:17", "02:21").as_deref(),
        Some("Calls between 02:17 and 02:21 did not come through. It works again.")
    );
    assert_eq!(
        format_recovered_calls_sentence(2, "02:17", "02:17").as_deref(),
        Some("Calls at 02:17 did not come through. It works again.")
    );

    let rig = rig().await;
    let recovered = RecoveredCallLoss {
        id: "boot-a:1798165310:2".into(),
        count: 2,
        from_at: 1_798_165_055,
        until_at: 1_798_165_290,
    };
    rig.runtime
        .take_device_signal(DeviceSignal::IncomingCallsRecovered(recovered.clone()))
        .unwrap();
    // Same id reported again (e.g. after kernel restart): never duplicates.
    rig.runtime
        .take_device_signal(DeviceSignal::IncomingCallsRecovered(recovered.clone()))
        .unwrap();

    assert_eq!(rig.device_notices(), vec![]);
    let notices = rig.notices("device-recovered:");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].origin, PersonInboxNoticeOrigin::Kernel);
    assert_eq!(notices[0].priority, PersonInboxPriority::Normal);
    assert_eq!(notices[0].body, None);
    assert!(notices[0].title.starts_with("Calls between "));
    assert!(notices[0]
        .title
        .ends_with(" did not come through. It works again."));
    assert!(!notices[0].title.contains("restart"));

    // Once seen and aged past Inbox retention (pruned from person_inbox_notices), re-reading the
    // same id after a kernel restart must never resurrect the notice.
    let owner = rig
        .runtime
        .provider_account_authority_owner_user_id(&rig.runtime.kernel_owner_user_id());
    let store = rig.runtime.durable_state_store();
    let stored = store
        .person_inbox_state(&owner, notices[0].created_at_ms)
        .unwrap()
        .notices
        .into_iter()
        .find(|card| card.is_device())
        .expect("recovered call loss notice is stored");
    assert_eq!(stored.card_id, "device-recovered:calls:boot-a:1798165310:2");
    let seen_at = notices[0].created_at_ms + 1;
    store
        .set_person_inbox_card_state(
            &owner,
            vec![stored.card_id.clone()],
            crate::local::InboxCardChange::Seen {},
            seen_at,
        )
        .unwrap();
    let after_retention = seen_at + crate::durable_state::RETENTION_MS + 1;
    // Trigger prune via a state change after retention expires so the row is deleted from the table.
    store
        .set_person_inbox_card_state(
            &owner,
            vec![stored.card_id.clone()],
            crate::local::InboxCardChange::Read { read: true },
            after_retention,
        )
        .unwrap();
    assert!(store
        .person_inbox_all_notices(&owner, after_retention)
        .unwrap()
        .iter()
        .all(|card| card.card_id != stored.card_id));
    rig.runtime
        .take_device_signal(DeviceSignal::IncomingCallsRecovered(recovered))
        .unwrap();
    assert_eq!(rig.notices("device-recovered:"), vec![]);
}

#[tokio::test]
async fn a_locked_sim_survives_inbox_retention_and_pruning_until_unlock() {
    let rig = rig().await;
    let locked = |holds| {
        rig.runtime
            .take_device_signal(DeviceSignal::Condition {
                condition: DeviceCondition::SimPinRequired,
                holds,
            })
            .unwrap();
    };
    locked(true);
    let notice = rig.device_notices().remove(0);
    let owner = rig
        .runtime
        .provider_account_authority_owner_user_id(&rig.runtime.kernel_owner_user_id());
    let store = rig.runtime.durable_state_store();
    let later = notice.created_at_ms + crate::durable_state::RETENTION_MS + 1;
    // The watcher reports only changes. No second locked signal refreshes this card.
    let sim = || {
        store
            .person_inbox_state(&owner, later)
            .unwrap()
            .notices
            .into_iter()
            .find(|card| card.is_device())
    };
    let original = sim().expect("a still-locked SIM stays visible past seven days");
    assert_eq!(original.title, "The SIM card needs its PIN");
    assert_eq!(original.created_at_ms, notice.created_at_ms);
    // Marking the card read runs the store's actual prune at that same time.
    store
        .set_person_inbox_card_state(
            &owner,
            vec![original.card_id.clone()],
            crate::local::InboxCardChange::Read { read: true },
            later,
        )
        .unwrap();
    let read = sim().expect("pruning keeps the active condition");
    assert_eq!(read.card_id, original.card_id);
    assert_eq!(read.created_at_ms, original.created_at_ms);
    assert!(read.read);
    assert!(rig.device_notices()[0].read);
    // Dismissal hides the notice on every client, including after a watcher restart.
    store
        .set_person_inbox_card_state(
            &owner,
            vec![original.card_id.clone()],
            crate::local::InboxCardChange::Dismiss {},
            later,
        )
        .unwrap();
    locked(true);
    assert!(rig.device_notices().is_empty());
    let stored = || {
        store
            .person_inbox_all_notices(&owner, later)
            .unwrap()
            .into_iter()
            .find(|card| card.is_device())
    };
    assert_eq!(stored(), Some(read));
    locked(false);
    assert!(stored().is_none());
    assert!(sim().is_none());
    assert!(rig.device_notices().is_empty());
}

/// Row 2218: an update leaves everything in a virtual computer, and the person reads that.
#[tokio::test]
async fn an_updated_virtual_computer_is_one_notice_in_registered_words() {
    let rig = rig().await;
    let raise = || {
        rig.runtime
            .raise_slice_updated_notice("slice-1", "work\n")
            .unwrap()
    };
    raise();
    let notices = rig.notices("slice-updated:");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].title, "Virtual computer work was updated");
    assert_eq!(
        notices[0].body.as_deref(),
        Some("Chariox in this virtual computer is new. The programs you installed and your files are still there.")
    );
    assert_eq!(notices[0].origin, PersonInboxNoticeOrigin::Kernel);
    assert_eq!(notices[0].card_type, "notify_person_notice_origin_agent");
    raise();
    assert_eq!(rig.notices("slice-updated:").len(), 1);
}

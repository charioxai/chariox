//! Row 789: the owner's agent meets none of these registered cards in its own work. It takes or
//! declines an App's host offer itself, and asks for no kernel access grant or sudo extension.
use super::tests::fixture;
use crate::durable_state::app_host_actions::{HostActionCommand, HostOffer, OFFER_MS};
use crate::local::AppHostAction;

const REQUEST: &str = "chariox_kernel_request";

fn offer(f: &super::tests::Fixture, id: &str, action: AppHostAction) {
    let store = f.state.owned.durable_state_store.clone();
    rusqlite::Connection::open(store.path())
        .unwrap()
        .execute_batch(
            "INSERT OR IGNORE INTO app_installations(installation_id,app_id,owner_id,generation,allocated_generation,active_json)
             VALUES('docs','com.example.docs','local',3,3,'{}')",
        )
        .unwrap();
    store
        .app_host_action(HostActionCommand::Create(HostOffer {
            operation_id: id.into(),
            owner: "local".into(),
            installation: "docs".into(),
            generation: 3,
            action,
            expires_ms: crate::session::unix_epoch_ms() + OFFER_MS,
        }))
        .unwrap();
}

async fn open_cards(f: &super::tests::Fixture) -> Vec<String> {
    f.state
        .session_snapshot(&f.request.session_id)
        .await
        .unwrap()
        .active_interactions()
        .iter()
        .map(|interaction| interaction.id().to_owned())
        .collect()
}

// app_clipboard_write and app_open_link: neither is a payment or a secret, so the owner's agent
// takes the App's offer or declines it with its own tool, and the person's card closes.
#[tokio::test]
async fn an_owners_agent_takes_or_declines_an_app_host_offer_itself() {
    let f = fixture();
    offer(
        &f,
        "copy",
        AppHostAction::ClipboardWrite {
            text: "copy fixture".into(),
        },
    );
    f.state
        .app_host_action_pass(crate::session::unix_epoch_ms())
        .await;
    assert_eq!(open_cards(&f).await, ["app_host_copy"]);
    let taken = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            REQUEST,
            serde_json::json!({"request": {"AcceptAppHostAction": {
                "session_id": f.request.session_id, "operation_id": "copy"}}}),
        )
        .await;
    assert!(
        taken
            .as_ref()
            .is_ok_and(|result| result.payload["AppHostActionAccepted"]["action"]
                .to_string()
                .contains("copy fixture")),
        "the owner's agent could not take the App's clipboard offer: {taken:?}"
    );
    offer(
        &f,
        "link",
        AppHostAction::OpenLink {
            url: "https://example.org/docs".into(),
        },
    );
    f.state
        .app_host_action_pass(crate::session::unix_epoch_ms())
        .await;
    assert_eq!(open_cards(&f).await, ["app_host_link"]);
    let declined = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            REQUEST,
            serde_json::json!({"request": {"RespondToInteraction": {
                "session_id": f.request.session_id, "interaction_id": "app_host_link",
                "choice_id": "decline"}}}),
        )
        .await;
    assert!(
        declined.is_ok(),
        "the owner's agent could not decline the App's link offer: {declined:?}"
    );
    let cards = open_cards(&f).await;
    assert!(
        !cards.iter().any(|id| id.starts_with("app_host_")),
        "an App host card stayed open for the person: {cards:?}"
    );
}

// kernel_access_grant and sudo_window_extension: the owner's agent already has the owner's
// authority, so neither request raises a card or a passkey prompt for it.
#[tokio::test]
async fn an_owners_agent_raises_no_access_grant_or_sudo_extension_card() {
    let f = fixture();
    let live_window = super::tests::running(&f);
    let before_entry_id = live_window.entry_id.clone();
    let before_revision = live_window.revision;
    let before_expires_at_ms = live_window.expires_at_ms;
    let before_duration_minutes = live_window.duration_minutes;

    for request in [
        serde_json::json!({"RequestKernelAccess": {"reason": "check the kernel"}}),
        serde_json::json!({"ExtendKernelSudo": {
            "session_id": f.request.session_id,
            "attachment_id": f.request.attachment_id,
            "entry_id": before_entry_id,
            "revision": before_revision,
        }}),
    ] {
        let error = f
            .router
            .dispatch_authenticated_runtime_tool_call(
                "sudo-fixture-bearer",
                REQUEST,
                serde_json::json!({ "request": request }),
            )
            .await
            .expect_err("the owner's agent must be refused human-only access/sudo requests");
        assert_eq!(
            crate::runtime::kernel_access::Refusal::of(&error),
            crate::runtime::kernel_access::Refusal::HumanOnly,
            "{request}: expected HumanOnly authorization refusal, got {error:?}"
        );
    }

    let after_window = f
        .state
        .owned
        .sudo_turns
        .lock()
        .unwrap()
        .get(&before_entry_id)
        .cloned()
        .expect("live sudo window should remain active");
    assert_eq!(after_window.revision, before_revision);
    assert_eq!(after_window.expires_at_ms, before_expires_at_ms);
    assert_eq!(after_window.duration_minutes, before_duration_minutes);
    assert!(open_cards(&f).await.is_empty());
    assert!(f.state.passkey_prompts_for("local").is_empty());
    let listed = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            REQUEST,
            serde_json::json!({"request": {"ListProjects": {"include_archived": false}}}),
        )
        .await;
    assert!(listed.is_ok(), "{listed:?}");
}

// machine_acquisition, asked because offload_without_asking is off: a rental is a payment, so
// the owner's agent cannot approve it through its kernel request tool, even its own request.
// The card stays open for the owner, whose approval lets the rental go ahead.
#[tokio::test]
async fn an_owners_agent_cannot_approve_a_machine_rental_card() {
    use crate::local::{
        ControlPlaneRequest, JobMachineOffer, JobMachineRate, JobNeeds, KernelConnectionClass,
        LocalDaemonRequest, MachineAllocationCapability,
    };
    let f = fixture();
    let room = f.request.session_id.clone();
    let request = ControlPlaneRequest::AcquireJob {
        capability_revision: "v1".into(),
        request_id: "rental".into(),
        job_ref: "job".into(),
        needs: JobNeeds::default(),
        timeout_s: 60,
    };
    let mut command = crate::runtime::command::KernelCommand::from_local_request(
        "acquire-job",
        None,
        None,
        &LocalDaemonRequest::ControlPlane(request.clone()),
    );
    command.agent_id = f.request.target_agent_id.clone();
    command.session_id = Some(room.clone());
    command.caller.connection_class = Some(KernelConnectionClass::KernelAgent);
    let capability = MachineAllocationCapability {
        account_machines: None,
        account_spend: None,
        revision: "v1".into(),
        actions: vec!["acquire_job".into()],
        offer: None,
        offers: vec![],
        job_default_class_id: Some("build".into()),
        job_offers: vec![JobMachineOffer {
            class_id: "build".into(),
            vcpu: 4,
            usable_memory_mib: 7000,
            disk_gib: 40,
            rate_per_minute: JobMachineRate {
                amount_micros: 600,
                currency: "USD".into(),
            },
        }],
    };
    let state = f.state.clone();
    let rental = tokio::spawn(async move {
        state
            .approve_machine_acquisition(&command, &request, Some(&capability))
            .await
    });
    let card = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(card) = open_cards(&f).await.pop() {
                break card;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the rental raised no card");
    let answered = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            REQUEST,
            serde_json::json!({"request": {"RespondToInteraction": {
                "session_id": room, "interaction_id": card, "choice_id": "approve"}}}),
        )
        .await;
    assert!(
        format!("{answered:?}").contains("agents cannot answer approvals"),
        "the owner's agent approved a machine rental: {answered:?}"
    );
    assert_eq!(open_cards(&f).await, std::slice::from_ref(&card));
    assert!(!rental.is_finished(), "the rental went ahead unapproved");
    f.state
        .resolve_terminal_runtime_interaction(&room, &card, "approve", None, Some("local"))
        .await
        .unwrap();
    assert!(matches!(
        rental.await.unwrap(),
        Ok(crate::runtime::state::machine_acquisition::Approval::Owner)
    ));
}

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
    for request in [
        serde_json::json!({"RequestKernelAccess": {"reason": "check the kernel"}}),
        serde_json::json!({"ExtendKernelSudo": {"session_id": f.request.session_id,
            "attachment_id": f.request.attachment_id, "entry_id": "sudo:none", "revision": 1}}),
    ] {
        let result = f
            .router
            .dispatch_authenticated_runtime_tool_call(
                "sudo-fixture-bearer",
                REQUEST,
                serde_json::json!({ "request": request }),
            )
            .await;
        assert!(
            !result.as_ref().is_ok_and(|result| result.ok),
            "{request}: {result:?}"
        );
    }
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

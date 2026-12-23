//! A person has four cards of Apps at a time. Whatever ends one of them calls the pass that
//! shows the next, after the place is free; else an idle machine shows it seconds later.
use super::file_pick_revocation::seed_active_app_installation;
use super::*;
use crate::durable_state::app_host_actions::{HostActionCommand, HostOffer};
use crate::runtime::app_file_grant_broker::AppFolderGrantBroker;
use chariox_app_runtime::worker_peer::{BrokerCancellation, BrokerRequest};
use std::time::Duration;

struct Room {
    _worktree: crate::test_support::TestWorktree,
    runtime: KernelRuntimeState,
    store: crate::durable_state::DurableKernelStateStore,
    owner: String,
    session: String,
}

impl Room {
    async fn new(name: &str, installations: &[&str]) -> Self {
        let worktree = crate::test_support::TestWorktree::new(name);
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (session, _) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let owner = session.owner_user_id().to_owned();
        let store = app.durable_state_store();
        for installation in installations {
            seed_active_app_installation(&store, &owner, installation);
        }
        let app = Arc::new(Mutex::new(app));
        Self {
            _worktree: worktree,
            runtime: owned_runtime_state(&app).await,
            store,
            owner,
            session: session.id().to_owned(),
        }
    }

    fn cards(&self, prefix: &str) -> Vec<String> {
        self.runtime
            .owned
            .session_snapshot(&self.session)
            .unwrap()
            .active_interactions()
            .iter()
            .filter_map(|card| card.id().strip_prefix(prefix).map(str::to_owned))
            .collect()
    }

    fn decline(&self, card: &str) {
        self.runtime
            .owned
            .resolve_runtime_interaction(
                &self.session,
                card,
                "decline",
                None,
                Some(&self.owner),
                false,
            )
            .unwrap();
    }

    /// Runs a pass for every call, as the transport loop does, and never on its own.
    async fn shows_when_called(&self, prefix: &str, operation: &str) {
        tokio::time::timeout(Duration::from_millis(1_500), async {
            loop {
                self.runtime.wait_for_app_request().await;
                self.pass().await;
                if self.cards(prefix).iter().any(|id| id == operation) {
                    return;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no call showed {operation} within 1.5 s"));
    }

    async fn pass(&self) {
        let now_ms = crate::session::unix_epoch_ms();
        self.runtime.app_host_action_pass(now_ms).await;
        self.runtime.app_folder_request_pass().await;
    }

    async fn folder(&self, method: &str, params: serde_json::Value) -> serde_json::Value {
        let broker = AppFolderGrantBroker::new(
            self.store.clone(),
            self.runtime.app_control().folder_grants().clone(),
            self.owner.clone(),
            "docs".into(),
            1,
            Arc::new(tokio::sync::Semaphore::new(4)),
            true,
        );
        let (_signal, cancellation) = BrokerCancellation::fixture();
        broker
            .dispatch(BrokerRequest {
                id: "request".into(),
                method: method.into(),
                params,
                deadline: tokio::time::Instant::now() + Duration::from_secs(10),
                cancellation,
                callers: Vec::new(),
                open_calls: Vec::new(),
            })
            .await
            .unwrap()
    }

    async fn pick_folder(&self) -> String {
        let reply = self
            .folder(
                "host.pick_folder",
                serde_json::json!({ "reason": "Read your notes", "mode": "read_only" }),
            )
            .await;
        reply["operationId"].as_str().unwrap().to_owned()
    }
}

const FOLDER: &str = "app_folder_request_";
const LINK: &str = "app_host_";

#[tokio::test]
async fn an_answered_folder_card_makes_room_for_the_fifth_at_once() {
    let room = Room::new("card-places-folder", &["docs"]).await;
    let mut asked = Vec::new();
    for _ in 0..5 {
        asked.push(room.pick_folder().await);
    }
    room.runtime.wait_for_app_request().await;
    room.pass().await;
    let shown = room.cards(FOLDER);
    assert_eq!(shown.len(), 4, "four cards at a time");
    let fifth = asked.iter().find(|id| !shown.contains(id)).unwrap();
    room.decline(&format!("{FOLDER}{}", shown[0]));
    room.shows_when_called(FOLDER, fifth).await;
}

#[tokio::test]
async fn a_folder_question_the_app_takes_back_closes_at_once() {
    let room = Room::new("card-places-cancel", &["docs"]).await;
    let asked = room.pick_folder().await;
    room.runtime.wait_for_app_request().await;
    room.pass().await;
    assert_eq!(room.cards(FOLDER), [asked.as_str()]);
    room.folder(
        "host.pick_folder_cancel",
        serde_json::json!({ "operationId": asked }),
    )
    .await;
    tokio::time::timeout(
        Duration::from_millis(1_500),
        room.runtime.wait_for_app_request(),
    )
    .await
    .expect("taking the question back calls the pass");
    room.pass().await;
    assert!(room.cards(FOLDER).is_empty());
}

#[tokio::test]
async fn an_answered_link_card_makes_room_for_the_fifth_at_once() {
    let apps = ["one", "two", "three", "four", "five"];
    let room = Room::new("card-places-link", &apps).await;
    for app in apps {
        room.store
            .app_host_action(HostActionCommand::Create(HostOffer {
                operation_id: format!("link-{app}"),
                owner: room.owner.clone(),
                installation: app.into(),
                generation: 1,
                action: crate::local::AppHostAction::OpenLink {
                    url: "https://example.org/a".into(),
                },
                expires_ms: crate::session::unix_epoch_ms() + 300_000,
            }))
            .unwrap();
    }
    room.runtime.wait_for_app_request().await;
    room.pass().await;
    let shown = room.cards(LINK);
    assert_eq!(shown.len(), 4, "four cards at a time");
    let fifth = apps
        .iter()
        .map(|app| format!("link-{app}"))
        .find(|id| !shown.contains(id))
        .unwrap();
    room.decline(&format!("{LINK}{}", shown[0]));
    room.shows_when_called(LINK, &fifth).await;
}

/// A person who has an App open is asked outside any Room. The folder question is the one card with
/// a typed answer, and it was refused there: the App waited for a question nobody saw.
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
#[tokio::test]
async fn a_folder_asked_for_by_an_open_app_shows_outside_any_room_and_is_answered_there() {
    use crate::local::{AppFolderAccessMode, GrantAppFolderRequest};
    let room = Room::new("card-folder-outside-room", &["docs"]).await;
    let binding = crate::runtime::app_views::AppViewBinding {
        owner: room.owner.clone(),
        installation: "docs".into(),
        generation: 1,
        logical_tab: None,
        panel: Default::default(),
    };
    room.runtime
        .app_control()
        .user_views()
        .open(&room.owner, binding, "a")
        .unwrap();
    let shown = || room.runtime.owned.user_domain_interactions(&room.owner);

    let declined = room.pick_folder().await;
    room.pass().await;
    let cards = shown();
    assert_eq!(cards.len(), 1, "the person is asked once");
    assert_eq!(cards[0].id(), format!("{FOLDER}{declined}"));
    assert_eq!(cards[0].installation_id(), Some("docs"));
    assert_eq!(
        cards[0].custom_choice().map(|choice| choice.id()),
        Some("approve_folder")
    );
    assert!(room.cards(FOLDER).is_empty(), "no Room shows it, too");
    // The path goes by its own request; a bare "approve" names no folder and settles nothing.
    let answer = |card: String, choice: &'static str| {
        let (runtime, owner) = (room.runtime.clone(), room.owner.clone());
        async move {
            runtime
                .resolve_terminal_runtime_interaction("", &card, choice, None, Some(&owner))
                .await
        }
    };
    assert!(answer(format!("{FOLDER}{declined}"), "approve_folder")
        .await
        .is_err());
    assert_eq!(shown().len(), 1);
    answer(format!("{FOLDER}{declined}"), "decline")
        .await
        .unwrap();
    assert!(shown().is_empty());
    let folders = room.runtime.app_control().folder_grants().clone();
    tokio::time::timeout(Duration::from_secs(5), async {
        while folders.is_request_pending(&declined).unwrap() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Decline reaches the App's request");

    let granted = room.pick_folder().await;
    room.pass().await;
    assert_eq!(shown().len(), 1);
    let folder = tempfile::tempdir().unwrap();
    let grant = |path: String| {
        let request = GrantAppFolderRequest {
            installation_id: "docs".into(),
            operation_id: Some(granted.clone()),
            path,
            mode: AppFolderAccessMode::ReadOnly,
        };
        room.runtime
            .grant_app_folder(room.owner.clone(), "docs".into(), true, request)
    };
    assert!(grant("not/a/full/path".into()).await.is_err());
    assert_eq!(shown().len(), 1, "a path it does not take leaves the card");
    grant(folder.path().to_str().unwrap().to_owned())
        .await
        .unwrap();
    assert!(shown().is_empty(), "the answered question is gone at once");
    assert!(!folders.is_request_pending(&granted).unwrap());
}

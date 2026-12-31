// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 3229: an App never gets more rights without its owner's yes, whichever way its update starts.
use super::*;
use crate::durable_state::app_installation_operations::InstallPhase;
use crate::local::{
    PasskeyPrompt, RespondToInteractionRequest, StoreInstallStep, UninstallAppRequest,
};
use chariox_app_runtime::installation::CapabilityDecision;
use serde_json::json;

const APP: &str = "com.example.rights.app";
const OTHER: &str = "com.example.other.app";

type Release = (String, String, Vec<u8>);

/// A Store whose newest releases a test changes, and a kernel with Apps installed from it.
struct Shop {
    releases: Arc<Mutex<Vec<Release>>>,
    stop: Arc<AtomicBool>,
    config: DaemonConfig,
    runtime: KernelRuntimeState,
    publisher: TrustedPublisher,
    owner: String,
}

impl Drop for Shop {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        Self::forget_catalog();
    }
}

impl Shop {
    fn forget_catalog() {
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    fn new() -> Self {
        let signing = SigningKey::from_bytes(&[108u8; 32]);
        let publisher = TrustedPublisher {
            publisher_id: "pub-question-test".into(),
            key_id: "k1".into(),
            public_key: signing.verifying_key(),
        };
        let releases: Arc<Mutex<Vec<Release>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let (served, stopped) = (Arc::clone(&releases), Arc::clone(&stop));
        std::thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut buffer = [0u8; 4096];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
                let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
                let releases = served.lock().unwrap().clone();
                let catalog = Self::catalog(&releases);
                let body = match path.as_str() {
                    "/v1/catalog.json" => catalog,
                    "/v1/catalog.sig" => base64::engine::general_purpose::STANDARD
                        .encode(signing.sign(&catalog).to_bytes())
                        .into_bytes(),
                    package => releases
                        .iter()
                        .find(|(app, version, _)| package.contains(&format!("/{app}/{version}/")))
                        .map(|(_, _, bytes)| bytes.clone())
                        .unwrap_or_default(),
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        let mut config = DaemonConfig::for_tests();
        config.user_config.store = UserStoreConfig {
            url: Some(format!("http://{addr}")),
            publisher_id: Some(publisher.publisher_id.clone()),
            key_id: Some(publisher.key_id.clone()),
            public_key_base64: Some(
                base64::engine::general_purpose::STANDARD.encode(publisher.public_key.to_bytes()),
            ),
        };
        let runtime = build_store_test_runtime(&config);
        let owner = runtime.kernel_owner_user_id();
        Self {
            releases,
            stop,
            config,
            runtime,
            publisher,
            owner,
        }
    }

    /// Signed again for each request, so its times stay the same for one state of the Store.
    fn catalog(releases: &[Release]) -> Vec<u8> {
        let hour = 3_600_000;
        let now = crate::session::unix_epoch_ms() / hour * hour;
        let publisher = json!({"id": "pub-question-test", "name": "Question Test", "key_id": "k1"});
        let apps: Vec<_> = releases
            .iter()
            .map(|(app, version, bytes)| {
                json!({
                    "app_id": app, "display_name": app, "summary": version, "description": version,
                    "category": "Productivity", "version": version, "publisher": publisher,
                    "min_kernel_protocol": 1, "required_features": [], "runtime_engine": "wasm",
                    "package_url": format!("/v1/packages/{app}/{version}/app.chariox-app"),
                    "package_sha256": format!("sha256:{:x}", Sha256::digest(bytes)),
                    "package_bytes": bytes.len() as u64
                })
            })
            .collect();
        serde_json::to_vec(&json!({
            "schema": STORE_CATALOG_SCHEMA, "generated_at_ms": now - 1_000,
            "expires_at_ms": now + 24 * hour, "publisher": publisher, "apps": apps
        }))
        .unwrap()
    }

    fn package(&self, app: &str, version: &str, rights: serde_json::Value) -> Vec<u8> {
        crate::runtime::app_package_preparation::test_package::archive_signed(
            108,
            app,
            version,
            json!({"id": self.publisher.publisher_id, "keyId": self.publisher.key_id, "name": "Question Test"}),
            rights,
        )
    }

    fn install(&self, app: &str, rights: serde_json::Value) {
        row2350_install_release(
            self.runtime.durable_state_store(),
            &self.owner,
            app,
            &self.package(app, "1.0.0", rights),
            &self.publisher,
            Some(AcquisitionSource::Library),
            &format!("init-{app}"),
        );
    }

    /// The installed App was built for an older contract: this kernel can no longer run it.
    fn install_too_old_to_run(&self, app: &str, rights: serde_json::Value) {
        self.install(app, rights.clone());
        let old = crate::runtime::app_package_preparation::test_package::archive_for_contract(
            2,
            108,
            app,
            "1.0.0",
            json!({"id": self.publisher.publisher_id, "keyId": self.publisher.key_id, "name": "Question Test"}),
            rights,
        );
        let store = self.runtime.durable_state_store();
        row2350_replace_with_old_release(store, app, &old);
        assert!(store.active_app_needs_update(&self.owner, app));
    }

    /// The Store now offers this release of the App.
    fn publish(&self, app: &str, version: &str, rights: serde_json::Value) {
        let package = self.package(app, version, rights);
        let mut releases = self.releases.lock().unwrap();
        releases.retain(|(id, _, _)| id != app);
        releases.push((app.into(), version.into(), package));
    }

    /// The kernel's own Store check, as it runs every hour, until the installs it began have moved on.
    async fn check(&self) {
        Self::forget_catalog();
        auto_update_store_apps(&self.config, &self.runtime, &self.owner, true).await;
        self.settle().await;
    }

    /// Lets the installs that have begun move on as far as they can without an answer.
    async fn settle(&self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut rounds = 0;
        while rounds < 20 || (self.is_undecided() && Instant::now() < deadline) {
            rounds += 1;
            self.runtime
                .app_control()
                .installs()
                .pump(&self.runtime)
                .await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// An install has begun and is not decided yet, or its question is not on the owner's screen yet.
    fn is_undecided(&self) -> bool {
        let cards = self.cards();
        self.runtime
            .app_control()
            .store_installs()
            .read(self.runtime.durable_state_store(), &self.owner)
            .iter()
            .any(|install| match install.step {
                StoreInstallStep::Downloading
                | StoreInstallStep::Checking
                | StoreInstallStep::Preparing => true,
                StoreInstallStep::AwaitingApproval => !cards.iter().any(|card| {
                    card.app_install
                        .as_ref()
                        .is_some_and(|asked| asked.request_id == install.request_id)
                }),
                _ => false,
            })
    }

    /// The kernel starts and finds this release of the App shipped with it.
    async fn start_with_built_in(&self, version: &str, rights: serde_json::Value) {
        let shipped = crate::test_support::TestTempDir::new("question-built-in");
        let archive = shipped.path().join("app.chariox-app");
        std::fs::write(&archive, self.package(APP, version, rights)).unwrap();
        let pin = json!({
            "publisher_id": self.publisher.publisher_id,
            "key_id": self.publisher.key_id,
            "public_key_base64": base64::engine::general_purpose::STANDARD
                .encode(self.publisher.public_key.to_bytes()),
        });
        std::fs::write(archive.with_extension("publisher.json"), pin.to_string()).unwrap();
        crate::runtime::builtin_apps::install_builtin_apps_in(
            shipped.path(),
            self.runtime.durable_state_store().clone(),
            self.runtime.app_control().clone(),
            self.owner.clone(),
            tokio::runtime::Handle::current(),
        )
        .await;
        self.settle().await;
    }

    /// The installation of this approved update fails, as with a full disk.
    fn fails(&self, request: &str) {
        let store = self.runtime.durable_state_store();
        let deadline = Instant::now() + Duration::from_secs(20);
        while self.operation(request).phase != InstallPhase::Failed {
            assert!(Instant::now() < deadline, "{:?}", self.operation(request));
            let _ = store.fail_app_install(
                &self.owner,
                request,
                "app_start_failed",
                crate::runtime::app_operation_budget::AppOperationBudget::from_supervisor(|| false),
            );
        }
    }

    /// Whatever this kernel began last for the App fails.
    fn fail_newest(&self) {
        let newest = self
            .runtime
            .app_control()
            .store_installs()
            .read(self.runtime.durable_state_store(), &self.owner)
            .into_iter()
            .rfind(|install| install.app_id == APP)
            .expect("an update that began");
        self.fails(&newest.request_id);
    }

    /// An agent of the owner in a Room, in a turn the owner began and, for `guest`, a guest wrote in too.
    async fn agent_in_a_turn(&self, guest: bool) -> StoreAgent {
        let name = format!("question-{guest}");
        let mut app = self.runtime.app.lock().await;
        let workspace = crate::test_support::test_workspace_root()
            .display()
            .to_string();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                &workspace, &workspace,
            ))
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                &name,
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            format!("run-{name}"),
            session.id().to_owned(),
            Some(agent.id().to_owned()),
            "opencode".to_string(),
        );
        run.set_runtime_mcp_auth_token(Some(name.clone()));
        app.providers_mut().insert_run_for_test(run);
        app.prompt_owner_submit_prepared_prompt(
            session.id(),
            crate::session::PromptQueueItem::new(
                format!("prompt-{name}"),
                attachment.id(),
                agent.id(),
                "Update that App",
                crate::session::PromptStatus::Queued,
            ),
            false,
        )
        .unwrap();
        drop(app);
        if guest {
            self.runtime
                .note_someone_writes(
                    session.id(),
                    agent.id(),
                    Ok((crate::session::PromptWriter::Guest, None)),
                )
                .unwrap();
        }
        StoreAgent { token: name }
    }

    fn cards(&self) -> Vec<PasskeyPrompt> {
        self.runtime.passkey_prompts_for(&self.owner)
    }

    fn new_rights(card: &PasskeyPrompt) -> Vec<String> {
        crate::durable_state::app_installation_operations::new_rights_of(
            &card
                .app_install
                .as_ref()
                .expect("an App approval card")
                .review,
        )
    }

    async fn press(&self, card: &PasskeyPrompt, choice: &str) {
        self.runtime
            .resolve_terminal_runtime_interaction(
                &card.session_id,
                &card.interaction_id,
                choice,
                None,
                Some(&self.owner),
            )
            .await
            .unwrap();
    }

    async fn answer(&self, card: &PasskeyPrompt, choice: &str) {
        self.press(card, choice).await;
        let request = &card.app_install.as_ref().unwrap().request_id;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let operation = self.operation(request);
            if operation.approved || !matches!(operation.phase, InstallPhase::AwaitingApproval) {
                return;
            }
            assert!(Instant::now() < deadline, "no decision: {operation:?}");
            self.runtime
                .app_control()
                .installs()
                .pump(&self.runtime)
                .await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn operation(&self, request: &str) -> InstallOperation {
        self.runtime
            .durable_state_store()
            .first_app_install_status(&self.owner, request)
            .unwrap()
    }

    /// Who approved the newest update of this App: `None` while nobody has.
    fn approved_by(&self, app: &str) -> Option<String> {
        let journal = self
            .runtime
            .durable_state_store()
            .app_installation_journal(&self.owner, app)
            .unwrap();
        match &journal.first()?.decision {
            CapabilityDecision::Approved { approval } if journal.len() > 1 => {
                Some(approval.authority_ref.clone())
            }
            _ => None,
        }
    }

    fn installed_version(&self, app: &str) -> String {
        self.runtime
            .durable_state_store()
            .get_app_installation(&self.owner, app)
            .unwrap()
            .active
            .expect("the installed release stays active")
            .release
            .version
    }

    fn command(&self, request: &LocalDaemonRequest) -> KernelCommand {
        let mut command = KernelCommand::from_local_request("question-test", None, None, request);
        command.caller.user_id = Some(self.owner.clone());
        command
    }

    /// Pressing Update, and `chariox.store.install` of an agent: the same Store request.
    async fn press_update(&self, version: &str, request_id: &str) -> AppInstallOperationSummary {
        let install = StoreRequest::Install {
            app_id: APP.into(),
            version: Some(version.into()),
            request_id: request_id.into(),
            session_id: None,
        };
        let command = self.command(&LocalDaemonRequest::Store(install.clone()));
        Self::forget_catalog();
        match execute(&self.config, &self.runtime, &command, &install)
            .await
            .unwrap()
        {
            LocalDaemonResponse::Store {
                result: StoreResponse::InstallStarted { operation },
            } => *operation,
            other => panic!("{other:?}"),
        }
    }
}

/// An agent with the Store tools of its Room.
struct StoreAgent {
    token: String,
}

impl StoreAgent {
    async fn try_install(
        &self,
        shop: &Shop,
        app: &str,
        request_id: &str,
    ) -> Result<serde_json::Value, DaemonError> {
        Shop::forget_catalog();
        dispatch_store_tool(
            &shop.runtime,
            &self.token,
            "chariox.store.install",
            json!({"app_id": app, "request_id": request_id}),
        )
        .await
        .map(|result| result.payload["Store"]["result"]["operation"].clone())
    }

    async fn install(&self, shop: &Shop, app: &str, request_id: &str) -> serde_json::Value {
        self.try_install(shop, app, request_id).await.unwrap()
    }
}

fn reads() -> serde_json::Value {
    json!({"clipboard": ["read"]})
}
fn reads_and_writes() -> serde_json::Value {
    json!({"clipboard": ["read", "write"]})
}

#[tokio::test(flavor = "multi_thread")]
async fn more_rights_ask_once_name_only_what_is_new_and_hold_back_nothing_else() {
    let shop = Shop::new();
    shop.install(APP, reads());
    shop.install(OTHER, reads());
    shop.publish(APP, "1.1.0", reads_and_writes());
    shop.publish(OTHER, "1.1.0", reads());
    shop.check().await;

    let cards = shop.cards();
    assert_eq!(cards.len(), 1, "one question: {cards:?}");
    assert_eq!(Shop::new_rights(&cards[0]), ["Write to your clipboard"]);
    assert_eq!(shop.approved_by(APP), None);
    assert_eq!(shop.installed_version(APP), "1.0.0");
    let installed = shop
        .runtime
        .durable_state_store()
        .get_app_installation(&shop.owner, APP)
        .unwrap();
    assert!(!installed.admission_paused, "the old version goes on");
    // The other App asked for nothing new: it does not wait for this answer.
    assert_eq!(
        shop.approved_by(OTHER).as_deref(),
        Some("kernel_approved_authority")
    );
    // The page shows the same words where the App or its Update button is.
    let progress = shop
        .runtime
        .app_control()
        .store_installs()
        .read(shop.runtime.durable_state_store(), &shop.owner)
        .into_iter()
        .find(|install| install.app_id == APP)
        .unwrap();
    assert_eq!(
        progress.step,
        crate::local::StoreInstallStep::AwaitingApproval
    );
    assert_eq!(progress.new_rights, ["Write to your clipboard"]);
    // A kernel that starts again has the question without its own memory of the install.
    let after_restart =
        progress::StoreInstalls::default().read(shop.runtime.durable_state_store(), &shop.owner);
    assert_eq!(after_restart.len(), 1);
    assert_eq!(after_restart[0].request_id, progress.request_id);
    assert_eq!(after_restart[0].new_rights, progress.new_rights);

    shop.check().await;
    let again = shop.cards();
    assert_eq!(again.len(), 1, "not asked twice");
    assert_eq!(again[0].interaction_id, cards[0].interaction_id);
}

/// A kernel that starts runs both checks at once: the one for Apps it can no longer run and the
/// regular Store check. Whichever comes first, the owner sees one question and no failed update.
#[tokio::test(flavor = "multi_thread")]
async fn both_checks_of_a_starting_kernel_ask_once_about_an_app_that_cannot_run() {
    for round in 0..3 {
        let shop = Shop::new();
        shop.install_too_old_to_run(APP, reads());
        shop.publish(APP, "1.1.0", reads_and_writes());
        Shop::forget_catalog();
        tokio::join!(
            auto_update_incompatible_apps(&shop.config, &shop.runtime, &shop.owner),
            shop.check(),
            auto_update_incompatible_apps(&shop.config, &shop.runtime, &shop.owner),
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        while shop.cards().is_empty() {
            assert!(Instant::now() < deadline, "round {round}: no question");
            shop.runtime
                .app_control()
                .installs()
                .pump(&shop.runtime)
                .await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let cards = shop.cards();
        assert_eq!(cards.len(), 1, "round {round}: {cards:?}");
        assert_eq!(Shop::new_rights(&cards[0]), ["Write to your clipboard"]);
        let progress: Vec<_> = shop
            .runtime
            .app_control()
            .store_installs()
            .read(shop.runtime.durable_state_store(), &shop.owner)
            .into_iter()
            .map(|install| (install.step, install.failure, install.new_rights))
            .collect();
        assert_eq!(
            progress,
            [(
                crate::local::StoreInstallStep::AwaitingApproval,
                None,
                vec!["Write to your clipboard".to_owned()]
            )],
            "round {round}"
        );
        assert_eq!(shop.installed_version(APP), "1.0.0");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_or_fewer_rights_install_without_a_question() {
    for rights in [reads(), json!({})] {
        let shop = Shop::new();
        shop.install(APP, reads());
        shop.publish(APP, "1.1.0", rights);
        shop.check().await;
        assert!(shop.cards().is_empty());
        assert_eq!(
            shop.approved_by(APP).as_deref(),
            Some("kernel_approved_authority")
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_says_yes_in_the_inbox() {
    let shop = Shop::new();
    shop.install(APP, reads());
    shop.publish(APP, "1.1.0", reads_and_writes());
    shop.check().await;
    let card = shop.cards().remove(0);
    shop.answer(&card, "approve").await;
    assert_eq!(
        shop.approved_by(APP).as_deref(),
        Some("kernel_operation_human")
    );
    assert!(shop.cards().is_empty());
}

/// What a person may press here, an agent of theirs may answer.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_of_the_owner_may_answer_the_question() {
    let shop = Shop::new();
    shop.install(APP, reads());
    shop.publish(APP, "1.1.0", reads_and_writes());
    shop.check().await;
    let card = shop.cards().remove(0);
    assert!(!shop
        .runtime
        .reach_answer_person_only(&RespondToInteractionRequest {
            session_id: card.session_id.clone(),
            interaction_id: card.interaction_id.clone(),
            choice_id: "approve".into(),
            custom_reply: None,
            username: None,
            passkey: None,
            passkey_remember_minutes: None,
            files: None,
        }));
}

#[tokio::test(flavor = "multi_thread")]
async fn update_pressed_in_the_store_or_in_the_place_of_the_app_answers_the_open_question() {
    let shop = Shop::new();
    shop.install(APP, reads());
    shop.publish(APP, "1.1.0", reads_and_writes());
    shop.check().await;
    let card = shop.cards().remove(0);
    let asked = card.app_install.as_ref().unwrap().request_id.clone();
    let started = shop.press_update("1.1.0", "pressed").await;
    assert_eq!(
        started.request_id, asked,
        "the same update goes on, not a second one"
    );
    shop.check().await;
    assert!(shop.cards().is_empty(), "the Inbox has nothing left to ask");
    assert_eq!(
        shop.approved_by(APP).as_deref(),
        Some("kernel_operation_human")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn not_now_stays_for_this_version_and_the_next_one_asks_anew() {
    let shop = Shop::new();
    shop.install(APP, reads());
    shop.publish(APP, "1.1.0", reads_and_writes());
    shop.check().await;
    let card = shop.cards().remove(0);
    shop.answer(&card, "decline").await;
    assert_eq!(
        shop.operation(&card.app_install.as_ref().unwrap().request_id)
            .phase,
        InstallPhase::Cancelled
    );
    for _ in 0..2 {
        shop.check().await;
        assert!(shop.cards().is_empty(), "the answer stands");
    }
    assert_eq!(shop.installed_version(APP), "1.0.0");
    shop.publish(APP, "1.2.0", reads_and_writes());
    shop.check().await;
    assert_eq!(shop.cards().len(), 1, "another version is another question");
}

/// The kernel stops in the moment after the answer, before its next pass over the installs.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_given_right_before_the_kernel_stops_is_kept() {
    for (choice, approved, phase) in [
        ("decline", false, InstallPhase::Cancelled),
        ("approve", true, InstallPhase::AwaitingApproval),
    ] {
        let shop = Shop::new();
        shop.install(APP, reads());
        shop.publish(APP, "1.1.0", reads_and_writes());
        shop.check().await;
        let card = shop.cards().remove(0);
        let passes = shop.runtime.transport_runtime_pump_change_sequence();
        shop.press(&card, choice).await;
        assert_ne!(
            shop.runtime.transport_runtime_pump_change_sequence(),
            passes,
            "the answer asks for a pass at once"
        );
        let installs = shop.runtime.app_control().installs().clone();
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || installs.shutdown_blocking(handle))
            .await
            .unwrap();
        let operation = shop.operation(&card.app_install.as_ref().unwrap().request_id);
        assert_eq!((operation.approved, operation.phase), (approved, phase));
        let open = shop
            .runtime
            .durable_state_store()
            .app_update_questions(&shop.owner)
            .unwrap()
            .into_iter()
            .filter(|question| question.open)
            .count();
        assert_eq!(open, 0, "{choice}: nothing is left to ask");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newer_version_takes_the_place_of_an_unanswered_question() {
    let shop = Shop::new();
    shop.install(APP, reads());
    shop.publish(APP, "1.1.0", reads_and_writes());
    shop.check().await;
    let first = shop.cards().remove(0);
    shop.publish(
        APP,
        "1.2.0",
        json!({"clipboard": ["read"], "externalFiles": ["user_folder"]}),
    );
    shop.check().await;
    let cards = shop.cards();
    assert_eq!(cards.len(), 1, "one question per App: {cards:?}");
    assert_ne!(cards[0].interaction_id, first.interaction_id);
    assert_eq!(Shop::new_rights(&cards[0]), ["Open a folder you choose"]);
    // The next version needs nothing more: it installs by itself and the question goes.
    shop.publish(APP, "1.3.0", reads());
    shop.check().await;
    assert!(shop.cards().is_empty());
    assert_eq!(
        shop.approved_by(APP).as_deref(),
        Some("kernel_approved_authority")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_app_takes_its_question_with_it() {
    let shop = Shop::new();
    shop.install(APP, reads());
    shop.publish(APP, "1.1.0", reads_and_writes());
    shop.check().await;
    let card = shop.cards().remove(0);
    let remove = LocalDaemonRequest::UninstallApp(UninstallAppRequest {
        installation_id: APP.into(),
        expected_generation: "1".into(),
        delete_data: false,
    });
    let response = shop
        .runtime
        .app_control_response(shop.owner.clone(), shop.owner.clone(), APP.into(), remove)
        .await;
    assert!(
        shop.runtime
            .durable_state_store()
            .get_app_installation(&shop.owner, APP)
            .unwrap()
            .active
            .is_none(),
        "removed: {response:?}"
    );
    assert!(shop.cards().is_empty(), "no question about a removed App");
    assert_eq!(
        shop.operation(&card.app_install.as_ref().unwrap().request_id)
            .phase,
        InstallPhase::Cancelled
    );
    shop.check().await;
    assert!(shop.cards().is_empty());
}

/// "Try again" in Settings, after an update of the kernel failed: the press is no yes to rights it
/// does not name. The question comes, and the owner's Update there is the one answer.
#[tokio::test(flavor = "multi_thread")]
async fn try_again_asks_about_new_rights_and_update_there_is_the_one_answer() {
    let shop = Shop::new();
    shop.install(APP, reads());
    shop.publish(APP, "1.1.0", reads_and_writes());
    let retried = shop
        .press_update("1.1.0", "store-auto-update-retry-1")
        .await;
    shop.settle().await;
    assert_eq!(
        shop.approved_by(APP),
        None,
        "nobody said yes to more rights"
    );
    let cards = shop.cards();
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert_eq!(Shop::new_rights(&cards[0]), ["Write to your clipboard"]);
    assert_eq!(shop.installed_version(APP), "1.0.0");

    // Pressed again it stays the same question, unanswered.
    let again = shop
        .press_update("1.1.0", "store-auto-update-retry-2")
        .await;
    assert_eq!(again.request_id, retried.request_id);
    shop.settle().await;
    assert_eq!(shop.approved_by(APP), None);
    assert_eq!(shop.cards().len(), 1);

    // Update, beside the named rights.
    shop.press_update("1.1.0", "pressed-in-settings").await;
    shop.check().await;
    assert!(shop.cards().is_empty(), "no second question");
    assert_eq!(
        shop.approved_by(APP).as_deref(),
        Some("kernel_operation_human")
    );
}

/// The Store has a newer version by the time "Try again" is pressed, and it wants more.
#[tokio::test(flavor = "multi_thread")]
async fn try_again_with_the_same_rights_goes_on_without_a_question() {
    let shop = Shop::new();
    shop.install(APP, reads());
    shop.publish(APP, "1.1.0", reads());
    shop.press_update("1.1.0", "store-auto-update-retry-1")
        .await;
    shop.settle().await;
    assert!(shop.cards().is_empty());
    assert_eq!(
        shop.approved_by(APP).as_deref(),
        Some("kernel_approved_authority")
    );
}

/// The owner said yes and the installation failed: the kernel tries again without asking.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_whose_installation_fails_stays_for_this_version_and_these_rights() {
    for in_the_inbox in [true, false] {
        let shop = Shop::new();
        shop.install(APP, reads());
        shop.publish(APP, "1.1.0", reads_and_writes());
        let request = if in_the_inbox {
            shop.check().await;
            let card = shop.cards().remove(0);
            shop.answer(&card, "approve").await;
            card.app_install.as_ref().unwrap().request_id.clone()
        } else {
            shop.press_update("1.1.0", "pressed-in-the-store").await;
            shop.settle().await;
            "pressed-in-the-store".into()
        };
        shop.fails(&request);
        for _ in 0..2 {
            shop.check().await;
            assert!(shop.cards().is_empty(), "not asked again: {in_the_inbox}");
        }
        assert_eq!(
            shop.approved_by(APP).as_deref(),
            Some("kernel_operation_human"),
            "the second try began by itself: {in_the_inbox}"
        );
        shop.fail_newest();
        // Another version with other rights is another question.
        shop.publish(
            APP,
            "1.2.0",
            json!({"clipboard": ["read", "write"], "externalFiles": ["user_folder"]}),
        );
        shop.check().await;
        let cards = shop.cards();
        assert_eq!(cards.len(), 1, "{cards:?}");
        assert!(Shop::new_rights(&cards[0]).contains(&"Open a folder you choose".to_owned()));
    }
}

/// A built-in App whose newer release came from the Store: the older one this kernel ships does not
/// take its place at the next start, and the owner's yes to its rights stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_built_in_app_newer_than_the_shipped_one_is_left_alone() {
    let shop = Shop::new();
    shop.install(APP, reads_and_writes());
    for _ in 0..2 {
        shop.start_with_built_in("0.9.0", reads()).await;
        assert!(shop.cards().is_empty());
        assert_eq!(shop.approved_by(APP), None, "nothing was installed over it");
        assert_eq!(shop.installed_version(APP), "1.0.0");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_built_in_app_that_wants_more_rights_asks_once_and_the_answer_stays() {
    let shop = Shop::new();
    shop.install(APP, reads());
    shop.start_with_built_in("1.1.0", reads_and_writes()).await;
    let cards = shop.cards();
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert_eq!(Shop::new_rights(&cards[0]), ["Write to your clipboard"]);
    assert_eq!(shop.approved_by(APP), None);
    assert_eq!(shop.installed_version(APP), "1.0.0");
    // Another start, or an older kernel, asks nothing more.
    for version in ["1.1.0", "1.0.5"] {
        shop.start_with_built_in(version, reads_and_writes()).await;
        let again = shop.cards();
        assert_eq!(again.len(), 1, "{version}");
        assert_eq!(again[0].interaction_id, cards[0].interaction_id);
    }
    shop.answer(&cards[0], "decline").await;
    for _ in 0..2 {
        shop.start_with_built_in("1.1.0", reads_and_writes()).await;
        assert!(shop.cards().is_empty(), "the answer stands");
    }
    assert_eq!(shop.approved_by(APP), None);
    // The next release asks for its own, and the yes to it survives a failed installation.
    let more = json!({"clipboard": ["read"], "externalFiles": ["user_folder"]});
    shop.start_with_built_in("1.2.0", more.clone()).await;
    let card = shop.cards().remove(0);
    assert_eq!(Shop::new_rights(&card), ["Open a folder you choose"]);
    shop.answer(&card, "approve").await;
    shop.fails(&card.app_install.as_ref().unwrap().request_id);
    shop.start_with_built_in("1.2.0", more).await;
    assert!(shop.cards().is_empty(), "not asked again");
    assert_eq!(
        shop.approved_by(APP).as_deref(),
        Some("kernel_operation_human")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newer_shipped_release_takes_the_place_of_an_unanswered_question() {
    let shop = Shop::new();
    shop.install(APP, reads());
    shop.start_with_built_in("1.1.0", reads_and_writes()).await;
    let first = shop.cards().remove(0);
    let more = json!({"clipboard": ["read"], "externalFiles": ["user_folder"]});
    shop.start_with_built_in("1.2.0", more).await;
    let cards = shop.cards();
    assert_eq!(cards.len(), 1, "one question per App: {cards:?}");
    assert_ne!(cards[0].interaction_id, first.interaction_id);
    // The next one needs nothing more: it installs by itself.
    shop.start_with_built_in("1.3.0", reads()).await;
    assert!(shop.cards().is_empty());
    assert_eq!(
        shop.approved_by(APP).as_deref(),
        Some("kernel_approved_authority")
    );
}

/// The installed built-in App cannot run on this kernel: the page has what its place needs to ask.
#[tokio::test(flavor = "multi_thread")]
async fn a_built_in_app_that_cannot_run_is_asked_about_in_its_place() {
    let shop = Shop::new();
    shop.install_too_old_to_run(APP, reads());
    shop.start_with_built_in("1.1.0", reads_and_writes()).await;
    assert_eq!(shop.cards().len(), 1);
    let progress: Vec<_> = shop
        .runtime
        .app_control()
        .store_installs()
        .read(shop.runtime.durable_state_store(), &shop.owner)
        .into_iter()
        .map(|install| (install.app_id, install.step, install.new_rights))
        .collect();
    assert_eq!(
        progress,
        [(
            APP.to_owned(),
            crate::local::StoreInstallStep::AwaitingApproval,
            vec!["Write to your clipboard".to_owned()]
        )]
    );
}

/// An agent of the owner installs from the Store in a turn a guest wrote in: the owner is asked, and an
/// open question of theirs stays open.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_a_guest_wrote_in_never_says_yes_for_the_owner() {
    let shop = Shop::new();
    shop.install(APP, reads());
    shop.publish(APP, "1.1.0", reads_and_writes());
    shop.publish(OTHER, "1.0.0", reads());
    shop.check().await;
    let open = shop.cards().remove(0);
    let agent = shop.agent_in_a_turn(true).await;
    let answered = agent.install(&shop, APP, "guest-1").await;
    assert_eq!(answered["phase"], "awaiting_approval", "{answered}");
    shop.settle().await;
    assert_eq!(shop.approved_by(APP), None, "the guest's word is no yes");
    let cards = shop.cards();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].interaction_id, open.interaction_id);
    assert_eq!(shop.installed_version(APP), "1.0.0");

    // An App that is not there yet asks as well.
    let first = agent.install(&shop, OTHER, "guest-2").await;
    assert_eq!(first["phase"], "awaiting_approval", "{first}");
    shop.settle().await;
    assert_eq!(shop.cards().len(), 2);

    // After "Not now" the guest cannot bring the question back.
    shop.answer(&open, "decline").await;
    let refused = agent.try_install(&shop, APP, "guest-3").await.unwrap_err();
    assert!(refused.to_string().contains("Not now"), "{refused}");
    shop.settle().await;
    assert_eq!(shop.approved_by(APP), None);

    // In a turn of the owner's own the same request is their yes.
    let own = shop.agent_in_a_turn(false).await;
    own.install(&shop, APP, "own-1").await;
    shop.settle().await;
    assert!(shop.approved_by(APP).is_some());
}

/// Nobody asked before the guest did: the update itself asks, once.
#[tokio::test(flavor = "multi_thread")]
async fn an_update_begun_in_a_guests_turn_asks_the_owner_first() {
    let shop = Shop::new();
    shop.install(APP, reads());
    shop.publish(APP, "1.1.0", reads_and_writes());
    let agent = shop.agent_in_a_turn(true).await;
    agent.install(&shop, APP, "guest-1").await;
    shop.settle().await;
    assert_eq!(shop.approved_by(APP), None);
    let cards = shop.cards();
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert_eq!(cards[0].session_id, "", "the owner's Inbox, not the Room");
    shop.check().await;
    assert_eq!(shop.cards().len(), 1, "the hourly check asks nothing more");
    shop.answer(&cards[0], "approve").await;
    assert_eq!(
        shop.approved_by(APP).as_deref(),
        Some("kernel_operation_human")
    );
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 3229: an App never gets more rights without its owner's yes, whichever way its update starts.
use super::*;
use crate::durable_state::app_installation_operations::InstallPhase;
use crate::local::{PasskeyPrompt, RespondToInteractionRequest, UninstallAppRequest};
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
        for _ in 0..20 {
            self.runtime
                .app_control()
                .installs()
                .pump(&self.runtime)
                .await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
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

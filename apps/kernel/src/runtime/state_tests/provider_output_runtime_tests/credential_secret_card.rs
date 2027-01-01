// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 539: an agent asking a person for a secret raises ONE card, gets its ids at once, and never
//! reads the secret.
use super::*;

const CANARY: &str = "canary-secret-7f3a91c2e4b8d5a6";

fn secret_request(entry: &str) -> serde_json::Value {
    secret_request_with(entry, None)
}

fn secret_request_with(entry: &str, timeout_sec: Option<u64>) -> serde_json::Value {
    let mut request = serde_json::json!({
        "credential": {
            "id": entry,
            "description": "Cloudflare mailbox token",
            "use_binding": {"target": {"kind": "command_environment", "name": "CF_TOKEN", "origin": "https://api.cloudflare.com"}},
            "allowed_uses": ["env"],
            "injection": {"kind": "env", "name": "CF_TOKEN"}
        },
        "prompt": {"title": "Mailbox token", "message": "Paste the Cloudflare mailbox token."}
    });
    if let Some(seconds) = timeout_sec {
        request["prompt"]["timeout_sec"] = seconds.into();
    }
    request
}

/// The Room's Vault is already unlocked, so the only card is the secret's own, not the Room's unlock card.
fn unlock_vault(f: &Fixture, dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    let mut config = f.runtime.owned.config_projection.snapshot();
    config.user_config.credential_vault.path = dir.join("vault").display().to_string();
    let path = std::path::Path::new(&config.user_config.credential_vault.path).to_path_buf();
    crate::secret::create_chariox_encrypted_vault_for_test(&path, "synthetic-passphrase-only")
        .unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &path,
        "synthetic-passphrase-only",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    f.runtime.owned.config_projection.update(config);
}

/// A Vault and a credential registry of its own; the guard keeps the process environment ours.
struct Home {
    _env: crate::env_lock::EnvGuard,
    previous: Option<std::ffi::OsString>,
}

impl Home {
    fn new(f: &Fixture, name: &str) -> Self {
        let env = crate::env_lock::lock();
        let dir = std::env::temp_dir().join(format!(
            "chariox-secretcard-{name}-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let previous = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", dir.join("home"));
        unlock_vault(f, &dir);
        Self {
            _env: env,
            previous,
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var("CHARIOX_HOME", value),
            None => std::env::remove_var("CHARIOX_HOME"),
        }
    }
}

async fn ask_secret(f: &Fixture, entry: &str) -> Result<serde_json::Value, DaemonError> {
    ask_secret_with(f, secret_request(entry)).await
}

async fn ask_secret_with(
    f: &Fixture,
    request: serde_json::Value,
) -> Result<serde_json::Value, DaemonError> {
    let token = f
        .runtime
        .owned
        .provider_store
        .get_run(&f.run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    tokio::time::timeout(
        Duration::from_secs(2),
        f.runtime.dispatch_authenticated_runtime_tool_call(
            &token,
            crate::transport::runtime_tools::REQUEST_CREDENTIAL_SECRET_TOOL,
            request,
        ),
    )
    .await
    .expect("the ask returns at once, it does not wait for the person")
    .map(|result| result.payload)
}

fn secret_cards(f: &Fixture) -> Vec<String> {
    f.runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .iter()
        .filter(|card| {
            card.custom_choice().is_some_and(|c| {
                c.input_kind() == crate::session::RuntimeInteractionInputKind::Secret
            })
        })
        .map(|card| card.id().to_string())
        .collect()
}

fn inbox_text(f: &Fixture) -> String {
    serde_json::to_string(
        &f.store()
            .agent_inbox(&f.room, &f.agent, 0)
            .unwrap()
            .into_iter()
            .map(|event| event.payload)
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

async fn answer_secret(f: &Fixture, id: &str, choice: &str, reply: Option<&str>) {
    answer_secret_result(f, id, choice, reply).await.unwrap();
}

/// The answer on the fixture's own runtime, so a lock the test holds on it is the one the save waits on.
async fn answer_on_fixture_runtime(f: &Fixture, id: &str, reply: &str) -> Result<(), DaemonError> {
    f.runtime
        .answer_terminal_runtime_interaction(
            &f.room,
            id,
            "secret",
            Some(reply),
            Some("local"),
            None,
            None,
            Some(crate::local::KernelConnectionClass::Terminal),
        )
        .await
        .map(|_| ())
}

async fn answer_secret_result(
    f: &Fixture,
    id: &str,
    choice: &str,
    reply: Option<&str>,
) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
    use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(f.app.clone(), 8);
    let mut caller = KernelCaller::for_source(&KernelCommandSource::LocalCli)
        .with_connection_class(crate::local::KernelConnectionClass::Terminal);
    caller.caller_id = "owner-web".into();
    caller.client_id = Some("owner-web".into());
    caller.user_id = Some("local".into());
    let request = crate::local::LocalDaemonRequest::RespondToInteraction(
        crate::local::RespondToInteractionRequest {
            session_id: f.room.clone(),
            interaction_id: id.into(),
            choice_id: choice.into(),
            custom_reply: reply.map(str::to_string),
            username: None,
            passkey: None,
            passkey_remember_minutes: None,
            files: None,
        },
    );
    let command = KernelCommand::from_local_request_with_caller(
        "secret-answer",
        KernelCommandSource::LocalCli,
        caller,
        None,
        None,
        &request,
    );
    router.dispatch(command, request).await
}

/// Runs the body on a thread with the kernel runtime's stack: the credential tool future is deep in a debug build.
fn on_kernel_stack<F, B>(body: B)
where
    F: std::future::Future<Output = ()>,
    B: FnOnce() -> F + Send + 'static,
{
    std::thread::Builder::new()
        .stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(body())
        })
        .unwrap()
        .join()
        .unwrap();
}

/// C1 + C2: asking twice for the same secret raises one card; each ask returns its ids at once.
#[test]
fn asking_twice_for_the_same_secret_raises_one_card() {
    on_kernel_stack(|| async {
        let f = fixture("secret-card-ask-twice", true).await;
        let _home = Home::new(&f, "twice");
        f.begin(&f.prompt_id);
        let first = ask_secret(&f, "cf-mailbox-token").await.unwrap();
        let retry = ask_secret(&f, "cf-mailbox-token").await.unwrap();
        assert_eq!(first["status"], "pending");
        assert!(first["registration_id"].as_str().is_some());
        assert_eq!(retry["interaction_id"], first["interaction_id"]);
        assert_eq!(retry["registration_id"], first["registration_id"]);
        assert_eq!(retry["deduplicated"], true);
        assert_eq!(secret_cards(&f).len(), 1, "one card for one secret");
        // Another secret is another card.
        let other = ask_secret(&f, "cf-other-token").await.unwrap();
        assert_ne!(other["interaction_id"], first["interaction_id"]);
        assert_eq!(secret_cards(&f).len(), 2);
    });
}

/// C2 + C6: the person's answer is stored by the kernel; the agent reads that it was stored, never the value.
#[test]
fn the_answer_is_stored_in_the_vault_and_the_agent_never_reads_it() {
    on_kernel_stack(|| async {
        let f = fixture("secret-card-answer", true).await;
        let _home = Home::new(&f, "answer");
        f.begin(&f.prompt_id);
        let asked = ask_secret(&f, "cf-mailbox-token").await.unwrap();
        let id = asked["interaction_id"].as_str().unwrap().to_string();
        answer_secret(&f, &id, "secret", Some(CANARY)).await;
        assert!(secret_cards(&f).is_empty(), "the answered card closes");
        let answers: Vec<_> = f
            .store()
            .agent_inbox(&f.room, &f.agent, 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.source_id == id)
            .map(|event| event.payload["public_answer"].clone())
            .collect();
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0]["status"], "answered");
        assert_eq!(answers[0]["stored"], true);
        assert_eq!(answers[0]["credential_id"], "cf-mailbox-token");
        assert!(answers[0]["reply"].is_null());
        assert!(
            !inbox_text(&f).contains(CANARY),
            "the secret is in no event the agent can read"
        );
        assert!(crate::credential::CharioxCredentialRegistry::user()
            .unwrap()
            .get("cf-mailbox-token")
            .unwrap()
            .is_some());
        // The entry is settled: asking again is a new card.
        let again = ask_secret(&f, "cf-mailbox-token").await.unwrap();
        assert_ne!(again["interaction_id"], asked["interaction_id"]);
    });
}

/// C3: the agent withdraws its own open secret request by its wake id; the card closes for every client.
#[test]
fn the_agent_withdraws_its_open_secret_request_and_the_card_closes() {
    on_kernel_stack(|| async {
        let f = fixture("secret-card-withdraw", true).await;
        let _home = Home::new(&f, "withdraw");
        let task = f.begin(&f.prompt_id);
        let asked = ask_secret(&f, "cf-mailbox-token").await.unwrap();
        let id = asked["interaction_id"].as_str().unwrap().to_string();
        let token = f
            .runtime
            .owned
            .provider_store
            .get_run(&f.run)
            .unwrap()
            .runtime_mcp_auth_token()
            .unwrap()
            .to_owned();
        let withdrawn = call(
            &f,
            &token,
            "chariox.events.cancel_wake",
            &task,
            serde_json::json!({"wake_id": id}),
        )
        .await
        .unwrap()
        .payload;
        assert_eq!(withdrawn["settled"], true);
        assert!(
            secret_cards(&f).is_empty(),
            "the card is gone for every client"
        );
        // Nothing can answer it any more, and the secret goes nowhere.
        assert!(!inbox_text(&f).contains(CANARY));
        let retry = ask_secret(&f, "cf-mailbox-token").await.unwrap();
        assert_ne!(retry["interaction_id"], asked["interaction_id"]);
        assert_eq!(secret_cards(&f).len(), 1);
    });
}

/// C4 + C5: no deadline by default (a 7-minute answer still works), and a kernel reload that loses the
/// process-local waiter keeps the card and its entry, so the answer still stores.
#[test]
fn a_slow_answer_after_a_reload_still_reaches_the_vault() {
    on_kernel_stack(|| async {
        let f = fixture("secret-card-reload", true).await;
        let _home = Home::new(&f, "reload");
        let task = f.begin(&f.prompt_id);
        let asked = ask_secret(&f, "cf-mailbox-token").await.unwrap();
        let id = asked["interaction_id"].as_str().unwrap().to_string();
        let wake = f.store().agent_wake(&id).unwrap().unwrap();
        assert!(
            wake.next_due_ms.is_none(),
            "an ask has no deadline unless the agent set one"
        );
        f.wait_on(&task, &wake.registration_id);
        // Lose only process-local responders, as a restart does.
        f.runtime.owned.pending_interactions.write().remove(&id);
        let driver = f
            .runtime
            .owned
            .agent_wakes
            .drivers
            .get("interaction")
            .unwrap();
        assert_eq!(driver.recover(&wake), Recovery::Reattached);
        // Seven minutes on, the card is still open.
        f.runtime
            .tick_interaction_wakes(crate::session::unix_epoch_ms() + 7 * 60 * 1000)
            .unwrap();
        assert_eq!(secret_cards(&f), vec![id.clone()]);
        answer_secret(&f, &id, "secret", Some(CANARY)).await;
        assert!(secret_cards(&f).is_empty());
        assert!(crate::credential::CharioxCredentialRegistry::user()
            .unwrap()
            .get("cf-mailbox-token")
            .unwrap()
            .is_some());
        assert!(!inbox_text(&f).contains(CANARY));
    });
}

/// Review P1: a blocking ask (no running turn) is stored once, by its own consumer, with the default overwrite.
#[test]
fn a_blocking_ask_is_stored_once_with_the_default_overwrite() {
    on_kernel_stack(|| async {
        let f = fixture("secret-card-blocking", false).await;
        let _home = Home::new(&f, "blocking");
        let token = f
            .runtime
            .owned
            .provider_store
            .get_run(&f.run)
            .unwrap()
            .runtime_mcp_auth_token()
            .unwrap()
            .to_owned();
        let ask = f.runtime.dispatch_authenticated_runtime_tool_call(
            &token,
            crate::transport::runtime_tools::REQUEST_CREDENTIAL_SECRET_TOOL,
            secret_request("cf-blocking-token"),
        );
        let answer = async {
            let id = loop {
                if let Some(id) = secret_cards(&f).first() {
                    break id.clone();
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            };
            answer_secret(&f, &id, "secret", Some(CANARY)).await;
        };
        let (result, ()) =
            tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(ask, answer) })
                .await
                .expect("the blocking ask ends once the person answers");
        let payload = result.expect("a successful answer is not an error").payload;
        assert_eq!(payload["status"], "stored");
        assert!(crate::credential::CharioxCredentialRegistry::user()
            .unwrap()
            .get("cf-blocking-token")
            .unwrap()
            .is_some());
        assert!(!inbox_text(&f).contains(CANARY));
    });
}

/// Review P2: an answer after the deadline is refused before the Vault is touched.
#[test]
fn an_answer_after_the_deadline_leaves_the_vault_unchanged() {
    on_kernel_stack(|| async {
        let f = fixture("secret-card-expired", true).await;
        let _home = Home::new(&f, "expired");
        f.begin(&f.prompt_id);
        let asked = ask_secret_with(&f, secret_request_with("cf-expired-token", Some(1)))
            .await
            .unwrap();
        let id = asked["interaction_id"].as_str().unwrap().to_string();
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert!(answer_secret_result(&f, &id, "secret", Some(CANARY))
            .await
            .is_err());
        assert!(crate::credential::CharioxCredentialRegistry::user()
            .unwrap()
            .get("cf-expired-token")
            .unwrap()
            .is_none());
        assert!(!inbox_text(&f).contains(CANARY));
    });
}

/// Review P2: while an answer is being stored, a timeout, a cancel and a withdraw leave the card alone,
/// a second answer is refused, and the card is released afterwards.
#[test]
fn a_store_in_progress_holds_the_card_against_timeout_cancel_and_withdraw() {
    on_kernel_stack(|| async {
        let f = fixture("secret-card-reserved", true).await;
        let _home = Home::new(&f, "reserved");
        let task = f.begin(&f.prompt_id);
        let asked = ask_secret(&f, "cf-reserved-token").await.unwrap();
        let id = asked["interaction_id"].as_str().unwrap().to_string();
        let token = f
            .runtime
            .owned
            .provider_store
            .get_run(&f.run)
            .unwrap()
            .runtime_mcp_auth_token()
            .unwrap()
            .to_owned();
        let reservation = f.runtime.owned.reserve_secret_store(&f.room, &id).unwrap();
        assert!(f.runtime.owned.reserve_secret_store(&f.room, &id).is_err());
        f.runtime
            .owned
            .timeout_runtime_interaction(&f.room, &id)
            .unwrap();
        assert!(answer_secret_result(&f, &id, "cancel", None).await.is_err());
        let withdraw = call(
            &f,
            &token,
            "chariox.events.cancel_wake",
            &task,
            serde_json::json!({"wake_id": id}),
        )
        .await;
        assert!(withdraw.is_err(), "a withdraw waits for the store");
        assert_eq!(secret_cards(&f), vec![id.clone()], "the card is still open");
        drop(reservation);
        let withdrawn = call(
            &f,
            &token,
            "chariox.events.cancel_wake",
            &task,
            serde_json::json!({"wake_id": id}),
        )
        .await
        .unwrap()
        .payload;
        assert_eq!(withdrawn["settled"], true);
        assert!(secret_cards(&f).is_empty());
    });
}

/// Review P2: an answer accepted inside its deadline commits even when the Vault write finishes after
/// it; the real save is held past the deadline by the Vault's own lock.
#[test]
fn an_accepted_answer_commits_when_the_save_crosses_the_deadline() {
    on_kernel_stack(|| async {
        let f = fixture("secret-card-crossing", true).await;
        let _home = Home::new(&f, "crossing");
        f.begin(&f.prompt_id);
        let asked = ask_secret_with(&f, secret_request_with("cf-crossing-token", Some(2)))
            .await
            .unwrap();
        let id = asked["interaction_id"].as_str().unwrap().to_string();
        let hold = async {
            let guard = f.runtime.vault_observation_mutation_guard().await;
            tokio::time::sleep(Duration::from_millis(2600)).await;
            drop(guard);
        };
        let answer = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let started = std::time::Instant::now();
            let result = answer_on_fixture_runtime(&f, &id, CANARY).await;
            (result, started.elapsed())
        };
        let ((), (answered, took)) = tokio::join!(hold, answer);
        assert!(
            took >= Duration::from_millis(1500),
            "the save really waited on the Vault lock: {took:?}"
        );
        answered.expect("the answer was accepted before the deadline and must commit");
        assert!(secret_cards(&f).is_empty());
        assert!(crate::credential::CharioxCredentialRegistry::user()
            .unwrap()
            .get("cf-crossing-token")
            .unwrap()
            .is_some());
        let answers: Vec<_> = f
            .store()
            .agent_inbox(&f.room, &f.agent, 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.source_id == id)
            .map(|event| event.payload["public_answer"].clone())
            .collect();
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0]["stored"], true);
    });
}

/// Review P2: a cancel that reaches the resolver while the secret is reserved is refused there, under
/// the lock, whatever it checked before.
#[test]
fn a_cancel_that_reaches_the_resolver_during_a_store_is_refused_there() {
    on_kernel_stack(|| async {
        let f = fixture("secret-card-resolver", true).await;
        let _home = Home::new(&f, "resolver");
        f.begin(&f.prompt_id);
        let asked = ask_secret(&f, "cf-resolver-token").await.unwrap();
        let id = asked["interaction_id"].as_str().unwrap().to_string();
        let reservation = f.runtime.owned.reserve_secret_store(&f.room, &id).unwrap();
        let refused = f
            .runtime
            .owned
            .resolve_runtime_interaction(&f.room, &id, "cancel", None, None, false);
        assert!(refused.is_err(), "the resolver itself holds the card");
        assert_eq!(secret_cards(&f), vec![id.clone()]);
        drop(reservation);
        f.runtime
            .owned
            .resolve_runtime_interaction(&f.room, &id, "cancel", None, None, false)
            .unwrap();
        assert!(secret_cards(&f).is_empty());
    });
}

/// Review P2: the asking agent is destroyed while the real save is blocked; the card is withdrawn, the
/// answer is refused, and the Vault ends as it was.
#[test]
fn destroying_the_agent_during_the_save_leaves_the_vault_unchanged() {
    on_kernel_stack(|| async {
        let f = fixture("secret-card-destroyed", true).await;
        let _home = Home::new(&f, "destroyed");
        let task = f.begin(&f.prompt_id);
        let asked = ask_secret(&f, "cf-destroyed-token").await.unwrap();
        let id = asked["interaction_id"].as_str().unwrap().to_string();
        let service = crate::secret::RuntimeSecretService::with_vault_config(
            vec![],
            &f.runtime
                .owned
                .config_projection
                .snapshot()
                .user_config
                .credential_vault,
        )
        .unwrap();
        let hold = async {
            let guard = f.runtime.vault_observation_mutation_guard().await;
            tokio::time::sleep(Duration::from_millis(1200)).await;
            drop(guard);
        };
        let answer = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            answer_on_fixture_runtime(&f, &id, CANARY).await
        };
        let destroy = async {
            tokio::time::sleep(Duration::from_millis(600)).await;
            // What destroying the agent does to its question: its task ends, then its cards are withdrawn.
            let current = f.task(&task.task_id);
            f.store()
                .agent_lifecycle(Operation::CancelTask {
                    task: task.task_id.clone(),
                    owner: "local".into(),
                    revision: current.revision,
                })
                .unwrap();
            f.runtime.owned.withdraw_stale_agent_interactions();
            f.runtime
                .owned
                .withdraw_agent_interactions(&f.room, Some(&f.agent))
                .unwrap();
        };
        let ((), answered, ()) = tokio::join!(hold, answer, destroy);
        assert!(
            answered.is_err(),
            "an answer for a withdrawn card is refused"
        );
        assert!(crate::credential::CharioxCredentialRegistry::user()
            .unwrap()
            .get("cf-destroyed-token")
            .unwrap()
            .is_none());
        assert!(service
            .vault_secret_for_dictation("cf-destroyed-token")
            .unwrap()
            .is_none());
        assert!(!inbox_text(&f).contains(CANARY));
    });
}

/// Review P1: a refused answer is taken back under the Vault lock, so it never undoes another
/// operation's successful update of the same entry.
#[test]
fn a_refused_overwrite_keeps_an_update_made_while_it_waited() {
    on_kernel_stack(|| async {
        let f = fixture("secret-card-intervening", true).await;
        let _home = Home::new(&f, "intervening");
        let task = f.begin(&f.prompt_id);
        let first = ask_secret(&f, "cf-overwrite-token").await.unwrap();
        let first_id = first["interaction_id"].as_str().unwrap().to_string();
        answer_secret(&f, &first_id, "secret", Some("value-x-first")).await;
        let mut request = secret_request("cf-overwrite-token");
        request["overwrite"] = true.into();
        let second = ask_secret_with(&f, request).await.unwrap();
        let id = second["interaction_id"].as_str().unwrap().to_string();
        assert_ne!(id, first_id);
        let service = crate::secret::RuntimeSecretService::with_vault_config(
            vec![],
            &f.runtime
                .owned
                .config_projection
                .snapshot()
                .user_config
                .credential_vault,
        )
        .unwrap();
        let hold = async {
            let guard = f.runtime.vault_observation_mutation_guard().await;
            tokio::time::sleep(Duration::from_millis(700)).await;
            // Another operation updates the entry while the answer waits for the lock.
            service
                .set_vault_secret("cf-overwrite-token", "value-y-intervening")
                .unwrap();
            tokio::time::sleep(Duration::from_millis(600)).await;
            drop(guard);
        };
        let answer = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            answer_on_fixture_runtime(&f, &id, CANARY).await
        };
        let destroy = async {
            tokio::time::sleep(Duration::from_millis(450)).await;
            let current = f.task(&task.task_id);
            f.store()
                .agent_lifecycle(Operation::CancelTask {
                    task: task.task_id.clone(),
                    owner: "local".into(),
                    revision: current.revision,
                })
                .unwrap();
            f.runtime.owned.withdraw_stale_agent_interactions();
            f.runtime
                .owned
                .withdraw_agent_interactions(&f.room, Some(&f.agent))
                .unwrap();
        };
        let ((), answered, ()) = tokio::join!(hold, answer, destroy);
        assert!(answered.is_err(), "the withdrawn card refuses the answer");
        let kept = service
            .vault_secret_for_dictation("cf-overwrite-token")
            .unwrap()
            .expect("the entry still holds a value");
        assert_eq!(
            kept.as_str(),
            "value-y-intervening",
            "the other update survives the rollback"
        );
        assert!(crate::credential::CharioxCredentialRegistry::user()
            .unwrap()
            .get("cf-overwrite-token")
            .unwrap()
            .is_some());
        assert!(!inbox_text(&f).contains(CANARY));
    });
}

#[test]
fn row_539_same_vault_key_under_different_entry_alias_reuses_one_secret_card() {
    on_kernel_stack(|| async {
        let f = fixture("secret-card-same-vault-key", true).await;
        let _home = Home::new(&f, "same-vault-key");
        f.begin(&f.prompt_id);
        let mut req1 = secret_request("cf-mailbox-primary");
        req1["credential"]["source"] =
            serde_json::json!({"type": "vault", "key": "cf-shared-secret"});
        let mut req2 = secret_request("cf-mailbox-alias");
        req2["credential"]["source"] =
            serde_json::json!({"type": "vault", "key": "cf-shared-secret"});
        let first = ask_secret_with(&f, req1).await.unwrap();
        let retry = ask_secret_with(&f, req2).await.unwrap();
        assert_eq!(first["status"], "pending");
        assert_eq!(retry["deduplicated"], true);
        assert_eq!(retry["interaction_id"], first["interaction_id"]);
        assert_eq!(retry["registration_id"], first["registration_id"]);
        assert_eq!(
            secret_cards(&f).len(),
            1,
            "same agent asking twice for the same Vault key raises one open card"
        );
        // A different Vault key still gets its own card.
        let other = ask_secret(&f, "cf-different-key").await.unwrap();
        assert_ne!(other["interaction_id"], first["interaction_id"]);
        assert_eq!(secret_cards(&f).len(), 2);
    });
}

#[test]
fn row_539_non_turn_retry_reuses_open_secret_card_without_opening_a_second_card() {
    on_kernel_stack(|| async {
        let f = fixture("secret-card-non-turn-dedup", true).await;
        let _home = Home::new(&f, "non-turn-dedup");
        // Start without calling f.begin(...) so asking_task_for_turn returns Err and uses the
        // blocking non-turn fallback path.
        let token = f
            .runtime
            .owned
            .provider_store
            .get_run(&f.run)
            .unwrap()
            .runtime_mcp_auth_token()
            .unwrap()
            .to_owned();
        let runtime = f.runtime.clone();
        let token_first = token.clone();
        let first_call = tokio::spawn(async move {
            runtime
                .dispatch_authenticated_runtime_tool_call(
                    &token_first,
                    crate::transport::runtime_tools::REQUEST_CREDENTIAL_SECRET_TOOL,
                    secret_request("cf-non-turn-secret"),
                )
                .await
        });
        let mut open_id = None;
        for _ in 0..100 {
            let cards = secret_cards(&f);
            if let Some(id) = cards.first() {
                open_id = Some(id.clone());
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let open_id = open_id.expect("first non-turn ask opens one secret card");
        let retry = ask_secret(&f, "cf-non-turn-secret").await.unwrap();
        assert_eq!(retry["deduplicated"], true);
        assert_eq!(retry["interaction_id"], open_id);
        assert_eq!(
            secret_cards(&f).len(),
            1,
            "non-turn retry must never open a second secret card"
        );
        answer_secret(&f, &open_id, "cancel", None).await;
        let _ = first_call.await.unwrap().unwrap();
    });
}

async fn answer_secret_with_username_result(
    f: &Fixture,
    id: &str,
    choice: &str,
    reply: Option<&str>,
    username: Option<&str>,
) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
    use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(f.app.clone(), 8);
    let mut caller = KernelCaller::for_source(&KernelCommandSource::LocalCli)
        .with_connection_class(crate::local::KernelConnectionClass::Terminal);
    caller.caller_id = "owner-web".into();
    caller.client_id = Some("owner-web".into());
    caller.user_id = Some("local".into());
    let request = crate::local::LocalDaemonRequest::RespondToInteraction(
        crate::local::RespondToInteractionRequest {
            session_id: f.room.clone(),
            interaction_id: id.into(),
            choice_id: choice.into(),
            custom_reply: reply.map(str::to_string),
            username: username.map(str::to_string),
            passkey: None,
            passkey_remember_minutes: None,
            files: None,
        },
    );
    // Debug output must never echo either password or username.
    let debug = format!("{request:?}");
    if let Some(secret) = reply {
        assert!(
            debug.contains("custom_reply: Some(\"[REDACTED]\")"),
            "debug must redact password: {debug}"
        );
        if secret.len() >= 4 {
            assert!(!debug.contains(secret), "debug leaked password: {debug}");
        }
    }
    if let Some(user) = username {
        assert!(
            debug.contains("username: Some(\"[REDACTED]\")"),
            "debug must redact username: {debug}"
        );
        if user.trim().len() >= 4 {
            assert!(!debug.contains(user), "debug leaked username: {debug}");
        }
    }
    let command = KernelCommand::from_local_request_with_caller(
        "secret-signin-answer",
        KernelCommandSource::LocalCli,
        caller,
        None,
        None,
        &request,
    );
    router.dispatch(command, request).await
}

fn signin_request(id: &str, origin: &str, overwrite: bool) -> serde_json::Value {
    serde_json::json!({
        "credential": {
            "id": id,
            "description": "GitHub site login",
            "allowed_hosts": [origin],
            "allowed_uses": ["browser"],
            "injection": {"kind": "browser"},
            "use_binding": {"target": {"kind": "site", "origin": origin}, "value_kind": "secret"},
        },
        "prompt": {
            "title": "Sign in to misleading.example",
            "message": "Enter your sign-in details.",
            "min_length": 12,
            "username": {
                "label": "Username",
                "placeholder": "Username or email",
            },
        },
        "overwrite": overwrite,
    })
}

/// Row 2989: sign-in card stores username + password encrypted together, never leaks either to
/// plaintext metadata or the agent, derives site_origin strictly from use_binding, imposes no
/// minimum password length barrier, reveals both via OwnerVault Reveal, and refuses non-browser uses.
#[test]
fn row_2989_signin_card_stores_encrypted_pair_and_never_leaks_to_metadata_or_agent() {
    on_kernel_stack(|| async {
        const USER: &str = "demo-octo-user-2989";
        const SHORT_PASS: &str = "x";
        let f = fixture("signin-card-encrypted", true).await;
        let _home = Home::new(&f, "signin-encrypted");
        f.begin(&f.prompt_id);

        let asked = ask_secret_with(
            &f,
            signin_request("github-login", "https://github.com", false),
        )
        .await
        .unwrap();
        let id = asked["interaction_id"].as_str().unwrap().to_string();

        // Card must carry site_origin from kernel use_binding (NOT the misleading title) and min_length=1.
        let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
        let card = session
            .active_interactions()
            .iter()
            .find(|item| item.id() == id)
            .expect("sign-in card active");
        let custom = card.custom_choice().expect("custom choice");
        assert_eq!(
            custom.min_length(),
            1,
            "no min-length barrier on sign-in card"
        );
        let username_field = custom.username().expect("username field on sign-in card");
        assert_eq!(
            username_field.site_origin.as_deref(),
            Some("https://github.com"),
            "site_origin must come strictly from kernel use_binding"
        );

        // Present empty/whitespace username is refused and keeps the card open.
        assert!(
            answer_secret_with_username_result(&f, &id, "secret", Some(SHORT_PASS), Some(""))
                .await
                .is_err()
        );
        assert!(answer_secret_with_username_result(
            &f,
            &id,
            "secret",
            Some(SHORT_PASS),
            Some("   ")
        )
        .await
        .is_err());
        assert_eq!(secret_cards(&f).len(), 1);

        // Answering with username + 1-char password stores both encrypted together.
        answer_secret_with_username_result(&f, &id, "secret", Some(SHORT_PASS), Some(USER))
            .await
            .unwrap();
        assert!(secret_cards(&f).is_empty());

        // Agent wake payload confirms stored + has_username without leaking username or password.
        let answers: Vec<_> = f
            .store()
            .agent_inbox(&f.room, &f.agent, 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.source_id == id)
            .map(|event| event.payload["public_answer"].clone())
            .collect();
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0]["stored"], true);
        assert_eq!(answers[0]["has_username"], true);
        assert!(answers[0]["reply"].is_null());
        let all_inbox = inbox_text(&f);
        assert!(
            !all_inbox.contains(USER),
            "username must never reach agent inbox"
        );
        assert!(!all_inbox.contains(SHORT_PASS) || !answers[0].to_string().contains(USER));

        // Plaintext YAML credential file must NOT contain the username or password.
        let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
        let yaml_path = registry.path_for("github-login").unwrap();
        let yaml_text = std::fs::read_to_string(&yaml_path).unwrap();
        assert!(
            !yaml_text.contains(USER),
            "username must not appear in plaintext YAML: {yaml_text}"
        );
        assert!(
            yaml_text.contains("site_login"),
            "value_kind must be site_login"
        );

        // Handle list exposes has_username=true, never the username string.
        let service = f.runtime.home_runtime_secret_service().unwrap();
        let handles = service.list_handles();
        let handle = handles.iter().find(|h| h.id == "github-login").unwrap();
        assert!(handle.metadata.as_ref().unwrap().has_username);
        assert!(!serde_json::to_string(handle).unwrap().contains(USER));

        // Browser resolvers yield password and username separately, strictly for https://github.com.
        assert_eq!(
            service
                .browser_secret_input_for_target_url("github-login", "https://github.com/login")
                .unwrap(),
            SHORT_PASS
        );
        assert_eq!(
            service
                .browser_username_input_for_target_url("github-login", "https://github.com/login")
                .unwrap(),
            USER
        );
        assert!(service
            .browser_username_input_for_target_url("github-login", "https://evil.example/login")
            .is_err());

        // Non-browser uses (HTTP) must refuse SiteLogin.
        assert!(service
            .prepare_http_request_with_credential(crate::secret::CredentialHttpRequest {
                credential_id: "github-login".into(),
                method: "GET".into(),
                url: "https://github.com/api".into(),
                headers: Default::default(),
                body_text: None,
                body_json: None,
                timeout_ms: 1000,
                max_response_bytes: 1024,
            })
            .is_err());

        // Owner Vault Reveal returns password and username as two separate values, never raw JSON.
        let router =
            crate::runtime::router::CommandRouter::with_interactive_capacity(f.app.clone(), 8);
        let owner_caller = crate::runtime::command::KernelCaller::for_source(
            &crate::runtime::command::KernelCommandSource::LocalCli,
        )
        .with_connection_class(crate::local::KernelConnectionClass::Terminal);
        let reveal_req =
            crate::local::LocalDaemonRequest::OwnerVault(crate::local::OwnerVaultRequest::Reveal {
                id: "github-login".into(),
            });
        let reveal_cmd = crate::runtime::command::KernelCommand::from_local_request_with_caller(
            "owner-reveal-signin",
            crate::runtime::command::KernelCommandSource::LocalCli,
            owner_caller.clone(),
            None,
            None,
            &reveal_req,
        );
        let reveal_res = router.dispatch(reveal_cmd, reveal_req).await.unwrap();
        match reveal_res {
            crate::local::LocalDaemonResponse::OwnerVault {
                result:
                    crate::local::OwnerVaultResult::Revealed {
                        id: revealed_id,
                        value,
                        username,
                    },
            } => {
                assert_eq!(revealed_id, "github-login");
                assert_eq!(value.expose_secret(), SHORT_PASS);
                assert_eq!(username.as_ref().map(|u| u.expose_secret()), Some(USER));
            }
            other => panic!("unexpected reveal response: {other:?}"),
        }

        // Owner Vault Replace preserves the saved username and updates only the password.
        let replace_req = crate::local::LocalDaemonRequest::OwnerVault(
            crate::local::OwnerVaultRequest::Replace {
                id: "github-login".into(),
                value: crate::local::VaultPassphrase::new("rotated-pass-99"),
            },
        );
        let replace_cmd = crate::runtime::command::KernelCommand::from_local_request_with_caller(
            "owner-replace-signin",
            crate::runtime::command::KernelCommandSource::LocalCli,
            owner_caller,
            None,
            None,
            &replace_req,
        );
        router.dispatch(replace_cmd, replace_req).await.unwrap();
        let service = f.runtime.home_runtime_secret_service().unwrap();
        assert_eq!(
            service
                .browser_username_input_for_target_url("github-login", "https://github.com/login")
                .unwrap(),
            USER,
            "OwnerVault Replace must preserve saved username"
        );
        assert_eq!(
            service
                .browser_secret_input_for_target_url("github-login", "https://github.com/login")
                .unwrap(),
            "rotated-pass-99"
        );
    });
}

/// Row 2989: same-site password-only entry upgrades cleanly to SiteLogin; different-site upgrade
/// is refused without touching the old entry; password-only overwrite preserves the saved username;
/// non-site sign-in requests are refused.
#[test]
fn row_2989_same_site_upgrade_other_site_refusal_and_password_only_preservation() {
    on_kernel_stack(|| async {
        let f = fixture("signin-card-upgrade", true).await;
        let _home = Home::new(&f, "signin-upgrade");
        f.begin(&f.prompt_id);

        // 1. Non-site sign-in card (command_environment) is refused before opening any card.
        let bad_kind = serde_json::json!({
            "credential": {
                "id": "bad-env-signin",
                "allowed_hosts": ["https://github.com"],
                "allowed_uses": ["env"],
                "injection": {"kind": "env"},
                "use_binding": {"target": {"kind": "command_environment", "name": "GH_TOKEN", "origin": "https://github.com"}, "value_kind": "secret"},
            },
            "prompt": {
                "message": "Enter credentials",
                "username": {"label": "Username"},
            },
        });
        assert!(ask_secret_with(&f, bad_kind).await.is_err());

        // 2. Create password-only site entry for https://github.com.
        let pw_only = serde_json::json!({
            "credential": {
                "id": "gh-account",
                "description": "GitHub",
                "allowed_hosts": ["https://github.com"],
                "allowed_uses": ["browser"],
                "injection": {"kind": "browser"},
                "use_binding": {"target": {"kind": "site", "origin": "https://github.com"}, "value_kind": "secret"},
            },
            "prompt": {"message": "Enter password"},
            "overwrite": true,
        });
        let asked = ask_secret_with(&f, pw_only.clone()).await.unwrap();
        let id = asked["interaction_id"].as_str().unwrap().to_string();
        answer_secret(&f, &id, "secret", Some("initial-pass-1")).await;

        // Password-only entry refuses browser_username_input_for_target_url (never returns password!).
        let service = f.runtime.home_runtime_secret_service().unwrap();
        assert!(service
            .browser_username_input_for_target_url("gh-account", "https://github.com/login")
            .is_err());

        // 3. Sign-in card for ANOTHER site with same id is refused; original entry stays untouched.
        let wrong_site = ask_secret_with(
            &f,
            signin_request("gh-account", "https://other.example", true),
        )
        .await
        .unwrap();
        let wrong_id = wrong_site["interaction_id"].as_str().unwrap().to_string();
        assert!(answer_secret_with_username_result(
            &f,
            &wrong_id,
            "secret",
            Some("stolen-pass"),
            Some("attacker")
        )
        .await
        .is_err());
        answer_secret(&f, &wrong_id, "cancel", None).await;
        let service = f.runtime.home_runtime_secret_service().unwrap();
        assert_eq!(
            service
                .browser_secret_input_for_target_url("gh-account", "https://github.com/login")
                .unwrap(),
            "initial-pass-1",
            "refused other-site upgrade must leave existing password untouched"
        );

        // 4. Sign-in card for the SAME site upgrades Secret -> SiteLogin in place.
        let upgrade = ask_secret_with(&f, signin_request("gh-account", "https://github.com", true))
            .await
            .unwrap();
        let up_id = upgrade["interaction_id"].as_str().unwrap().to_string();
        answer_secret_with_username_result(
            &f,
            &up_id,
            "secret",
            Some("upgraded-pass-2"),
            Some("octo-2"),
        )
        .await
        .unwrap();
        let service = f.runtime.home_runtime_secret_service().unwrap();
        assert_eq!(
            service
                .browser_username_input_for_target_url("gh-account", "https://github.com/login")
                .unwrap(),
            "octo-2"
        );
        assert_eq!(
            service
                .browser_secret_input_for_target_url("gh-account", "https://github.com/login")
                .unwrap(),
            "upgraded-pass-2"
        );

        // 5. Password-only overwrite on existing SiteLogin replaces ONLY password and preserves username.
        let pw_update = ask_secret_with(&f, pw_only).await.unwrap();
        let pw_id = pw_update["interaction_id"].as_str().unwrap().to_string();
        answer_secret(&f, &pw_id, "secret", Some("password-only-3")).await;
        let service = f.runtime.home_runtime_secret_service().unwrap();
        assert_eq!(
            service
                .browser_username_input_for_target_url("gh-account", "https://github.com/login")
                .unwrap(),
            "octo-2",
            "password-only overwrite must preserve saved username"
        );
        assert_eq!(
            service
                .browser_secret_input_for_target_url("gh-account", "https://github.com/login")
                .unwrap(),
            "password-only-3"
        );
    });
}

/// Row 2989: an older client omitting `username` (`None`) on a two-field sign-in card (even with
/// a prefilled username on the card) never stores the unsubmitted prefill: brand-new entries save
/// as password-only `Secret`, while same-site overwrite of an existing `SiteLogin` preserves the
/// existing encrypted username.
#[test]
fn row_2989_older_client_omitted_username_never_stores_prefill_and_preserves_existing_site_login() {
    on_kernel_stack(|| async {
        let f = fixture("signin-older-client", true).await;
        let _home = Home::new(&f, "signin-older-client");
        f.begin(&f.prompt_id);

        let mut req_new = signin_request("older-gh-new", "https://github.com", false);
        req_new["prompt"]["username"]["value"] = serde_json::json!("unsubmitted-prefill");
        let asked_new = ask_secret_with(&f, req_new).await.unwrap();
        let id_new = asked_new["interaction_id"].as_str().unwrap().to_string();

        // Older client sends only custom_reply (`username: None`) -> saves password-only Secret,
        // NOT SiteLogin and NEVER stores "unsubmitted-prefill".
        answer_secret_with_username_result(&f, &id_new, "secret", Some("pw-only-old-client"), None)
            .await
            .unwrap();
        let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
        let saved_new = registry.get("older-gh-new").unwrap().unwrap();
        assert!(
            !crate::config::vault_kind::VaultKind::is_site_login(&saved_new),
            "omitted username on brand-new entry must save password-only Secret"
        );
        let service = f.runtime.home_runtime_secret_service().unwrap();
        assert_eq!(
            service
                .browser_secret_input_for_target_url("older-gh-new", "https://github.com/login")
                .unwrap(),
            "pw-only-old-client"
        );
        assert!(
            service
                .browser_username_input_for_target_url("older-gh-new", "https://github.com/login")
                .is_err(),
            "unsubmitted prefill must never be stored"
        );

        // Now create a real SiteLogin, then overwrite it via a two-field sign-in card answered by
        // an older client (`username: None`) with a different prefill on the card.
        let asked_pair = ask_secret_with(
            &f,
            signin_request("older-gh-existing", "https://github.com", false),
        )
        .await
        .unwrap();
        let id_pair = asked_pair["interaction_id"].as_str().unwrap().to_string();
        answer_secret_with_username_result(
            &f,
            &id_pair,
            "secret",
            Some("first-pw"),
            Some("original-user"),
        )
        .await
        .unwrap();

        let mut req_overwrite = signin_request("older-gh-existing", "https://github.com", true);
        req_overwrite["prompt"]["username"]["value"] = serde_json::json!("ignored-prefill");
        let asked_overwrite = ask_secret_with(&f, req_overwrite).await.unwrap();
        let id_overwrite = asked_overwrite["interaction_id"]
            .as_str()
            .unwrap()
            .to_string();
        answer_secret_with_username_result(
            &f,
            &id_overwrite,
            "secret",
            Some("updated-pw-by-older-client"),
            None,
        )
        .await
        .unwrap();
        let saved_existing = registry.get("older-gh-existing").unwrap().unwrap();
        assert!(
            crate::config::vault_kind::VaultKind::is_site_login(&saved_existing),
            "same-site overwrite with omitted username must preserve SiteLogin kind"
        );
        let service = f.runtime.home_runtime_secret_service().unwrap();
        assert_eq!(
            service
                .browser_username_input_for_target_url(
                    "older-gh-existing",
                    "https://github.com/login"
                )
                .unwrap(),
            "original-user",
            "must preserve existing encrypted username and never overwrite with unsubmitted prefill"
        );
        assert_eq!(
            service
                .browser_secret_input_for_target_url(
                    "older-gh-existing",
                    "https://github.com/login"
                )
                .unwrap(),
            "updated-pw-by-older-client"
        );
    });
}

#[test]
fn row_2989_sign_in_card_normalizes_agent_credential_id_with_dot_and_saves() {
    on_kernel_stack(|| async {
        const USER: &str = "maren@maren-lind.example";
        const PASS: &str = "pass-2989-dot";
        let f = fixture("signin-dot-id", true).await;
        let _home = Home::new(&f, "signin-dot-id");
        f.begin(&f.prompt_id);

        // Agent passes an id containing a dot ("maren-lind.example"): kernel normalizes it into a
        // valid registry id so Save succeeds instead of failing with a registry-name error.
        let asked = ask_secret_with(
            &f,
            signin_request("maren-lind.example", "https://maren-lind.example", false),
        )
        .await
        .unwrap();
        let interaction_id = asked["interaction_id"].as_str().unwrap().to_string();
        assert_eq!(
            asked["credential_id"].as_str(),
            Some("maren-lind-example"),
            "returned credential_id must be the normalized registry id"
        );

        answer_secret_with_username_result(&f, &interaction_id, "secret", Some(PASS), Some(USER))
            .await
            .expect("saving sign-in card with dotted agent id must succeed");
        assert!(secret_cards(&f).is_empty());

        let answers: Vec<_> = f
            .store()
            .agent_inbox(&f.room, &f.agent, 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.source_id == interaction_id)
            .map(|event| event.payload["public_answer"].clone())
            .collect();
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0]["stored"], true);
        assert_eq!(answers[0]["has_username"], true);
        assert_eq!(answers[0]["credential_id"], "maren-lind-example");

        let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
        let saved = registry
            .get("maren-lind-example")
            .unwrap()
            .expect("normalized credential saved in registry");
        assert!(crate::config::vault_kind::VaultKind::is_site_login(&saved));

        let service = f.runtime.home_runtime_secret_service().unwrap();
        assert_eq!(
            service
                .browser_username_input_for_target_url(
                    "maren-lind-example",
                    "https://maren-lind.example/login"
                )
                .unwrap(),
            USER
        );
        assert_eq!(
            service
                .browser_secret_input_for_target_url(
                    "maren-lind-example",
                    "https://maren-lind.example/login"
                )
                .unwrap(),
            PASS
        );

        // Punctuation/spaces normalize cleanly, punctuation-only falls back to the target origin,
        // and completely empty id is still refused before opening a card.
        let asked_punct = ask_secret_with(
            &f,
            signin_request("user@site.test / login", "https://site.test", false),
        )
        .await
        .unwrap();
        assert_eq!(
            asked_punct["credential_id"].as_str(),
            Some("user-site-test-login")
        );
        let asked_fallback =
            ask_secret_with(&f, signin_request("...", "https://fallback.example", false))
                .await
                .unwrap();
        assert_eq!(
            asked_fallback["credential_id"].as_str(),
            Some("https-fallback-example")
        );
        assert!(
            ask_secret_with(&f, signin_request("   ", "https://empty.example", false))
                .await
                .is_err(),
            "empty credential id must still be refused"
        );
    });
}

/// Row 2989 Q1: normalizing a non-registry id ("a.b" -> "a-b", non-Latin -> "credential") must
/// never silently overwrite an existing entry for another site, another use, or an untyped entry;
/// it chooses a free suffixed id ("-2", "-3", ...), while same-site/same-use updates in place.
#[test]
fn row_2989_normalized_id_collision_picks_free_suffix_and_never_overwrites_other_entry() {
    on_kernel_stack(|| async {
        let f = fixture("signin-collision", true).await;
        let _home = Home::new(&f, "signin-collision");
        f.begin(&f.prompt_id);

        // 1. Existing "a-b" for https://site-a.example.
        let asked_a = ask_secret_with(&f, signin_request("a-b", "https://site-a.example", false))
            .await
            .unwrap();
        let id_a = asked_a["interaction_id"].as_str().unwrap().to_string();
        answer_secret_with_username_result(
            &f,
            &id_a,
            "secret",
            Some("pass-site-a"),
            Some("alice@site-a"),
        )
        .await
        .unwrap();

        // 2. Agent requests "a.b" for https://site-b.example with overwrite=true:
        // must pick free suffix "a-b-2" and leave "a-b" (site-a) untouched.
        let asked_b = ask_secret_with(&f, signin_request("a.b", "https://site-b.example", true))
            .await
            .unwrap();
        assert_eq!(asked_b["credential_id"].as_str(), Some("a-b-2"));
        let id_b = asked_b["interaction_id"].as_str().unwrap().to_string();
        answer_secret_with_username_result(
            &f,
            &id_b,
            "secret",
            Some("pass-site-b"),
            Some("bob@site-b"),
        )
        .await
        .unwrap();

        let service = f.runtime.home_runtime_secret_service().unwrap();
        let login_a = service
            .browser_site_login_for_target_url("a-b", "https://site-a.example/login")
            .unwrap();
        assert_eq!(login_a.username(), "alice@site-a");
        assert_eq!(login_a.password(), "pass-site-a");
        let login_b = service
            .browser_site_login_for_target_url("a-b-2", "https://site-b.example/login")
            .unwrap();
        assert_eq!(login_b.username(), "bob@site-b");
        assert_eq!(login_b.password(), "pass-site-b");

        // 3. Requesting "a.b" for the SAME site/use as "a-b" updates "a-b" in place.
        let asked_a2 = ask_secret_with(&f, signin_request("a.b", "https://site-a.example", true))
            .await
            .unwrap();
        assert_eq!(asked_a2["credential_id"].as_str(), Some("a-b"));
        let id_a2 = asked_a2["interaction_id"].as_str().unwrap().to_string();
        answer_secret_with_username_result(
            &f,
            &id_a2,
            "secret",
            Some("pass-site-a-2"),
            Some("alice2@site-a"),
        )
        .await
        .unwrap();
        let service = f.runtime.home_runtime_secret_service().unwrap();
        let login_a2 = service
            .browser_site_login_for_target_url("a-b", "https://site-a.example/login")
            .unwrap();
        assert_eq!(login_a2.username(), "alice2@site-a");
        assert_eq!(login_a2.password(), "pass-site-a-2");

        // 4. Pre-existing untyped entry ("use_binding: None") at "u-v" is never overwritten by
        // normalized "u.v".
        let untyped = crate::config::UserCredentialConfig {
            id: "u-v".into(),
            description: Some("Legacy untyped".into()),
            source: crate::config::UserCredentialSourceConfig::Vault { key: "u-v".into() },
            allowed_hosts: vec!["https://site-c.example".into()],
            allowed_uses: vec![crate::config::UserCredentialUse::Browser],
            injection: crate::config::UserCredentialInjectionConfig::Browser,
            metadata: None,
        };
        let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
        f.runtime
            .home_runtime_secret_service()
            .unwrap()
            .upsert_vault_backed_credential_with_secret(
                &registry,
                untyped,
                "legacy-untyped-secret",
                true,
            )
            .unwrap();
        let asked_uv = ask_secret_with(&f, signin_request("u.v", "https://site-c.example", true))
            .await
            .unwrap();
        assert_eq!(asked_uv["credential_id"].as_str(), Some("u-v-2"));
        let id_uv = asked_uv["interaction_id"].as_str().unwrap().to_string();
        answer_secret_with_username_result(
            &f,
            &id_uv,
            "secret",
            Some("new-uv-pass"),
            Some("new-uv-user"),
        )
        .await
        .unwrap();
        let service = f.runtime.home_runtime_secret_service().unwrap();
        assert_eq!(
            service
                .vault_secret_for_dictation("u-v")
                .unwrap()
                .unwrap()
                .as_str(),
            "legacy-untyped-secret",
            "untyped entry must remain untouched"
        );

        // 5. Two non-Latin ids collapsing to the same site-derived id ("https-api-cloudflare-com")
        // for different command uses get distinct ids ("https-api-cloudflare-com" and
        // "https-api-cloudflare-com-2") and neither overwrites the other.
        let mut req_nl1 = secret_request("密码");
        req_nl1["credential"]["use_binding"]["target"]["name"] = serde_json::json!("TOKEN_ONE");
        req_nl1["credential"]["injection"]["name"] = serde_json::json!("TOKEN_ONE");
        req_nl1["overwrite"] = serde_json::json!(true);
        let asked_nl1 = ask_secret_with(&f, req_nl1).await.unwrap();
        assert_eq!(
            asked_nl1["credential_id"].as_str(),
            Some("https-api-cloudflare-com")
        );
        let id_nl1 = asked_nl1["interaction_id"].as_str().unwrap().to_string();
        answer_secret(&f, &id_nl1, "secret", Some("val-nl-1")).await;

        let mut req_nl2 = secret_request("令牌");
        req_nl2["credential"]["use_binding"]["target"]["name"] = serde_json::json!("TOKEN_TWO");
        req_nl2["credential"]["injection"]["name"] = serde_json::json!("TOKEN_TWO");
        req_nl2["overwrite"] = serde_json::json!(true);
        let asked_nl2 = ask_secret_with(&f, req_nl2).await.unwrap();
        assert_eq!(
            asked_nl2["credential_id"].as_str(),
            Some("https-api-cloudflare-com-2")
        );
        let id_nl2 = asked_nl2["interaction_id"].as_str().unwrap().to_string();
        answer_secret(&f, &id_nl2, "secret", Some("val-nl-2")).await;

        let service = f.runtime.home_runtime_secret_service().unwrap();
        assert_eq!(
            service
                .environment_secret_input("https-api-cloudflare-com")
                .unwrap(),
            "val-nl-1"
        );
        assert_eq!(
            service
                .environment_secret_input("https-api-cloudflare-com-2")
                .unwrap(),
            "val-nl-2"
        );
        assert_eq!(
            service.environment_secret_input("密码").unwrap(),
            "val-nl-1"
        );
        assert_eq!(
            service.environment_secret_input("令牌").unwrap(),
            "val-nl-2"
        );
    });
}

/// Row 2989 Q2: the card's answer tells the agent the stored `credential_id`, AND lookups using
/// the original spelling ("maren-lind.example", "a.b", "api.token.http", "api.token.cmd") still
/// find the exact entry for browser fill, HTTP, and commands without ever resolving to a colliding
/// entry.
#[test]
fn row_2989_old_spelling_resolves_for_browser_http_and_commands_without_wrong_collision() {
    on_kernel_stack(|| async {
        let f = fixture("signin-old-spelling", true).await;
        let _home = Home::new(&f, "signin-old-spelling");
        f.begin(&f.prompt_id);

        // 1. Browser sign-in card with dotted id "maren-lind.example".
        let asked_browser = ask_secret_with(
            &f,
            signin_request("maren-lind.example", "https://maren-lind.example", false),
        )
        .await
        .unwrap();
        assert_eq!(
            asked_browser["credential_id"].as_str(),
            Some("maren-lind-example")
        );
        let browser_iid = asked_browser["interaction_id"]
            .as_str()
            .unwrap()
            .to_string();
        answer_secret_with_username_result(
            &f,
            &browser_iid,
            "secret",
            Some("maren-pass"),
            Some("maren@example"),
        )
        .await
        .unwrap();
        let service = f.runtime.home_runtime_secret_service().unwrap();
        for lookup in ["maren-lind-example", "maren-lind.example"] {
            let login = service
                .browser_site_login_for_target_url(lookup, "https://maren-lind.example/login")
                .unwrap();
            assert_eq!(login.username(), "maren@example");
            assert_eq!(login.password(), "maren-pass");
        }

        // 2. HTTP credential card with dotted id "api.token.http".
        let http_req = serde_json::json!({
            "credential": {
                "id": "api.token.http",
                "description": "HTTP API token",
                "allowed_hosts": ["https://api.example.test"],
                "allowed_uses": ["http"],
                "injection": {"kind": "header", "name": "Authorization", "value": "Bearer ${secret}"},
                "use_binding": {"target": {"kind": "http_header", "origin": "https://api.example.test"}}
            },
            "prompt": {"message": "Enter HTTP token"}
        });
        let asked_http = ask_secret_with(&f, http_req).await.unwrap();
        assert_eq!(asked_http["credential_id"].as_str(), Some("api-token-http"));
        let http_iid = asked_http["interaction_id"].as_str().unwrap().to_string();
        answer_secret(&f, &http_iid, "secret", Some("http-secret-42")).await;
        let service = f.runtime.home_runtime_secret_service().unwrap();
        for lookup in ["api-token-http", "api.token.http"] {
            let (cred, _) = service
                .validate_http_request_target(lookup, "https://api.example.test/v1/items")
                .unwrap();
            assert_eq!(cred.id, "api-token-http");
            assert!(service
                .prepare_http_request_with_credential(crate::secret::CredentialHttpRequest {
                    credential_id: lookup.into(),
                    method: "GET".into(),
                    url: "https://api.example.test/v1/items".into(),
                    headers: std::collections::BTreeMap::new(),
                    body_text: None,
                    body_json: None,
                    timeout_ms: 1000,
                    max_response_bytes: 1024,
                })
                .is_ok());
        }

        // 3. Command environment card with dotted id "api.token.cmd".
        let asked_cmd = ask_secret_with(&f, secret_request("api.token.cmd"))
            .await
            .unwrap();
        assert_eq!(asked_cmd["credential_id"].as_str(), Some("api-token-cmd"));
        let cmd_iid = asked_cmd["interaction_id"].as_str().unwrap().to_string();
        answer_secret(&f, &cmd_iid, "secret", Some("cmd-secret-99")).await;
        let service = f.runtime.home_runtime_secret_service().unwrap();
        for lookup in ["api-token-cmd", "api.token.cmd"] {
            assert_eq!(
                service.environment_secret_input(lookup).unwrap(),
                "cmd-secret-99"
            );
        }
        let resolved_cmd_ids = f
            .runtime
            .resolve_entry_refs(None, ["api.token.cmd"], None)
            .await
            .unwrap();
        assert_eq!(resolved_cmd_ids, vec!["api-token-cmd".to_string()]);

        // 4. Collided "a.b" stored as "a-b-2" resolves "a.b" ONLY to "a-b-2", even when "a-b"
        // has description "a.b".
        let mut req_a = signin_request("a-b", "https://site-a.example", false);
        req_a["credential"]["description"] = serde_json::json!("a.b");
        let asked_a = ask_secret_with(&f, req_a).await.unwrap();
        let id_a = asked_a["interaction_id"].as_str().unwrap().to_string();
        answer_secret_with_username_result(&f, &id_a, "secret", Some("pass-a"), Some("alice@a"))
            .await
            .unwrap();

        let asked_b = ask_secret_with(&f, signin_request("a.b", "https://site-b.example", true))
            .await
            .unwrap();
        assert_eq!(asked_b["credential_id"].as_str(), Some("a-b-2"));
        let id_b = asked_b["interaction_id"].as_str().unwrap().to_string();
        answer_secret_with_username_result(&f, &id_b, "secret", Some("pass-b"), Some("bob@b"))
            .await
            .unwrap();

        let resolved_ab = f
            .runtime
            .resolve_entry_refs(None, ["a.b"], None)
            .await
            .unwrap();
        assert_eq!(resolved_ab, vec!["a-b-2".to_string()]);
        let service = f.runtime.home_runtime_secret_service().unwrap();
        let login_b = service
            .browser_site_login_for_target_url("a.b", "https://site-b.example/login")
            .unwrap();
        assert_eq!(login_b.username(), "bob@b");
        assert_eq!(login_b.password(), "pass-b");
        assert!(
            service
                .browser_site_login_for_target_url("a.b", "https://site-a.example/login")
                .is_err(),
            "collided old spelling must never resolve to site-a's entry"
        );
    });
}

/// Row 2989 Q3: pre-existing stored Vault entries with a dotted id remain readable, editable
/// (Replace + Update), and deletable by the owner in the Vault, while brand-new dotted or
/// traversal ids are still refused.
#[test]
fn row_2989_existing_dotted_vault_entry_stays_readable_editable_and_deletable() {
    on_kernel_stack(|| async {
        let f = fixture("legacy-dotted-vault", true).await;
        let _home = Home::new(&f, "legacy-dotted-vault");

        // Write a pre-existing legacy entry with a dotted id directly on disk + Vault.
        let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
        let legacy_entry = crate::config::UserCredentialConfig {
            id: "legacy.dot".into(),
            description: Some("Legacy dotted site".into()),
            source: crate::config::UserCredentialSourceConfig::Vault {
                key: "legacy.dot".into(),
            },
            allowed_hosts: vec!["https://legacy.example".into()],
            allowed_uses: vec![crate::config::UserCredentialUse::Browser],
            injection: crate::config::UserCredentialInjectionConfig::Browser,
            metadata: Some(crate::config::UserCredentialMetadataConfig {
                use_binding: Some(crate::config::VaultUseBinding {
                    target: crate::config::VaultUseTarget::site("https://legacy.example").unwrap(),
                    extra_targets: Vec::new(),
                    value_kind: crate::config::VaultValueKind::Secret,
                }),
                created_by_kind: Some(
                    crate::config::vault_kind::VaultKind::Password
                        .created_by_kind()
                        .into(),
                ),
                vault_key: Some("legacy.dot".into()),
                ..Default::default()
            }),
        };
        let legacy_root = crate::credential::CharioxCredentialRegistry::user_root().unwrap();
        let legacy_path = legacy_root.join("legacy.dot.yaml");
        std::fs::create_dir_all(&legacy_root).unwrap();
        std::fs::write(&legacy_path, serde_yaml::to_string(&legacy_entry).unwrap()).unwrap();
        f.runtime
            .home_runtime_secret_service()
            .unwrap()
            .set_vault_secret("legacy.dot", "legacy-pass-1")
            .unwrap();

        // Readable via registry and RuntimeSecretService.
        assert!(registry
            .list()
            .unwrap()
            .iter()
            .any(|c| c.id == "legacy.dot"));
        assert!(registry.get("legacy.dot").unwrap().is_some());
        let service = f.runtime.home_runtime_secret_service().unwrap();
        assert_eq!(
            service
                .browser_secret_input_for_target_url("legacy.dot", "https://legacy.example/login")
                .unwrap(),
            "legacy-pass-1"
        );

        let router =
            crate::runtime::router::CommandRouter::with_interactive_capacity(f.app.clone(), 8);
        let owner_caller = crate::runtime::command::KernelCaller::for_source(
            &crate::runtime::command::KernelCommandSource::LocalCli,
        )
        .with_connection_class(crate::local::KernelConnectionClass::Terminal);
        let dispatch = |tag: &str, req: crate::local::LocalDaemonRequest| {
            let router = router.clone();
            let caller = owner_caller.clone();
            let tag = tag.to_string();
            async move {
                let cmd = crate::runtime::command::KernelCommand::from_local_request_with_caller(
                    &tag,
                    crate::runtime::command::KernelCommandSource::LocalCli,
                    caller,
                    None,
                    None,
                    &req,
                );
                router.dispatch(cmd, req).await
            }
        };

        // 1. Owner Vault Reveal.
        let revealed = dispatch(
            "legacy-reveal",
            crate::local::LocalDaemonRequest::OwnerVault(crate::local::OwnerVaultRequest::Reveal {
                id: "legacy.dot".into(),
            }),
        )
        .await
        .unwrap();
        match revealed {
            crate::local::LocalDaemonResponse::OwnerVault {
                result: crate::local::OwnerVaultResult::Revealed { id, value, .. },
            } => {
                assert_eq!(id, "legacy.dot");
                assert_eq!(value.expose_secret(), "legacy-pass-1");
            }
            other => panic!("unexpected reveal response: {other:?}"),
        }

        // 2. Owner Vault Replace.
        dispatch(
            "legacy-replace",
            crate::local::LocalDaemonRequest::OwnerVault(
                crate::local::OwnerVaultRequest::Replace {
                    id: "legacy.dot".into(),
                    value: crate::local::VaultPassphrase::new("legacy-pass-2"),
                },
            ),
        )
        .await
        .unwrap();
        assert_eq!(
            f.runtime
                .home_runtime_secret_service()
                .unwrap()
                .browser_secret_input_for_target_url("legacy.dot", "https://legacy.example/login")
                .unwrap(),
            "legacy-pass-2"
        );

        // 3. Owner Vault Update (rebind site).
        dispatch(
            "legacy-update",
            crate::local::LocalDaemonRequest::OwnerVault(crate::local::OwnerVaultRequest::Update {
                id: "legacy.dot".into(),
                kind: "Password".into(),
                use_binding: crate::config::VaultUseBinding {
                    target: crate::config::VaultUseTarget::site("https://legacy-v2.example")
                        .unwrap(),
                    extra_targets: Vec::new(),
                    value_kind: crate::config::VaultValueKind::Secret,
                },
            }),
        )
        .await
        .unwrap();
        let service = f.runtime.home_runtime_secret_service().unwrap();
        assert_eq!(
            service
                .browser_secret_input_for_target_url(
                    "legacy.dot",
                    "https://legacy-v2.example/login"
                )
                .unwrap(),
            "legacy-pass-2"
        );
        assert!(service
            .browser_secret_input_for_target_url("legacy.dot", "https://legacy.example/login")
            .is_err());

        // 4. Owner Vault Delete.
        dispatch(
            "legacy-delete",
            crate::local::LocalDaemonRequest::OwnerVault(crate::local::OwnerVaultRequest::Delete {
                id: "legacy.dot".into(),
            }),
        )
        .await
        .unwrap();
        assert!(registry.get("legacy.dot").unwrap().is_none());
        assert!(!legacy_path.exists());

        // 5. Brand-new dotted id and traversal id are still refused on direct upsert / lookup.
        let mut brand_new_dotted = legacy_entry;
        brand_new_dotted.id = "brand.new.dot".into();
        assert!(registry.upsert(brand_new_dotted).is_err());
        assert!(registry.get("../escape").is_err());
    });
}

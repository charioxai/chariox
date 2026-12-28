// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! A message to an agent that never ran must not wait for the model list of its account. After a
//! kernel start there is no list yet, and finding one can take half a minute.
use super::subtree::{world, World};
use super::*;
use crate::durable_state::agent_lifecycle::InboxEvent;
use crate::provider::{OpenCodeProviderCatalog, OpenCodeProviderInfo, OpenCodeProviderModel};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

/// Far below the ten seconds the stand-in OpenCode is waited for.
const AT_ONCE: Duration = Duration::from_secs(3);
const OFFERED: &str = "opencode/big-pickle";
const NOT_OFFERED: &str = "opencode/not-in-account-free";

/// An OpenCode that offers the models named in a file, and notes the messages it takes. It connects
/// the tool servers it is asked for: a start waits for them before it looks at the model.
const ANSWERING_OPENCODE: &str = r#"
import http.server, json, os, re, sys, threading, time, urllib.parse
args = sys.argv[1:]
port = int(args[args.index("--port") + 1]) if "--port" in args else 0
root = os.path.dirname(os.path.abspath(__file__))
tool_servers = set()
def offered():
    with open(os.path.join(root, "opencode-offers")) as names:
        return [{"id": name, "providerID": "opencode", "name": name, "status": "active",
                 "enabled": True, "variants": []} for name in names.read().split()]
def answer_to(path):
    if path == "/api/info":
        return {"version": "2.6.7", "pid": os.getpid()}
    if path == "/api/config":
        return []
    if path == "/api/model":
        return {"data": offered()}
    if path == "/api/model/default":
        return {"data": {"id": "big-pickle", "providerID": "opencode"}}
    if path == "/api/provider":
        return {"data": [{"id": "opencode", "name": "OpenCode"}]}
    if path == "/api/mcp":
        return {"data": [{"name": name, "status": {"status": "connected"}}
                         for name in sorted(tool_servers)]}
    if path == "/api/session":
        return {"data": {"id": "ses-stand-in"}}
    if path == "/api/session/active":
        return {"data": {}}
    return {"data": []}
class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass
    def answer(self):
        asked = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        path = self.path.split("?", 1)[0]
        if path.endswith(("/model", "/prompt")) and self.command == "POST":
            with open(os.path.join(root, "opencode-taken"), "ab") as taken:
                taken.write(asked + b"\n")
        connects = re.fullmatch("/api/experimental/mcp/([^/]+)/connect", path)
        if connects and self.command == "POST":
            tool_servers.add(urllib.parse.unquote_plus(connects.group(1)))
        if path == "/api/event":
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(b": connected\n\n")
            self.wfile.flush()
            while True:
                time.sleep(1)
        body = json.dumps(answer_to(path)).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = answer
def end_with_the_test():
    while os.path.exists(__file__) and not os.path.exists(os.path.join(root, "catalog-release")):
        time.sleep(0.2)
    os._exit(0)
threading.Thread(target=end_with_the_test, daemon=True).start()
server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler)
server.daemon_threads = True
print(f"server listening on http://127.0.0.1:{server.server_port}", flush=True)
server.serve_forever()
"#;

/// A Room with a working sender, agents that never ran, and an OpenCode that starts, notes it and
/// then answers nothing until it is released, when it fails.
struct Room {
    world: World,
    origin_prompt_id: String,
    targets: Vec<String>,
    launches: std::path::PathBuf,
    release: std::path::PathBuf,
}

impl Drop for Room {
    fn drop(&mut self) {
        self.release();
    }
}

impl Room {
    /// The caller runs in its own process (`isolated_env_test!`): the stand-in is set in the
    /// environment.
    async fn new(label: &str, models: &[&str]) -> Self {
        let world = world(label).await;
        let launches = world._env.root.join("catalog-launches");
        let release = world._env.root.join("catalog-release");
        let answering = world._env.root.join("answering-opencode.py");
        let stand_in = world._env.root.join("stand-in-opencode.sh");
        std::fs::write(
            &stand_in,
            format!(
                "#!/bin/sh\n\
                 [ \"$1\" = --version ] && {{ echo \"opencode v2.6.7\"; exit 0; }}\n\
                 for a in \"$@\"; do\n\
                   if [ \"$a\" = serve ]; then\n\
                     echo started >> \"{}\"\n\
                     [ -f \"{}\" ] && exec python3 \"{}\" \"$@\"\n\
                     i=0\n\
                     while [ ! -f \"{}\" ] && [ \"$i\" -lt 600 ]; do\n\
                       sleep 0.05\n\
                       i=$((i + 1))\n\
                     done\n\
                     exit 1\n\
                   fi\n\
                 done\n\
                 exit 0\n",
                launches.display(),
                answering.display(),
                answering.display(),
                release.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("CHARIOX_OPENCODE_BIN", &stand_in);

        let mut app = world.app.lock().await;
        let targets = models
            .iter()
            .map(|model| {
                crate::app::KernelSessionService::new(&mut app)
                    .spawn_agent(
                        CreateAgentRequest::new(&world.room, "opencode")
                            .with_parent_agent_id(&world.ids["peer"])
                            .with_model(*model)
                            .with_effort("high"),
                    )
                    .unwrap()
                    .id()
                    .to_string()
            })
            .collect();
        let origin_prompt_id = app
            .sessions()
            .get_session(&world.room)
            .unwrap()
            .active_prompt_for_agent(&world.ids["peer"])
            .expect("the sender's turn runs")
            .id()
            .to_string();
        drop(app);
        Self {
            world,
            origin_prompt_id,
            targets,
            launches,
            release,
        }
    }

    fn release(&self) {
        let _ = std::fs::write(&self.release, "release");
    }

    /// From now on OpenCode answers, and offers `models` alone.
    fn answer_with(&self, models: &[&str]) {
        let root = &self.world._env.root;
        let names = models
            .iter()
            .map(|id| id.trim_start_matches("opencode/"))
            .collect::<Vec<_>>();
        std::fs::write(root.join("opencode-offers"), names.join("\n")).unwrap();
        std::fs::write(root.join("answering-opencode.py"), ANSWERING_OPENCODE).unwrap();
    }

    /// The models and messages OpenCode was given.
    fn taken(&self) -> String {
        std::fs::read_to_string(self.world._env.root.join("opencode-taken")).unwrap_or_default()
    }

    /// How often the message `sequence` failed to start its agent, while it is still tried.
    fn failed_starts(&self, sequence: u64) -> u64 {
        self.world
            .router
            .runtime_state
            .durable_state_store()
            .agent_start_failure(sequence)
            .unwrap()
            .map_or(0, |failure| failure.attempts)
    }

    /// The pause before the next try is over.
    async fn try_again(&self, target: usize, sequence: u64) {
        let runtime = &self.world.router.runtime_state;
        runtime
            .durable_state_store()
            .agent_ledger_sql_for_test(&format!(
                "UPDATE agent_inbox_start_failures SET retry_at_ms=1 WHERE sequence={sequence}"
            ));
        let _ = runtime
            .deliver_agent_inbox(&self.world.room, &self.targets[target])
            .await;
    }

    /// How often the sender was told, for a message that asked for a reply, that the agent cannot
    /// start. The targets are its children, so it also hears once that its child is gone.
    fn told_of_failed_starts(&self) -> usize {
        self.inbox(&self.world.ids["peer"])
            .iter()
            .filter(|event| {
                event.occurrence_id.starts_with("reply-terminal-")
                    && event.payload["public_answer"]["reason"] == "failed_start"
            })
            .count()
    }

    fn assert_told_of_failed_starts(&self, times: usize) {
        assert_eq!(
            self.told_of_failed_starts(),
            times,
            "the sender's inbox: {:?}",
            self.inbox(&self.world.ids["peer"])
                .iter()
                .map(|event| format!("{} {} {}", event.kind, event.occurrence_id, event.payload))
                .collect::<Vec<_>>()
        );
    }

    fn launches(&self) -> usize {
        std::fs::read_to_string(&self.launches).map_or(0, |text| text.lines().count())
    }

    /// Puts a list of exactly `models` in memory for the account the targets use.
    async fn hold_list(&self, models: &[&str]) {
        let app = self.world.app.lock().await;
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;
        let profile = app
            .provider_account_profile_registry()
            .get(owner, "opencode", "default")
            .unwrap();
        let key = crate::runtime::provider_catalog_control::provider_catalog_cache_key(
            owner,
            &crate::local::GetProviderCatalogRequest {
                provider: Some("opencode".into()),
                account_profiles: BTreeMap::from([("opencode".into(), profile.profile_id)]),
                ..Default::default()
            },
        );
        app.provider_catalog_projection_store().update_scoped(
            &key,
            OpenCodeProviderCatalog {
                all: vec![OpenCodeProviderInfo {
                    id: "opencode".into(),
                    name: "OpenCode".into(),
                    remote_machine_aliases: Vec::new(),
                    models: models
                        .iter()
                        .map(|id| {
                            let id = id.trim_start_matches("opencode/").to_string();
                            (
                                id.clone(),
                                OpenCodeProviderModel {
                                    id: id.clone(),
                                    name: id,
                                    status: "active".into(),
                                    aliases: Vec::new(),
                                    limit: None,
                                    variants: BTreeMap::new(),
                                    service_tiers: Vec::new(),
                                    default_service_tier: None,
                                },
                            )
                        })
                        .collect(),
                }],
                default: BTreeMap::from([("opencode".into(), "big-pickle".into())]),
                connected: vec!["opencode".into()],
            },
        );
    }

    async fn send(&self, target: usize) -> Result<serde_json::Value, DaemonError> {
        self.world
            .router
            .dispatch_authenticated_runtime_tool_call(
                &self.world.tokens["peer"],
                "chariox.send_agent_message",
                serde_json::json!({
                    "agent": self.targets[target],
                    "message": "reply with ok",
                    "origin_prompt_id": self.origin_prompt_id,
                    "reply_requested": true,
                }),
            )
            .await
            .map(|result| result.payload)
    }

    fn inbox(&self, agent: &str) -> Vec<InboxEvent> {
        self.world
            .router
            .runtime_state
            .durable_state_store()
            .agent_inbox(&self.world.room, agent, 0)
            .unwrap()
    }

    /// What the agent's own pane shows.
    fn pane(&self, agent: &str) -> String {
        self.world
            .router
            .operational_history_store
            .load_session_history_entries(&self.world.room, Some(agent))
            .unwrap()
            .into_iter()
            .map(|entry| entry.text)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting until {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[test]
fn a_message_is_accepted_at_once_while_the_model_list_is_still_being_found() {
    crate::test_support::isolated_env_test!();
    run_large_stack_async_test("message-no-list-slow", || async {
        let room = Room::new("message-no-list-slow", &[OFFERED]).await;

        let sent = tokio::time::timeout(AT_ONCE, room.send(0))
            .await
            .expect("the sender must not wait for the model list")
            .expect("no list can refuse the model");

        assert!(
            matches!(sent["status"].as_str(), Some("starting" | "queued")),
            "{sent}"
        );
        assert_eq!(room.inbox(&room.targets[0]).len(), 1);
    });
}

#[test]
fn three_messages_wait_neither_for_the_model_list_nor_for_each_other() {
    crate::test_support::isolated_env_test!();
    run_large_stack_async_test("message-no-list-fails", || async {
        let room = Room::new("message-no-list-fails", &[OFFERED, OFFERED, OFFERED]).await;

        let (first, second, third) = tokio::time::timeout(AT_ONCE, async {
            tokio::join!(room.send(0), room.send(1), room.send(2))
        })
        .await
        .expect("no sender may wait for the search, nor for the sender before it");
        for sent in [first, second, third] {
            sent.expect("a search that has not ended refuses nothing");
        }
    });
}

/// The start of an agent waits for no list either, whoever wrote to it.
#[test]
fn an_agent_that_never_ran_starts_without_waiting_for_the_model_list() {
    crate::test_support::isolated_env_test!();
    run_large_stack_async_test("start-no-list", || async {
        let room = Room::new("start-no-list", &[OFFERED, OFFERED, OFFERED]).await;
        let runtime = &room.world.router.runtime_state;
        let start = |target: usize| {
            runtime.resolve_prompt_agent_selection(&room.world.room, &room.targets[target])
        };

        let (first, second, third) = tokio::time::timeout(AT_ONCE, async {
            tokio::join!(start(0), start(1), start(2))
        })
        .await
        .expect("a named model and variant need no list, and no start waits for another");
        for started in [first, second, third] {
            started.expect("no list can refuse the model");
        }
        assert_eq!(room.launches(), 0, "nobody asked OpenCode for its models");
    });
}

/// Without a stored variant the start needs the list, as before row 2399: one search, not two.
#[test]
fn an_agent_without_a_stored_variant_searches_for_the_model_list_once() {
    crate::test_support::isolated_env_test!();
    run_large_stack_async_test("start-no-variant", || async {
        let room = Room::new("start-no-variant", &[OFFERED]).await;
        let agent = {
            let mut app = room.world.app.lock().await;
            crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    CreateAgentRequest::new(&room.world.room, "opencode").with_model(OFFERED),
                )
                .unwrap()
                .id()
                .to_string()
        };
        room.release();

        room.world
            .router
            .runtime_state
            .resolve_prompt_agent_selection(&room.world.room, &agent)
            .await
            .expect("a list that cannot be read does not refuse the stored model");

        assert_eq!(room.launches(), 1);
    });
}

/// No list, and OpenCode itself does not offer the model: its list may still be growing, so the
/// start is tried again, and the message goes through once the model is there.
#[test]
fn a_model_the_provider_offers_at_the_second_try_gets_the_message() {
    crate::test_support::isolated_env_test!();
    run_large_stack_async_test("start-model-appears", || async {
        let room = Room::new("start-model-appears", &[NOT_OFFERED]).await;
        room.answer_with(&[OFFERED]);

        tokio::time::timeout(AT_ONCE, room.send(0))
            .await
            .expect("the sender must not wait for the model list")
            .expect("the message is taken");
        let sequence = room.inbox(&room.targets[0])[0].sequence;
        until("OpenCode refused the model once", || {
            room.failed_starts(sequence) == 1
        })
        .await;
        room.answer_with(&[OFFERED, NOT_OFFERED]);
        room.try_again(0, sequence).await;

        until("OpenCode has the message", || {
            room.taken().contains("reply with ok")
        })
        .await;
        assert!(
            room.taken().contains("not-in-account-free"),
            "it runs on its own model: {}",
            room.taken()
        );
        room.assert_told_of_failed_starts(0);
    });
}

/// The model never comes: the sender hears it when the tries are spent, and nothing hangs.
#[test]
fn a_model_the_provider_never_offers_is_told_in_the_end_and_the_next_message_is_taken() {
    crate::test_support::isolated_env_test!();
    run_large_stack_async_test("start-model-never", || async {
        use crate::durable_state::agent_lifecycle::start_failures::START_ATTEMPTS;

        let room = Room::new("start-model-never", &[NOT_OFFERED]).await;
        room.answer_with(&[OFFERED]);
        let target = &room.targets[0];

        tokio::time::timeout(AT_ONCE, room.send(0))
            .await
            .expect("the sender must not wait for the model list")
            .expect("the message is taken");
        let first = room.inbox(target)[0].sequence;
        for tried in 1..START_ATTEMPTS {
            until("OpenCode refused the model again", || {
                room.failed_starts(first) == tried
            })
            .await;
            room.assert_told_of_failed_starts(0);
            room.try_again(0, first).await;
        }
        until("the sender hears that the agent cannot start", || {
            room.told_of_failed_starts() != 0
        })
        .await;
        room.assert_told_of_failed_starts(1);
        let said = room.pane(target);
        assert!(said.contains("No more retries"), "{said}");
        assert_eq!(room.taken(), "", "no other model got the message");

        room.world
            .router
            .runtime_state
            .sweep_agent_lifecycle()
            .await
            .unwrap();
        tokio::time::timeout(AT_ONCE, room.send(0))
            .await
            .expect("the first message must not hold back the next")
            .expect("the next message is taken");
        let next = room.inbox(target).last().unwrap().sequence;
        assert!(next > first);
        until("the next message is tried too", || {
            room.failed_starts(next) == 1
        })
        .await;
    });
}

/// The list can arrive between the message and the start.
#[test]
fn a_wrong_model_found_at_the_start_is_told_to_the_sender_at_once() {
    crate::test_support::isolated_env_test!();
    run_large_stack_async_test("start-list-wrong-model", || async {
        use crate::durable_state::agent_lifecycle::{occurrence, Operation};

        let room = Room::new("start-list-wrong-model", &[NOT_OFFERED]).await;
        room.hold_list(&[OFFERED]).await;
        let runtime = &room.world.router.runtime_state;
        let store = runtime.durable_state_store();
        let (sender, target) = (&room.world.ids["peer"], &room.targets[0]);
        store
            .agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: room.world.room.clone(),
                agent: sender.clone(),
                prompt: room.origin_prompt_id.clone(),
                run: None,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
        let task = store
            .agent_turn_task(&room.world.room, sender, &room.origin_prompt_id)
            .unwrap()
            .expect("the sender's turn has a task");
        let mut message = occurrence(
            &room.world.room,
            target,
            sender,
            "queued-before-the-list",
            "message",
            serde_json::json!({"message": "reply with ok"}),
        );
        message.urgent = true;
        message.reply_requested = true;
        store
            .agent_lifecycle(Operation::Send {
                task: task.task_id,
                prompt: room.origin_prompt_id.clone(),
                event: message,
            })
            .unwrap();

        let refused = runtime
            .deliver_agent_inbox(&room.world.room, target)
            .await
            .expect_err("the list does not offer the model");
        assert!(refused.to_string().contains("unknown model"), "{refused}");

        // Written with the refusal: no sweep has to run first.
        room.assert_told_of_failed_starts(1);
        let said = room.pane(target);
        assert!(
            !said.contains("Next retry"),
            "a model the account does not offer is not tried again: {said}"
        );
    });
}

#[test]
fn a_fresh_model_list_still_refuses_a_wrong_model_before_the_message_is_kept() {
    crate::test_support::isolated_env_test!();
    run_large_stack_async_test("message-list-wrong-model", || async {
        let room = Room::new("message-list-wrong-model", &[NOT_OFFERED]).await;
        room.hold_list(&[OFFERED]).await;

        let refused = tokio::time::timeout(AT_ONCE, room.send(0))
            .await
            .expect("a list in memory answers at once")
            .expect_err("the list does not offer the model");

        assert!(
            refused
                .to_string()
                .contains(&format!("unknown model \"{NOT_OFFERED}\"")),
            "{refused}"
        );
        assert!(room.inbox(&room.targets[0]).is_empty());
        assert_eq!(room.launches(), 0);
    });
}

/// An old list may miss a model the account has got since, so it alone refuses nothing.
#[test]
fn an_old_model_list_neither_refuses_a_message_nor_holds_it_back() {
    crate::test_support::isolated_env_test!();
    run_large_stack_async_test("message-old-list", || async {
        let room = Room::new("message-old-list", &[NOT_OFFERED]).await;
        room.hold_list(&[OFFERED]).await;
        room.world
            .app
            .lock()
            .await
            .provider_catalog_projection_store()
            .invalidate();

        tokio::time::timeout(AT_ONCE, room.send(0))
            .await
            .expect("the sender must not wait for a fresh list")
            .expect("an old list alone must not refuse the model");

        assert_eq!(room.inbox(&room.targets[0]).len(), 1);
    });
}

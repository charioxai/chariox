//! What a client receives, recorded from a real kernel: the replies to the requests Cloud's tests
//! answer for the kernel, taken from the kernel's own request path and serialization and written to
//! `tests/client-wire/`. Cloud copies these files and its tests read them instead of shapes typed
//! by hand, so a test can never hold a field the kernel does not send. A kernel change that alters
//! one of these replies fails here until the files are recorded again and the diff is reviewed:
//! `CHARIOX_UPDATE_CLIENT_WIRE=1 cargo test -p chariox-kernel --test client_wire`.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[path = "support/real_kernel.rs"]
mod real_kernel;
use real_kernel::{connect, request, Kernel, Socket};

const RECORD_COMMAND: &str =
    "CHARIOX_UPDATE_CLIENT_WIRE=1 cargo test -p chariox-kernel --test client_wire";

/// The Codex app-server of the hot-reload tests: signed in, with one model.
const FAKE_CODEX: &str = include_str!("hot_reload/fake_codex.py");

/// The kernel each file is recorded from.
const NO_PROVIDER: &str = "a kernel with no provider CLI";
const CODEX_SIGNED_IN: &str =
    "a kernel with Codex signed in (tests/hot_reload/fake_codex.py and a login file in CODEX_HOME)";
const CODEX_ACCOUNTS: &str = "a kernel with two Codex accounts that offer different models \
    (tests/hot_reload/fake_codex.py; a login file and models.json in each account's CODEX_HOME, the second linked)";

/// What each Codex account's `model/list` answers: model, display name and reasoning efforts. The
/// two lists are those of the two accounts of the Mac kernel Cloud's pickers were first tested with.
type ListedModel = (&'static str, &'static str, &'static [&'static str]);
const LOW_TO_MAX: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const LOW_TO_ULTRA: &[&str] = &["low", "medium", "high", "xhigh", "max", "ultra"];
const DEFAULT_ACCOUNT_MODELS: &[ListedModel] = &[
    ("gpt-6.1-sol", "GPT-6.1-Sol", LOW_TO_ULTRA),
    ("gpt-6.1-terra", "GPT-6.1 Terra", LOW_TO_ULTRA),
    ("gpt-6-astra", "GPT-6-Astra", LOW_TO_ULTRA),
    ("gpt-6-sol", "GPT-6-Sol", LOW_TO_ULTRA),
    ("gpt-6-luna", "GPT-6-Luna", LOW_TO_MAX),
    ("gpt-5.6-sol", "GPT-5.6-Sol", LOW_TO_ULTRA),
    ("gpt-5.6-terra", "GPT-5.6-Terra", LOW_TO_ULTRA),
    ("gpt-5.6-luna", "GPT-5.6-Luna", LOW_TO_MAX),
];
const LINKED_ACCOUNT_MODELS: &[ListedModel] = &[
    ("gpt-6-luna", "GPT-6-Luna", LOW_TO_MAX),
    ("gpt-5.6-terra", "GPT-5.6-Terra", LOW_TO_ULTRA),
    ("gpt-5.6-luna", "GPT-5.6-Luna", LOW_TO_MAX),
];

/// Values that differ on every run or machine. Each is read at its JSON pointer and replaced by
/// its placeholder wherever it appears in the recorded files, so the files are the same bytes on
/// any machine.
const PLACEHOLDERS: &[(&str, &str, &str)] = &[
    (
        "client-catalog-snapshot",
        "/ClientCatalogSnapshot/snapshot/revisions/provider_accounts",
        "<provider-accounts-revision>",
    ),
    (
        "client-catalog-snapshot-codex-signed-in",
        "/ClientCatalogSnapshot/snapshot/revisions/provider_accounts",
        "<provider-accounts-revision>",
    ),
    (
        "client-catalog-snapshot-two-codex-accounts",
        "/ClientCatalogSnapshot/snapshot/revisions/provider_accounts",
        "<provider-accounts-revision>",
    ),
    (
        "client-catalog-snapshot-codex-default-account",
        "/ClientCatalogSnapshot/snapshot/revisions/provider_accounts",
        "<provider-accounts-revision>",
    ),
    (
        "client-catalog-snapshot-codex-linked-account",
        "/ClientCatalogSnapshot/snapshot/revisions/provider_accounts",
        "<provider-accounts-revision>",
    ),
    ("session-state", "/SessionState/session/id", "<session-id>"),
    (
        "session-state",
        "/SessionState/session/agents/0/id",
        "<agent-id>",
    ),
    (
        "session-state",
        "/SessionState/session/agents/0/agent_ref",
        "<agent-ref>",
    ),
    (
        "session-state",
        "/SessionState/session/host_daemon_id",
        "<kernel-id>",
    ),
    (
        "session-state",
        "/SessionState/session/host_machine_id",
        "<machine-id>",
    ),
    (
        "session-state",
        "/SessionState/session/project_id",
        "<project-id>",
    ),
    (
        "session-state",
        "/SessionState/session/workspace_id",
        "<project-dir>",
    ),
    (
        "session-state",
        "/SessionState/room_workflows/revision",
        "<room-workflows-revision>",
    ),
];

/// In every catalog snapshot, each account's random profile id becomes `<{provider}-profile-id>` for
/// the provider's default account and `<{label}-profile-id>` for any other, and the times it was
/// last checked and its usage last read become [`RECORDED_AT_MS`].
const PROFILE_IDS: &str = "/ClientCatalogSnapshot/snapshot/provider_accounts";

/// Times keep their number type: each becomes this instant (2026-01-01T00:00:00Z).
const RECORDED_AT_MS: u64 = 1_767_225_600_000;
const TIMES: &[(&str, &str)] = &[
    ("session-state", "/SessionState/session/created_at_ms"),
    ("session-state", "/SessionState/session/last_activity_at_ms"),
    ("session-state", "/SessionState/session/last_used_at_ms"),
    (
        "session-state",
        "/SessionState/session/agents/0/created_at_ms",
    ),
    (
        "session-state",
        "/SessionState/session/agents/0/last_activity_at_ms",
    ),
];

/// One recorded reply: its file name, the kernel it came from, the request and the reply.
struct Recorded {
    name: &'static str,
    kernel: &'static str,
    request: Value,
    reply: Value,
}

fn wire_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/client-wire")
}

/// A Unix socket path holds at most 107 bytes and a build host's temp directory can be long (the
/// farm's is), so each kernel's socket lives in a short directory of its own, as in hot_reload.rs.
fn short_socket(scenario: &str) -> PathBuf {
    PathBuf::from(format!("/tmp/cw-{}-{scenario}/k.sock", std::process::id()))
}

fn stop(kernel: Kernel, scenario: &str) {
    drop(kernel);
    let _ = std::fs::remove_dir_all(short_socket(scenario).parent().unwrap());
}

fn catalog_snapshot_request() -> Value {
    json!({"GetClientCatalogSnapshot": {"scope": {"provider": null, "account_profiles": {},
        "execution_location": {"kind": "local"}}, "known": null}})
}

/// The catalog of one Codex account, asked the way a client asks for an account's pickers.
fn account_catalog_request(profile_id: &str) -> Value {
    json!({"GetClientCatalogSnapshot": {"scope": {"provider": "codex",
        "account_profiles": {"codex": profile_id}, "execution_location": {"kind": "local"}},
        "known": null}})
}

async fn ask(
    socket: &mut Socket,
    name: &'static str,
    kernel: &'static str,
    body: Value,
) -> Recorded {
    let reply = request(socket, body.clone())
        .await
        .unwrap_or_else(|error| panic!("the kernel refused {name}: {error}"));
    Recorded {
        name,
        kernel,
        request: body,
        reply,
    }
}

/// No provider CLI and no tool on PATH, so every machine records the same replies.
async fn record_without_providers(scratch: &Path) -> Vec<Recorded> {
    let empty_path = scratch.join("empty-path");
    std::fs::create_dir_all(&empty_path).unwrap();
    let kernel = real_kernel::start(
        scratch,
        &[
            ("PATH", empty_path.into_os_string()),
            (
                "CHARIOX_DAEMON_SOCKET",
                short_socket("no-provider").into_os_string(),
            ),
        ],
        None,
    );
    let mut socket = connect(&kernel).await;
    let mut recorded = vec![
        ask(
            &mut socket,
            "client-catalog-snapshot",
            NO_PROVIDER,
            catalog_snapshot_request(),
        )
        .await,
        ask(
            &mut socket,
            "provider-command-catalogs",
            NO_PROVIDER,
            json!({"GetProviderCommandCatalogs": null}),
        )
        .await,
        ask(
            &mut socket,
            "provider-catalog",
            NO_PROVIDER,
            json!({"GetProviderCatalog": {}}),
        )
        .await,
    ];
    // The session state of one new Room, created the way the New Room dialog creates it.
    let project = scratch.join("project").display().to_string();
    let created = request(
        &mut socket,
        json!({"CreateSession": {"workspace_id": project, "worktree_id": project, "alias": "Release"}}),
    )
    .await
    .expect("the kernel creates the Room");
    let session_id = created["SessionCreated"]["session"]["id"].clone();
    recorded.push(
        ask(
            &mut socket,
            "session-state",
            NO_PROVIDER,
            json!({"GetSessionState": {"session_id": session_id}}),
        )
        .await,
    );
    stop(kernel, "no-provider");
    recorded
}

/// What the kernel runs the fake Codex with (Bubblewrap, setpriv, env) and the fake's python3,
/// linked from the test runner's PATH into a directory of their own: no provider CLI is on it.
fn codex_tools(scratch: &Path) -> OsString {
    let bin = scratch.join("tools");
    std::fs::create_dir_all(&bin).unwrap();
    let runner_path = std::env::var_os("PATH").expect("PATH must name python3 and bwrap");
    for tool in ["python3", "bwrap", "setpriv", "env"] {
        let found = std::env::split_paths(&runner_path)
            .map(|directory| directory.join(tool))
            .find(|candidate| candidate.is_file())
            .unwrap_or_else(|| panic!("{tool} must be on PATH to record a signed-in Codex"));
        std::os::unix::fs::symlink(found, bin.join(tool)).unwrap();
    }
    bin.into_os_string()
}

/// A signed-in Codex home: discovery asks Codex about the login only when CODEX_HOME holds one.
/// With `models`, its `model/list` answers those instead of the fake's one model.
fn codex_home(home: &Path, models: Option<&[ListedModel]>) {
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(home.join("auth.json"), r#"{"OPENAI_API_KEY":"fixture"}"#).unwrap();
    if let Some(models) = models {
        let listed: Vec<Value> = models
            .iter()
            .enumerate()
            .map(|(index, (model, name, efforts))| {
                let efforts: Vec<Value> = efforts
                    .iter()
                    .map(|effort| json!({"reasoningEffort": effort, "description": effort}))
                    .collect();
                json!({"id": model, "model": model, "displayName": name, "isDefault": index == 0,
                    "supportedReasoningEfforts": efforts, "defaultReasoningEffort": "medium"})
            })
            .collect();
        std::fs::write(home.join("models.json"), Value::Array(listed).to_string()).unwrap();
    }
    // A linked account's folder must be private to its user.
    std::fs::set_permissions(home, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
}

/// A kernel whose Codex is the fake app-server, signed in with the login in `home`.
fn start_with_fake_codex(scratch: &Path, home: &Path, scenario: &str) -> Kernel {
    std::fs::create_dir_all(scratch.join("codex-record")).unwrap();
    std::fs::write(scratch.join("fake_codex.py"), FAKE_CODEX).unwrap();
    let codex = scratch.join("codex");
    std::fs::write(
        &codex,
        format!(
            "#!/bin/sh\nexec python3 {} \"$@\"\n",
            scratch.join("fake_codex.py").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&codex, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    real_kernel::start(
        scratch,
        &[
            ("PATH", codex_tools(scratch)),
            ("CHARIOX_CODEX_BIN", codex.into_os_string()),
            (
                "CHARIOX_FAKE_CODEX_RECORD",
                scratch.join("codex-record").into_os_string(),
            ),
            ("CODEX_HOME", home.as_os_str().to_os_string()),
            (
                "CHARIOX_DAEMON_SOCKET",
                short_socket(scenario).into_os_string(),
            ),
        ],
        None,
    )
}

/// Asks until the snapshot in the reply is `ready`: the kernel finds logins and models after it
/// starts or links an account, and a client that asks before then sees the state before.
async fn ask_until(
    socket: &mut Socket,
    name: &'static str,
    kernel: &'static str,
    body: Value,
    waiting_for: &str,
    ready: impl Fn(&Value) -> bool,
) -> Recorded {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let recorded = ask(socket, name, kernel, body.clone()).await;
        let snapshot = &recorded.reply["ClientCatalogSnapshot"]["snapshot"];
        if ready(snapshot) {
            return recorded;
        }
        assert!(
            Instant::now() < deadline,
            "{waiting_for} took longer than 60 s: {snapshot}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

fn codex_connected(snapshot: &Value) -> bool {
    snapshot["provider_catalog"]["connected"]
        .as_array()
        .is_some_and(|ids| ids.contains(&json!("codex")))
}

fn codex_model_count(snapshot: &Value) -> usize {
    snapshot["provider_catalog"]["all"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|provider| provider["id"] == "codex")
        .and_then(|provider| provider["models"].as_object())
        .map_or(0, |models| models.len())
}

fn codex_accounts(snapshot: &Value) -> Vec<&Value> {
    snapshot["provider_accounts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|account| account["provider"] == "codex")
        .collect()
}

async fn record_with_codex_signed_in(scratch: &Path) -> Vec<Recorded> {
    let home = scratch.join("codex-home");
    codex_home(&home, None);
    let kernel = start_with_fake_codex(scratch, &home, "codex");
    let mut socket = connect(&kernel).await;
    let snapshot = ask_until(
        &mut socket,
        "client-catalog-snapshot-codex-signed-in",
        CODEX_SIGNED_IN,
        catalog_snapshot_request(),
        "Codex signing in",
        codex_connected,
    )
    .await;
    stop(kernel, "codex");
    vec![snapshot]
}

/// Two Codex accounts with different models: the kernel's own and a second one linked from its
/// folder. Each account's catalog comes from its own Codex, started with its CODEX_HOME.
async fn record_with_two_codex_accounts(scratch: &Path) -> Vec<Recorded> {
    let (home, linked) = (scratch.join("codex-home"), scratch.join("codex-linked"));
    codex_home(&home, Some(DEFAULT_ACCOUNT_MODELS));
    codex_home(&linked, Some(LINKED_ACCOUNT_MODELS));
    let kernel = start_with_fake_codex(scratch, &home, "codex-accounts");
    let mut socket = connect(&kernel).await;
    let first = ask_until(
        &mut socket,
        "client-catalog-snapshot-two-codex-accounts",
        CODEX_ACCOUNTS,
        catalog_snapshot_request(),
        "Codex signing in with its models",
        |snapshot| codex_model_count(snapshot) == DEFAULT_ACCOUNT_MODELS.len(),
    )
    .await;
    let default_profile = codex_accounts(&first.reply["ClientCatalogSnapshot"]["snapshot"])
        .into_iter()
        .find(|account| account["is_default"] == true)
        .and_then(|account| account["profile_id"].as_str())
        .expect("Codex has a default account")
        .to_string();
    let linked_reply = request(
        &mut socket,
        json!({"LinkProviderAccountProfile": {"provider": "codex", "label": "codex-secondary",
            "path": linked.display().to_string()}}),
    )
    .await
    .expect("the kernel links the second Codex account");
    let linked_profile = linked_reply["ProviderAccountProfile"]["profile"]["profile_id"]
        .as_str()
        .expect("the linked account has a profile id")
        .to_string();
    request(
        &mut socket,
        json!({"RefreshProviderAccountProfile": {"provider": "codex", "account_profile": linked_profile}}),
    )
    .await
    .expect("the kernel checks the linked account's login");
    let mut recorded = vec![
        ask_until(
            &mut socket,
            "client-catalog-snapshot-two-codex-accounts",
            CODEX_ACCOUNTS,
            catalog_snapshot_request(),
            "both Codex accounts signing in",
            |snapshot| {
                let accounts = codex_accounts(snapshot);
                accounts.len() == 2
                    && accounts
                        .iter()
                        .all(|account| account["auth_state"] == "authenticated")
                    && codex_model_count(snapshot) == DEFAULT_ACCOUNT_MODELS.len()
            },
        )
        .await,
    ];
    for (name, profile, models) in [
        (
            "client-catalog-snapshot-codex-default-account",
            &default_profile,
            DEFAULT_ACCOUNT_MODELS,
        ),
        (
            "client-catalog-snapshot-codex-linked-account",
            &linked_profile,
            LINKED_ACCOUNT_MODELS,
        ),
    ] {
        recorded.push(
            ask_until(
                &mut socket,
                name,
                CODEX_ACCOUNTS,
                account_catalog_request(profile),
                "the account's own Codex models",
                |snapshot| codex_model_count(snapshot) == models.len(),
            )
            .await,
        );
    }
    stop(kernel, "codex-accounts");
    recorded
}

fn pointed<'a>(recorded: &'a mut [Recorded], file: &str, pointer: &str) -> &'a mut Value {
    recorded
        .iter_mut()
        .find(|entry| entry.name == file)
        .and_then(|entry| entry.reply.pointer_mut(pointer))
        .unwrap_or_else(|| {
            panic!("{file} has no value at {pointer}: the reply changed shape, update the placeholder list in this test")
        })
}

/// Each file's text, with every per-run value replaced by its placeholder.
fn files(mut recorded: Vec<Recorded>) -> Vec<(Recorded, String)> {
    let mut values: Vec<(String, String)> = Vec::new();
    for (file, pointer, placeholder) in PLACEHOLDERS {
        let value = pointed(&mut recorded, file, pointer);
        let text = value
            .as_str()
            .unwrap_or_else(|| panic!("{file} {pointer} is not a string"))
            .to_string();
        values.push((text, placeholder.to_string()));
    }
    for entry in &mut recorded {
        for account in entry
            .reply
            .pointer_mut(PROFILE_IDS)
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            let name = if account["is_default"] == true {
                account["provider"].as_str()
            } else {
                account["label"].as_str()
            }
            .expect("an account names its provider and label");
            let profile = account["profile_id"]
                .as_str()
                .expect("an account has a profile id");
            values.push((profile.to_string(), format!("<{name}-profile-id>")));
            for time in ["/last_validated_at_ms", "/usage/observed_at_ms"] {
                if let Some(time) = account.pointer_mut(time) {
                    *time = json!(RECORDED_AT_MS);
                }
            }
        }
    }
    for (file, pointer) in TIMES {
        let time = pointed(&mut recorded, file, pointer);
        assert!(
            time.is_u64(),
            "{file} {pointer} is not a time in milliseconds"
        );
        *time = json!(RECORDED_AT_MS);
    }
    // Longest first, so a value that contains another (a path, a branch) is replaced whole.
    values.sort_by_key(|(value, _)| std::cmp::Reverse(value.len()));
    let replace = |text: String| {
        values.iter().fold(text, |text, (value, placeholder)| {
            text.replace(value, placeholder)
        })
    };
    recorded
        .into_iter()
        .map(|mut entry| {
            entry.request = serde_json::from_str(&replace(entry.request.to_string())).unwrap();
            let text = replace(serde_json::to_string_pretty(&entry.reply).unwrap() + "\n");
            (entry, text)
        })
        .collect()
}

fn manifest(files: &[(Recorded, String)]) -> String {
    let entries: BTreeMap<String, Value> = files
        .iter()
        .map(|(entry, text)| {
            let sha256 = format!("{:x}", Sha256::digest(text.as_bytes()));
            (
                format!("{}.json", entry.name),
                json!({"kernel": entry.kernel, "request": entry.request, "sha256": sha256}),
            )
        })
        .collect();
    let mut placeholders: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (file, pointer, name) in PLACEHOLDERS {
        placeholders
            .entry(name.to_string())
            .or_default()
            .push(format!("{file} {pointer}"));
    }
    placeholders
        .entry("<{provider}-profile-id>".to_string())
        .or_default()
        .push(format!(
            "every catalog snapshot {PROFILE_IDS}/*/profile_id of a default account"
        ));
    placeholders
        .entry("<{label}-profile-id>".to_string())
        .or_default()
        .push(format!(
            "every catalog snapshot {PROFILE_IDS}/*/profile_id of any other account"
        ));
    placeholders
        .entry(RECORDED_AT_MS.to_string())
        .or_default()
        .push(format!(
            "every catalog snapshot {PROFILE_IDS}/*/last_validated_at_ms and */usage/observed_at_ms"
        ));
    for (file, pointer) in TIMES {
        placeholders
            .entry(RECORDED_AT_MS.to_string())
            .or_default()
            .push(format!("{file} {pointer}"));
    }
    serde_json::to_string_pretty(&json!({
        "local_protocol": chariox_kernel::local::LOCAL_DAEMON_PROTOCOL_VERSION,
        "recorded_by": "apps/kernel/tests/client_wire.rs",
        "record_again": RECORD_COMMAND,
        "placeholders": placeholders,
        "files": entries,
    }))
    .unwrap()
        + "\n"
}

#[test]
fn clients_receive_the_recorded_replies() {
    let scratch = std::env::temp_dir().join(format!("client-wire-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let recorded = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let mut recorded = record_without_providers(&scratch.join("no-provider")).await;
            recorded.extend(record_with_codex_signed_in(&scratch.join("codex-signed-in")).await);
            recorded.extend(record_with_two_codex_accounts(&scratch.join("codex-accounts")).await);
            recorded
        });
    let _ = std::fs::remove_dir_all(&scratch);
    let files = files(recorded);
    let mut expected: BTreeMap<String, String> = files
        .iter()
        .map(|(entry, text)| (format!("{}.json", entry.name), text.clone()))
        .collect();
    expected.insert("manifest.json".to_string(), manifest(&files));

    let dir = wire_dir();
    if std::env::var_os("CHARIOX_UPDATE_CLIENT_WIRE").is_some() {
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in &expected {
            std::fs::write(dir.join(name), text).unwrap();
        }
        return;
    }
    let present: Vec<String> = std::fs::read_dir(&dir)
        .map(|entries| {
            entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    let mut problems = Vec::new();
    for name in present.iter().filter(|name| !expected.contains_key(*name)) {
        problems.push(format!("{name} is no reply the kernel is asked for"));
    }
    for (name, text) in &expected {
        let recorded = std::fs::read_to_string(dir.join(name)).unwrap_or_default();
        if recorded == *text {
            continue;
        }
        let line = recorded
            .lines()
            .zip(text.lines())
            .position(|(left, right)| left != right)
            .unwrap_or_else(|| recorded.lines().count().min(text.lines().count()));
        problems.push(format!(
            "{name} differs from what the kernel sends now, from line {}:\n  recorded: {}\n  kernel:   {}",
            line + 1,
            recorded.lines().nth(line).unwrap_or("(end of file)"),
            text.lines().nth(line).unwrap_or("(end of file)"),
        ));
    }
    assert!(
        problems.is_empty(),
        "apps/kernel/tests/client-wire/ is not what clients receive:\n{}\n\
         Cloud's tests read these files. If the change is intended, record them again and commit the diff:\n  {RECORD_COMMAND}",
        problems.join("\n")
    );
}

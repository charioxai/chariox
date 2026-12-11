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

/// In every catalog snapshot, each account's random profile id becomes `<{provider}-profile-id>`.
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
    (
        "client-catalog-snapshot-codex-signed-in",
        "/ClientCatalogSnapshot/snapshot/provider_accounts/0/last_validated_at_ms",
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

async fn record_with_codex_signed_in(scratch: &Path) -> Vec<Recorded> {
    for directory in ["codex-home", "codex-record"] {
        std::fs::create_dir_all(scratch.join(directory)).unwrap();
    }
    // Discovery asks Codex about the login only when CODEX_HOME holds one.
    std::fs::write(
        scratch.join("codex-home/auth.json"),
        r#"{"OPENAI_API_KEY":"fixture"}"#,
    )
    .unwrap();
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
    let kernel: Kernel = real_kernel::start(
        scratch,
        &[
            ("PATH", codex_tools(scratch)),
            ("CHARIOX_CODEX_BIN", codex.into_os_string()),
            (
                "CHARIOX_FAKE_CODEX_RECORD",
                scratch.join("codex-record").into_os_string(),
            ),
            ("CODEX_HOME", scratch.join("codex-home").into_os_string()),
            (
                "CHARIOX_DAEMON_SOCKET",
                short_socket("codex").into_os_string(),
            ),
        ],
        None,
    );
    let mut socket = connect(&kernel).await;
    // The kernel finds the login in its discovery pass after it starts; a client that asks
    // before then sees Codex signed out.
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let snapshot = ask(
            &mut socket,
            "client-catalog-snapshot-codex-signed-in",
            CODEX_SIGNED_IN,
            catalog_snapshot_request(),
        )
        .await;
        let connected =
            &snapshot.reply["ClientCatalogSnapshot"]["snapshot"]["provider_catalog"]["connected"];
        if connected
            .as_array()
            .is_some_and(|ids| ids.contains(&json!("codex")))
        {
            stop(kernel, "codex");
            return vec![snapshot];
        }
        assert!(
            Instant::now() < deadline,
            "Codex was not signed in within 60 s: {connected}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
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
    for entry in &recorded {
        for account in entry
            .reply
            .pointer(PROFILE_IDS)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let provider = account["provider"]
                .as_str()
                .expect("an account names its provider");
            let profile = account["profile_id"]
                .as_str()
                .expect("an account has a profile id");
            values.push((profile.to_string(), format!("<{provider}-profile-id>")));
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
        .push(format!("every catalog snapshot {PROFILE_IDS}/*/profile_id"));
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

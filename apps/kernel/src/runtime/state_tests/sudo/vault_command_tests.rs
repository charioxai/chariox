//! MP-08 / MP-09 / MP-10 / MP-11 VAUDIT S2: Vault capture from a command and
//! use as env/stdin through the real MCP router and real child processes.
//! Live provider acceptance is the separate drill.
use super::tests::{fixture, fixture_with_options, Fixture};
use super::vault_tests::{call, elevated, names, owner_unlocks, unlock, vault_path};
use super::*;
use serde_json::{json, Value};

// The public tool names, pinned literally so these tests also run on the base.
const CAPTURE: &str = "chariox.vault.capture_command";
const USE_ENV: &str = "chariox.vault.use_env";
const CAPTURE_FILE: &str = "chariox.vault.capture_file";
const WRITE_FILE: &str = "chariox.vault.write_file";
const COPY_FOR_USE: &str = "chariox.vault.copy_for_use";
const ROOM_RUN_COMMAND: &str = "chariox.room.run_command";
const COMMANDS_DOCS: &str = "chariox.commands.docs";
const REMOVE_CAPTURE: &str = "chariox.vault.remove_capture";
const VAULT_GENERATE: &str = "chariox.vault.generate";
const SECRET: &str = "sk_test_51CaptureValue9f8e7d";

fn printing(text: &str) -> Value {
    json!(["/bin/sh", "-c", format!("printf '%s\\n' '{text}'")])
}

async fn capture(
    f: &Fixture,
    request_id: &str,
    argv: Value,
    extract: Value,
) -> Result<Value, DaemonError> {
    call(
        f,
        CAPTURE,
        json!({"request_id": request_id, "argv": argv, "host": "api.example.com",
            "label": "example key", "extract": extract, "use_binding":{"target":{"kind":"command_environment","name":"KEY","origin":"https://api.example.com"}}}),
    )
    .await
}

fn stored(f: &Fixture, handle: &str) -> zeroize::Zeroizing<String> {
    let service = f.state.home_runtime_secret_service().unwrap();
    let binding = service
        .credential(handle)
        .unwrap()
        .metadata
        .as_ref()
        .unwrap()
        .use_binding
        .as_ref()
        .unwrap();
    zeroize::Zeroizing::new(
        service
            .workspace_secret_input_for_target(handle, &binding.target)
            .unwrap(),
    )
}

fn workspace(f: &Fixture) -> std::path::PathBuf {
    f.run.working_directory().unwrap().to_path_buf()
}

#[tokio::test]
async fn s2_ordinary_agents_capture_and_use_without_sudo() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    let catalog = names(&f);
    assert!(catalog.iter().any(|name| name == CAPTURE));
    assert!(catalog.iter().any(|name| name == USE_ENV));
    let captured = capture(&f, "key", printing(SECRET), json!({"kind":"stdout"}))
        .await
        .unwrap();
    let handle = captured["credential_id"].as_str().unwrap();
    let used = call(
        &f,
        USE_ENV,
        json!({"origin":"https://api.example.com","argv":["/usr/bin/env"],"env":{"KEY":handle}}),
    )
    .await
    .unwrap();
    assert!(!used.to_string().contains(SECRET));
    assert!(used["stdout"]
        .as_str()
        .unwrap()
        .contains(&format!("KEY=[vault:{handle}]")));
    let body = "first line\n\nsecond line with literal $(false) and 'quotes'\n";
    let used = call(
        &f,
        USE_ENV,
        json!({"origin":"https://api.example.com","argv":["/bin/sh", "-c",
            "printf '%s%s' \"$1\" \"$KEY\"", "print-argument", body],"env":{"KEY":handle}}),
    )
    .await
    .unwrap();
    assert_eq!(used["exit_code"], 0);
    assert_eq!(used["stdout"], format!("{body}[vault:{handle}]"));
    let marker = workspace(&f).join("must-not-run");
    assert!(call(&f,USE_ENV,json!({"origin":"https://api.example.com","argv":["/usr/bin/touch",marker],"env":{"KEY":"missing"}})).await.is_err());
    assert!(!marker.exists());
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn captured_command_refuses_a_different_origin_or_environment_name() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    let captured = capture(&f, "one-use", printing(SECRET), json!({"kind":"stdout"}))
        .await
        .unwrap();
    let handle = captured["credential_id"].as_str().unwrap();
    for (name, origin) in [
        ("KEY", "https://other.example.com"),
        ("OTHER", "https://api.example.com"),
    ] {
        let marker = workspace(&f).join(format!("wrong-{name}"));
        let result = call(
            &f,
            USE_ENV,
            json!({"origin":origin,"argv":["/usr/bin/touch",marker],"env":{name:handle}}),
        )
        .await;
        assert!(
            result.is_err(),
            "a captured entry must refuse a different origin or environment name"
        );
        assert!(!marker.exists(), "refused uses must never run the command");
    }
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn capture_requires_a_binding_before_command_or_file_access() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    let marker = workspace(&f).join("unbound-command-ran");
    let missing = call(
        &f,
        CAPTURE,
        json!({"request_id":"unbound", "host":"api.example.com",
        "argv":["/usr/bin/touch",marker]}),
    )
    .await;
    assert!(missing.is_err());
    assert!(!marker.exists());
    let created = capture(&f, "retry", printing(SECRET), json!({"kind":"stdout"}))
        .await
        .unwrap();
    let changed = call(&f,CAPTURE,json!({"request_id":"retry", "host":"api.example.com", "argv":["/usr/bin/touch",marker],
        "use_binding":{"target":{"kind":"command_environment","name":"OTHER","origin":"https://api.example.com"}}})).await;
    assert!(changed.is_err());
    assert!(!marker.exists());
    let id = created["credential_id"].as_str().unwrap();
    let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
    let mut unbound = registry.get(id).unwrap().unwrap();
    unbound.id = "unbound-entry".into();
    unbound.source = crate::config::UserCredentialSourceConfig::Vault {
        key: "unbound-entry".into(),
    };
    unbound.metadata = None;
    registry.upsert(unbound).unwrap();
    assert!(call(&f,USE_ENV,json!({"origin":"https://api.example.com","argv":["/usr/bin/touch",marker],"env":{"KEY":"unbound-entry"}})).await.is_err());
    assert!(!marker.exists());
    assert!(call(
        &f,
        CAPTURE_FILE,
        json!({"request_id":"unbound-file","path":"missing","host":"api.example.com"})
    )
    .await
    .is_err());
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn s2_capture_stores_the_printed_value_and_never_returns_it() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let turn = elevated(&f);
    unlock(&f);
    let runs = workspace(&f).join("runs");
    // The command counts its runs, so a retry that re-ran it would show.
    let argv = json!([
        "/bin/sh",
        "-c",
        format!(
            "echo run >> '{}'; printf 'created\\ntoken: %s\\n' '{SECRET}'; echo noise >&2",
            runs.display()
        )
    ]);
    let created = capture(
        &f,
        "stripe-key",
        argv.clone(),
        json!({"kind": "regex", "pattern": r"token: (\S+)", "group": 1}),
    )
    .await
    .unwrap();
    let handle = created["credential_id"].as_str().unwrap().to_string();
    assert!(handle.starts_with("cap-"), "{created}");
    assert_eq!(
        created,
        json!({"credential_id": handle, "label": "example key", "host": "api.example.com",
            "length": SECRET.len(), "created": true})
    );
    assert_eq!(stored(&f, &handle).as_str(), SECRET);
    let session =
        serde_json::to_string(&f.state.owned.session_snapshot(&turn.session_id).unwrap()).unwrap();
    assert!(!session.contains(SECRET));
    let retried = capture(&f, "stripe-key", argv, json!({"kind": "stdout"}))
        .await
        .unwrap();
    assert_eq!(retried["credential_id"], handle.as_str());
    assert_eq!(retried["created"], false);
    assert_eq!(std::fs::read_to_string(&runs).unwrap(), "run\n");
    let credential = crate::credential::CharioxCredentialRegistry::user()
        .unwrap()
        .get(&handle)
        .unwrap()
        .unwrap();
    assert_eq!(credential.allowed_hosts, ["api.example.com"]);
    assert_eq!(
        credential.allowed_uses,
        [crate::config::UserCredentialUse::Env]
    );
    let metadata = credential.metadata.unwrap();
    assert_eq!(metadata.created_by_kind.as_deref(), Some("vault_capture"));
    assert_eq!(
        metadata.created_by_id.as_deref(),
        Some(turn.agent_id.as_str())
    );
    // JSON field extraction.
    let json_key = capture(
        &f,
        "json-key",
        printing(&format!(r#"{{"data":{{"key":"{SECRET}-json"}}}}"#)),
        json!({"kind": "json", "pointer": "/data/key"}),
    )
    .await
    .unwrap();
    assert_eq!(
        stored(&f, json_key["credential_id"].as_str().unwrap()).as_str(),
        format!("{SECRET}-json")
    );
    // Failures say what went wrong without the output they looked at.
    for (request, argv, extract) in [
        (
            "failed",
            json!(["/bin/sh", "-c", format!("echo {SECRET}; exit 3")]),
            json!({"kind": "stdout"}),
        ),
        (
            "unmatched",
            printing(SECRET),
            json!({"kind": "regex", "pattern": "absent (x)"}),
        ),
        (
            "not-json",
            printing(SECRET),
            json!({"kind": "json", "pointer": "/key"}),
        ),
    ] {
        let message = capture(&f, request, argv, extract)
            .await
            .unwrap_err()
            .to_string();
        assert!(message.contains("nothing was stored"), "{message}");
        assert!(!message.contains(SECRET), "{request}: {message}");
    }
    f.state
        .revoke_sudo(Some("local"), Some(&turn.entry_id), "explicit_revoke")
        .unwrap();
    assert!(capture(
        &f,
        "after-revoke",
        printing(SECRET),
        json!({"kind": "stdout"})
    )
    .await
    .is_err());
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn s2_use_env_injects_values_and_masks_this_output() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let turn = elevated(&f);
    unlock(&f);
    let created = capture(&f, "key", printing(SECRET), json!({"kind": "stdout"}))
        .await
        .unwrap();
    let handle = created["credential_id"].as_str().unwrap().to_string();
    let stdin_capture = call(
        &f,
        CAPTURE,
        json!({"request_id":"stdin", "host":"api.example.com", "argv":printing(SECRET),
        "use_binding":{"target":{"kind":"command_stdin","origin":"https://api.example.com"}}}),
    )
    .await
    .unwrap();
    let stdin_handle = stdin_capture["credential_id"].as_str().unwrap();
    let received = workspace(&f).join("received");
    let arguments = json!({"origin":"https://api.example.com","argv": ["/bin/sh", "-c",
        format!("printf '%s' \"$KEY\" > '{}'; echo \"key=$KEY\"; cat; echo \"err $KEY\" >&2; exit 4", received.display())],
        "env": {"KEY": handle}, "stdin": stdin_handle});
    assert!(!arguments.to_string().contains(SECRET));
    let used = call(&f, USE_ENV, arguments).await.unwrap();
    // The command really got the value; the model gets only the mask.
    assert_eq!(std::fs::read_to_string(&received).unwrap(), SECRET);
    let mask = format!("[vault:{handle}]");
    assert_eq!(
        used,
        json!({"status": "exited", "exit_code": 4, "stdout": format!("key={mask}\n{mask}"),
            "stderr": format!("err {mask}\n"), "truncated": false})
    );
    let session =
        serde_json::to_string(&f.state.owned.session_snapshot(&turn.session_id).unwrap()).unwrap();
    assert!(!session.contains(SECRET));
    let started = std::time::Instant::now();
    let slow = call(
        &f,
        USE_ENV,
        json!({"origin":"https://api.example.com","argv": ["/bin/sleep", "30"], "env": {"KEY": handle}, "timeout_seconds": 1}),
    )
    .await
    .unwrap();
    assert_eq!(slow["status"], "timed_out");
    assert!(started.elapsed() < Duration::from_secs(15));
    for refused in [
        json!({"origin":"https://api.example.com","argv": ["/bin/true"]}),
        json!({"origin":"https://api.example.com","argv": ["/bin/true"], "env": {"BAD-NAME": handle}}),
        json!({"origin":"https://api.example.com","argv": ["/bin/true"], "env": {"K": "missing"}}),
        json!({"origin":"https://api.example.com","argv": ["/bin/true"], "env": {"KEY": handle}, "cwd": "../.."}),
    ] {
        assert!(
            call(&f, USE_ENV, refused.clone()).await.is_err(),
            "{refused}"
        );
    }
    f.state
        .revoke_sudo(Some("local"), Some(&turn.entry_id), "explicit_revoke")
        .unwrap();
    std::fs::remove_file(&received).unwrap();
    assert!(call(&f, USE_ENV,
        json!({"origin":"https://api.example.com","argv": ["/bin/sh", "-c", format!("printf x > '{}'", received.display())], "env": {"KEY": handle}}))
    .await
    .is_err());
    assert!(!received.exists());
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn s2_use_env_refuses_credentials_not_made_for_commands() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    elevated(&f);
    unlock(&f);
    // An owner's terminal credential is not an environment credential.
    f.state
        .home_runtime_secret_service()
        .unwrap()
        .upsert_vault_backed_credential_with_secret(
            &crate::credential::CharioxCredentialRegistry::user().unwrap(),
            crate::config::UserCredentialConfig {
                id: "owner-terminal".into(),
                description: None,
                source: crate::config::UserCredentialSourceConfig::Vault {
                    key: "owner-terminal".into(),
                },
                allowed_hosts: Vec::new(),
                allowed_uses: vec![crate::config::UserCredentialUse::Pty],
                injection: crate::config::UserCredentialInjectionConfig::Pty,
                metadata: None,
            },
            "s2-owner-terminal-value",
            false,
        )
        .unwrap();
    let marker = workspace(&f).join("must-not-run");
    let refused = call(
        &f,
        USE_ENV,
        json!({"origin":"https://api.example.com","argv": ["/usr/bin/touch", marker], "env": {"K": "owner-terminal"}}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(refused.contains("no declared use"), "{refused}");
    assert!(!marker.exists());
}

// MP-08 / MP-09 / MP-10 / MP-11: downloaded JSON keys must be replaced as JSON values.
#[tokio::test]
async fn capture_file_replaces_only_the_selected_json_value() {
    crate::test_support::isolated_env_test!();
    for value in [
        json!("line1\nline2"),
        json!(123456),
        json!("quoted \"key\" and \\ path"),
    ] {
        let f = fixture();
        elevated(&f);
        unlock(&f);
        let source = workspace(&f).join("downloaded-key.json");
        let original = json!({"keys":[{"private_key":value,"unselected":value}],"version":1});
        std::fs::write(&source, serde_json::to_vec(&original).unwrap()).unwrap();
        let captured = call(&f, CAPTURE_FILE, json!({
            "request_id":"downloaded-json", "path":"downloaded-key.json", "host":"api.example.com",
            "use_binding":{"target":{"kind":"file","path":workspace(&f).join("key.pem")}},
            "extract":{"kind":"json","pointer":"/keys/0/private_key"}, "replace_with_handle":true
        })).await.unwrap();
        let handle = captured["credential_id"].as_str().unwrap();
        let rewritten: Value = serde_json::from_slice(&std::fs::read(&source).unwrap()).unwrap();
        assert_eq!(captured["replaced_with_handle"], true);
        assert_eq!(
            rewritten["keys"][0]["private_key"],
            format!("${{chariox:{handle}}}")
        );
        assert_eq!(
            rewritten["keys"][0]["unselected"], value,
            "only the selected pointer is rewritten"
        );
        assert_eq!(rewritten["version"], 1);
        let expected = match &value {
            Value::String(value) => value.clone(),
            _ => value.to_string(),
        };
        assert_eq!(stored(&f, handle).as_str(), expected);
        assert!(!captured.to_string().contains(&expected));
    }
}

/// Row 956: an agent reaches the whole machine, so the Vault takes a file from anywhere it can
/// read (here a browser download outside the workspace), and says why when it cannot.
#[tokio::test]
async fn capture_file_takes_a_readable_file_outside_the_workspace() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    elevated(&f);
    unlock(&f);
    let downloads = crate::test_temp_dir::TestTempDir::new("r956-browser-downloads");
    let download = downloads.path().join("client_secret.json");
    std::fs::write(
        &download,
        format!("{{\"installed\":{{\"client_secret\":\"{SECRET}\"}}}}"),
    )
    .unwrap();
    assert!(!download.starts_with(workspace(&f)));
    let captured = call(&f, CAPTURE_FILE, json!({
        "request_id":"browser-download", "path": download, "host":"oauth2.googleapis.com",
        "use_binding":{"target":{"kind":"command_stdin","origin":"https://oauth2.googleapis.com"}},
        "extract":{"kind":"json","pointer":"/installed/client_secret"}
    })).await.unwrap();
    assert!(!captured.to_string().contains(SECRET), "{captured}");
    assert_eq!(
        stored(&f, captured["credential_id"].as_str().unwrap()).as_str(),
        SECRET
    );
    for (request_id, path) in [
        ("missing", downloads.path().join("not-there.json")),
        ("directory", downloads.path().to_path_buf()),
    ] {
        let refused = call(&f, CAPTURE_FILE, json!({
            "request_id": request_id, "path": path, "host":"oauth2.googleapis.com",
            "use_binding":{"target":{"kind":"command_stdin","origin":"https://oauth2.googleapis.com"}}
        })).await.unwrap_err();
        assert!(
            refused.to_string().contains(&path.display().to_string()),
            "{refused}"
        );
    }
}

#[tokio::test]
async fn capture_file_reports_replacement_only_after_a_real_change() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    elevated(&f);
    let source = workspace(&f).join("pulled.env");
    std::fs::write(&source, SECRET).unwrap();
    let captured = call(
        &f,
        CAPTURE_FILE,
        json!({
            "request_id":"changed-source", "path":"pulled.env", "host":"api.example.com",
            "use_binding":{"target":{"kind":"file","path":workspace(&f).join("output.env")}},
            "replace_with_handle":true
        }),
    );
    let owner = owner_unlocks(&f, &f.request.session_id, || {
        std::fs::write(&source, "owner changed this file while unlocking").unwrap();
    });
    let (result, ()) = tokio::join!(captured, owner);
    let result = result.unwrap();
    assert_eq!(result["replaced_with_handle"], false);
    assert_eq!(
        std::fs::read_to_string(&source).unwrap(),
        "owner changed this file while unlocking"
    );
    assert_eq!(
        stored(&f, result["credential_id"].as_str().unwrap()).as_str(),
        SECRET
    );
}

#[tokio::test]
async fn s4_capture_file_and_write_file_move_values_through_the_kernel() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let turn = elevated(&f);
    unlock(&f);
    let catalog = names(&f);
    assert!(
        catalog.iter().any(|name| name == CAPTURE_FILE),
        "{catalog:?}"
    );
    assert!(catalog.iter().any(|name| name == WRITE_FILE), "{catalog:?}");
    let pulled = workspace(&f).join(".env.local");
    std::fs::write(&pulled, format!("# pulled\nAPI_KEY={SECRET}\nOTHER=1\n")).unwrap();
    std::fs::create_dir(workspace(&f).join("config")).unwrap();
    let captured = call(
        &f,
        CAPTURE_FILE,
        json!({"request_id": "pulled", "path": ".env.local",
        "host": "api.example.com", "use_binding":{"target":{"kind":"file","path":workspace(&f).join("config/.env")}}, "extract": {"kind": "regex", "pattern": "(?m)^API_KEY=(.+)$"},
        "replace_with_handle": true}),
    )
    .await
    .unwrap();
    let handle = captured["credential_id"].as_str().unwrap().to_string();
    assert!(!captured.to_string().contains(SECRET), "{captured}");
    assert_eq!(captured["replaced_with_handle"], true);
    assert_eq!(stored(&f, &handle).as_str(), SECRET);
    assert_eq!(
        std::fs::read_to_string(&pulled).unwrap(),
        format!("# pulled\nAPI_KEY=${{chariox:{handle}}}\nOTHER=1\n")
    );
    assert!(call(
        &f,
        USE_ENV,
        json!({"origin":"https://api.example.com","argv":["/bin/true"],"env":{"KEY":handle}})
    )
    .await
    .is_err());
    let wrong = workspace(&f).join("wrong.env");
    assert!(call(
        &f,
        WRITE_FILE,
        json!({"path":"wrong.env","template":"KEY={{KEY}}","values":{"KEY":handle}})
    )
    .await
    .is_err());
    assert!(!wrong.exists());
    assert!(call(
        &f,
        CAPTURE_FILE,
        json!({"request_id":"pulled","path":"missing-source", "host":"api.example.com",
        "use_binding":{"target":{"kind":"file","path":wrong}}})
    )
    .await
    .is_err());
    let written = call(
        &f,
        WRITE_FILE,
        json!({"path": "config/.env",
        "template": "# app\nAPI_KEY={{KEY}}\nAGAIN={{KEY}}\n", "values": {"KEY": handle}}),
    )
    .await
    .unwrap();
    assert!(!written.to_string().contains(SECRET), "{written}");
    let target = workspace(&f).join("config/.env");
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        format!("# app\nAPI_KEY={SECRET}\nAGAIN={SECRET}\n")
    );
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let session =
        serde_json::to_string(&f.state.owned.session_snapshot(&turn.session_id).unwrap()).unwrap();
    assert!(!session.contains(SECRET));
    for refused in [
        json!({"path": "../outside.env", "template": "K={{K}}", "values": {"K": handle}}),
        json!({"path": "/tmp/outside.env", "template": "K={{K}}", "values": {"K": handle}}),
        json!({"path": "x.env", "template": "no placeholder", "values": {"K": handle}}),
        json!({"path": "x.env", "template": "K={{K}}", "values": {"K": "missing"}}),
        json!({"path": "x.env", "template": "K={{K}}", "values": {"K": handle}, "mode": "rw"}),
    ] {
        assert!(
            call(&f, WRITE_FILE, refused.clone()).await.is_err(),
            "{refused}"
        );
    }
    assert!(!workspace(&f).join("x.env").exists());
    assert!(call(
        &f,
        CAPTURE_FILE,
        json!({"request_id": "escape", "path": "../../etc/hostname",
        "host": "api.example.com"})
    )
    .await
    .is_err());
    std::fs::remove_file(&target).unwrap();
    std::fs::remove_dir(workspace(&f).join("config")).unwrap();
    let retry = call(
        &f,
        CAPTURE_FILE,
        json!({"request_id":"pulled","path":"missing-source", "host":"api.example.com",
        "use_binding":{"target":{"kind":"file","path":target}}}),
    )
    .await
    .unwrap();
    assert_eq!(retry["credential_id"], handle);
    assert_eq!(retry["created"], false);
    f.state
        .revoke_sudo(Some("local"), Some(&turn.entry_id), "explicit_revoke")
        .unwrap();
    assert!(call(
        &f,
        WRITE_FILE,
        json!({"path": "late.env", "template": "K={{K}}", "values": {"K": handle}})
    )
    .await
    .is_err());
    assert!(!workspace(&f).join("late.env").exists());
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn ordinary_vault_capture_retains_the_provider_command_mode() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    f.state
        .owned
        .provider_store
        .update_run_execution_config(
            f.run.id(),
            crate::provider::AgentExecutionMode::Plan,
            crate::provider::AgentPermissionLevel::Yolo,
        )
        .unwrap();
    let marker = workspace(&f).join("must-not-execute-in-plan");
    let argv = json!([
        "/bin/sh",
        "-c",
        format!("touch '{}'; printf '%s' '{SECRET}'", marker.display())
    ]);
    let failure = capture(&f, "plan-capture", argv, json!({"kind":"stdout"}))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        failure.contains("This Room cannot run this command")
            && failure.contains("Plan mode")
            && failure.contains("Build mode"),
        "unexpected refusal: {failure}"
    );
    assert!(
        !failure.contains("watched processes") && !failure.contains("unrestricted build run"),
        "internal wording leaked: {failure}"
    );
    assert!(!marker.exists());
    assert!(crate::credential::load_user_credentials()
        .unwrap()
        .is_empty());
    assert!(f.state.owned.sudo_turns.lock().unwrap().is_empty());
    f.state.shutdown_cleanup().await.unwrap();
}

// "Just this once" lasts a minute; a capture command may run four. The unlock stays open
// while the command runs, so the value it prints is stored, and the Vault locks after.
#[tokio::test]
async fn a_once_only_unlock_stays_open_until_a_long_capture_is_stored() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    crate::secret::unlock_chariox_encrypted_vault(
        vault_path(&f),
        super::tests::PASSKEY,
        crate::secret::VaultUnlockLease::SingleUse,
    )
    .unwrap();
    let started = workspace(&f).join("once-started");
    let release = workspace(&f).join("once-release");
    let argv = json!([
        "/bin/sh",
        "-c",
        format!(
            "touch '{}'; while [ ! -f '{}' ]; do sleep 0.02; done; printf '%s' '{SECRET}'",
            started.display(),
            release.display()
        )
    ]);
    let status = || crate::secret::chariox_encrypted_vault_status(vault_path(&f)).unwrap();
    let running = async {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let open_until = status().expires_at_ms.expect("a once-only unlock expires");
        std::fs::write(&release, "go").unwrap();
        open_until
    };
    let (captured, open_until) = tokio::join!(
        capture(&f, "once-only", argv, json!({"kind":"stdout"})),
        running
    );
    let captured = captured.unwrap();
    assert!(
        open_until >= crate::session::unix_epoch_ms() + 4 * 60_000,
        "the unlock outlasts the longest capture command"
    );
    assert!(
        !status().unlocked,
        "the once-only unlock ends with the store"
    );
    unlock(&f);
    assert_eq!(
        stored(&f, captured["credential_id"].as_str().unwrap()).as_str(),
        SECRET
    );
    f.state.shutdown_cleanup().await.unwrap();
}

// MP-08 / MP-09 / MP-10 / MP-11: the user Stop path must settle Vault children.
#[tokio::test]
async fn r10_cancel_prompt_settles_vault_command_before_side_effect() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let turn = elevated(&f);
    unlock(&f);
    let started = workspace(&f).join("cancel-started");
    let effect = workspace(&f).join("cancel-effect");
    let argv = json!([
        "/bin/sh",
        "-c",
        format!(
            "touch '{}'; sleep 2; touch '{}'; printf '%s' '{SECRET}'",
            started.display(),
            effect.display()
        )
    ]);
    let operation = capture(&f, "cancel-owned", argv, json!({"kind":"stdout"}));
    let cancel = async {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let request = LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
            session_id: f.request.session_id.clone(),
            attachment_id: f.request.attachment_id.clone(),
            target_agent_id: Some(turn.agent_id.clone()),
            expected_prompt_id: turn.prompt_id.clone(),
            expected_stop_ends: None,
        });
        let command = crate::runtime::command::KernelCommand::from_local_request(
            "stop-vault",
            None,
            None,
            &request,
        );
        f.router.dispatch(command, request).await.unwrap();
    };
    let (result, ()) = tokio::join!(operation, cancel);
    let no_effect = !effect.exists();
    let settled = f.state.owned.agent_wakes.processes.count() == 0;
    f.state.shutdown_cleanup().await.unwrap();
    assert!(
        result.is_err(),
        "cancelled prompt cannot complete a Vault command"
    );
    assert!(
        no_effect,
        "Stop must terminate the command before its delayed side effect"
    );
    assert!(
        settled,
        "Stop must physically settle the owned process group"
    );
}

#[tokio::test]
async fn r10_overlapping_capture_retries_run_command_once() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    let started = workspace(&f).join("retry-started");
    let runs = workspace(&f).join("overlapping-runs");
    let release = workspace(&f).join("retry-release");
    let argv = json!(["/bin/sh", "-c", format!(
        "echo run >> '{}'; touch '{}'; while [ ! -f '{}' ]; do sleep 0.02; done; printf '%s' '{SECRET}'",
        runs.display(), started.display(), release.display()
    )]);
    let first = capture(&f, "overlapping", argv.clone(), json!({"kind":"stdout"}));
    let retry = async {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        capture(&f, "overlapping", argv, json!({"kind":"stdout"})).await
    };
    let finish = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        std::fs::write(&release, "go").unwrap();
    };
    let (first, retry, ()) = tokio::join!(first, retry, finish);
    let runs = std::fs::read_to_string(runs).unwrap();
    f.state.shutdown_cleanup().await.unwrap();
    let first = first.unwrap();
    let retry = retry.unwrap();
    assert_eq!(first["credential_id"], retry["credential_id"]);
    assert_eq!(retry["created"], false);
    assert_eq!(
        runs.lines().count(),
        1,
        "overlapping retry must wait for the original command settlement"
    );
}

#[tokio::test]
async fn r10_dropped_capture_waiter_keeps_claim_until_commit() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    let started = workspace(&f).join("dropped-started");
    let runs = workspace(&f).join("dropped-runs");
    let release = workspace(&f).join("dropped-release");
    let argv = json!(["/bin/sh", "-c", format!(
        "echo run >> '{}'; touch '{}'; while [ ! -f '{}' ]; do sleep 0.02; done; printf '%s' '{SECRET}'",
        runs.display(), started.display(), release.display()
    )]);
    let mut first = Box::pin(capture(
        &f,
        "dropped",
        argv.clone(),
        json!({"kind":"stdout"}),
    ));
    tokio::select! {
        result = &mut first => panic!("capture finished before release: {result:?}"),
        () = async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !started.exists() { tokio::time::sleep(Duration::from_millis(10)).await; }
            }).await.unwrap();
        } => {}
    }
    drop(first);
    let retry = capture(&f, "dropped", argv, json!({"kind":"stdout"}));
    let finish = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        std::fs::write(&release, "go").unwrap();
    };
    let (retry, ()) = tokio::join!(retry, finish);
    let runs = std::fs::read_to_string(runs).unwrap();
    f.state.shutdown_cleanup().await.unwrap();
    assert_eq!(
        retry.unwrap()["created"],
        false,
        "the detached original must commit its result"
    );
    assert_eq!(
        runs.lines().count(),
        1,
        "dropping an MCP waiter must not release the running capture claim"
    );
}

/// Stop uses the same cancellation entry point as a user's CancelActivePrompt.
#[tokio::test]
async fn vault_command_stops_when_its_prompt_is_cancelled_after_tool_drop() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let turn = elevated(&f);
    unlock(&f);
    let captured = capture(&f, "cancel-key", printing(SECRET), json!({"kind":"stdout"}))
        .await
        .unwrap();
    let started = workspace(&f).join("cancel-started");
    let marker = workspace(&f).join("cancel-must-not-run");
    {
        let arguments = json!({"origin":"https://api.example.com", "env":{"KEY":captured["credential_id"]},
            "argv":["/bin/sh", "-c", format!("touch '{}'; sleep 2; touch '{}'", started.display(), marker.display())]});
        let pending = call(&f, USE_ENV, arguments);
        tokio::pin!(pending);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                tokio::select! {
                    result = &mut pending => panic!("command ended before cancellation: {result:?}"),
                    _ = tokio::time::sleep(Duration::from_millis(20)) => {}
                }
                if started.exists() { break; }
            }
        }).await.unwrap();
        // Simulate an MCP transport dropping its request before the person presses Stop.
    }
    f.state
        .cancel_agent_prompt_with_external_authority(
            &turn.session_id,
            &turn.agent_id,
            &f.request.attachment_id,
            None,
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let wrote = marker.exists();
    let live = f.state.owned.agent_wakes.processes.count();
    f.state.shutdown_cleanup().await.unwrap();
    assert!(
        !wrote,
        "a cancelled prompt's detached Vault command still wrote its marker"
    );
    assert_eq!(live, 0, "the cancelled command's owned tree must settle");
}

#[tokio::test]
async fn overlapping_capture_retry_retains_ownership_after_tool_drop() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    let runs = workspace(&f).join("overlap-runs");
    let argv = json!([
        "/bin/sh",
        "-c",
        format!(
            "echo run >> '{}'; sleep 1; printf '%s' '{SECRET}'",
            runs.display()
        )
    ]);
    {
        let pending = capture(&f, "overlap", argv.clone(), json!({"kind":"stdout"}));
        tokio::pin!(pending);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                tokio::select! {
                    result = &mut pending => panic!("capture ended before retry: {result:?}"),
                    _ = tokio::time::sleep(Duration::from_millis(20)) => {}
                }
                if runs.exists() {
                    break;
                }
            }
        })
        .await
        .unwrap();
    }
    let retried = capture(&f, "overlap", argv, json!({"kind":"stdout"}))
        .await
        .unwrap();
    let count = std::fs::read_to_string(&runs).unwrap();
    let stored_value = stored(&f, retried["credential_id"].as_str().unwrap());
    f.state.shutdown_cleanup().await.unwrap();
    assert_eq!(
        count, "run\n",
        "overlapping retries must run argv only once"
    );
    assert_eq!(stored_value.as_str(), SECRET);
    assert_eq!(retried["created"], false);
}

/// Row 957: a capture may write the fixed entry an App reads (Mail reads `oauth-client-google`).
/// The same agent asking again under that name gets its entry back (created: false); an entry
/// with that name that is not this agent's capture is refused. Nothing is overwritten.
#[tokio::test]
async fn a_capture_can_write_the_named_entry_an_app_reads_and_never_replaces_it() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    elevated(&f);
    unlock(&f);
    let binding =
        json!({"target":{"kind":"command_stdin","origin":"https://oauth2.googleapis.com"}});
    let capture_named = |request_id: &'static str, name: &'static str, value: &'static str| {
        call(
            &f,
            CAPTURE,
            json!({"request_id": request_id, "name": name, "argv": printing(value),
                "host": "oauth2.googleapis.com", "use_binding": binding.clone()}),
        )
    };
    let named = capture_named("google-secret", "oauth-client-google", SECRET)
        .await
        .unwrap();
    assert_eq!(named["credential_id"], "oauth-client-google");
    assert!(!named.to_string().contains(SECRET), "{named}");
    let service = f.state.home_runtime_secret_service().unwrap();
    let app_reads = || {
        service
            .vault_secret_for_oauth_client("oauth-client-google")
            .unwrap()
            .unwrap()
    };
    assert_eq!(
        app_reads().as_str(),
        SECRET,
        "the App's fixed-name lookup finds it"
    );

    let retry = capture_named("google-secret", "oauth-client-google", SECRET)
        .await
        .unwrap();
    assert_eq!(retry["created"], false);
    // The same agent asking again under that name gets its entry back, never a silent overwrite.
    let again = capture_named(
        "google-secret-2",
        "oauth-client-google",
        "a-different-value",
    )
    .await
    .unwrap();
    assert_eq!(again["created"], false);
    assert_eq!(app_reads().as_str(), SECRET, "the entry is not overwritten");

    let copied = call(
        &f,
        COPY_FOR_USE,
        json!({"request_id": "to-yahoo", "name": "oauth-client-yahoo", "from": "oauth-client-google",
            "use_binding": {"target":{"kind":"site","origin":"https://api.login.yahoo.com"}}}),
    )
    .await
    .unwrap();
    assert_eq!(copied["credential_id"], "oauth-client-yahoo");
    // An entry with that name that is not this agent's capture (here a copy) is refused.
    let taken = capture_named("yahoo-secret", "oauth-client-yahoo", "a-different-value")
        .await
        .unwrap_err()
        .to_string();
    assert!(
        taken.contains("a Vault entry named oauth-client-yahoo already exists"),
        "{taken}"
    );
    // A named copy of the wrong source is undone by the agent itself, then redone.
    let other_source = call(
        &f,
        CAPTURE,
        json!({"request_id": "other-source", "argv": printing("other-source-value"),
            "host": "oauth2.googleapis.com", "use_binding": binding.clone()}),
    )
    .await
    .unwrap()["credential_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let recopy = json!({"request_id": "to-yahoo-2", "name": "oauth-client-yahoo", "from": other_source,
        "use_binding": {"target":{"kind":"site","origin":"https://api.login.yahoo.com"}}});
    let wrong = call(&f, COPY_FOR_USE, recopy.clone())
        .await
        .unwrap_err()
        .to_string();
    assert!(
        wrong.contains("the Vault entry named oauth-client-yahoo holds your copy of another entry"),
        "{wrong}"
    );
    let removed = call(
        &f,
        "chariox.vault.remove_capture",
        json!({"credential_id": "oauth-client-yahoo"}),
    )
    .await
    .unwrap();
    assert_eq!(removed["removed"][0]["credential_id"], "oauth-client-yahoo");
    let redone = call(&f, COPY_FOR_USE, recopy).await.unwrap();
    assert_eq!(redone["credential_id"], "oauth-client-yahoo");
    assert_eq!(redone["created"], true);

    for bad in ["cap-1234", "cpy-1234", "Upper", "", "two words"] {
        let refused = capture_named("bad-name", bad, SECRET).await;
        assert!(refused.is_err(), "{bad:?} must be refused");
    }
}

#[tokio::test]
async fn copy_for_use_derives_an_api_entry_without_the_value_reaching_the_model() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let turn = elevated(&f);
    unlock(&f);
    assert!(names(&f).iter().any(|name| name == COPY_FOR_USE));
    // The owner's `git push` entry: one command environment at github.com.
    let pushed = call(
        &f,
        CAPTURE,
        json!({"request_id": "push", "argv": printing(SECRET), "host": "github.com",
            "use_binding":{"target":{"kind":"command_environment","name":"GH_TOKEN","origin":"https://github.com"}}}),
    )
    .await
    .unwrap();
    let from = pushed["credential_id"].as_str().unwrap().to_string();
    let site = |origin: &str| json!({"target":{"kind":"site","origin":origin}});
    let copied = call(
        &f,
        COPY_FOR_USE,
        json!({"request_id":"api","from":from,"use_binding":site("https://api.github.com")}),
    )
    .await
    .unwrap();
    assert!(!copied.to_string().contains(SECRET), "{copied}");
    let to = copied["credential_id"].as_str().unwrap().to_string();
    assert_ne!(to, from);
    // The copy is bound to one HTTP destination and sends the value as `Bearer`.
    let service = f.state.home_runtime_secret_service().unwrap();
    assert_eq!(
        service
            .app_account_authorization(&to, "https://api.github.com")
            .unwrap()
            .as_str(),
        format!("Bearer {SECRET}")
    );
    for origin in [
        "https://api.example.com",
        "https://github.com",
        "http://api.github.com",
    ] {
        assert!(
            service.app_account_authorization(&to, origin).is_err(),
            "{origin}"
        );
    }
    // The original keeps its own single use.
    assert!(service
        .validate_app_account(&from, "https://api.github.com")
        .is_err());
    assert_eq!(stored(&f, &from).as_str(), SECRET);
    // A retry names the same entry; a new request makes a second one.
    let again = call(
        &f,
        COPY_FOR_USE,
        json!({"request_id":"api","from":from,"use_binding":site("https://api.github.com")}),
    )
    .await
    .unwrap();
    assert_eq!(
        (
            again["credential_id"].as_str().unwrap(),
            again["created"].clone()
        ),
        (to.as_str(), json!(false))
    );
    assert!(call(
        &f,
        COPY_FOR_USE,
        json!({"request_id":"api","from":from,"use_binding":site("https://api.example.com")}),
    )
    .await
    .is_err());
    // A retry that names another source is a different request, not the committed copy.
    let other = call(
        &f,
        CAPTURE,
        json!({"request_id": "push-other", "argv": printing(SECRET), "host": "github.com",
            "use_binding":{"target":{"kind":"command_environment","name":"GH_TOKEN","origin":"https://github.com"}}}),
    )
    .await
    .unwrap();
    let other = other["credential_id"].as_str().unwrap();
    let swapped = call(
        &f,
        COPY_FOR_USE,
        json!({"request_id":"api","from":other,"use_binding":site("https://api.github.com")}),
    )
    .await
    .unwrap_err();
    assert!(
        swapped
            .to_string()
            .contains("request_id already made a copy of a different entry"),
        "{swapped}"
    );
    // Refused: plain HTTP, an entry that does not exist, a missing binding.
    for refused in [
        json!({"request_id":"plain","from":from,"use_binding":site("http://api.github.com")}),
        json!({"request_id":"missing","from":"nope","use_binding":site("https://api.github.com")}),
        json!({"request_id":"nobinding","from":from}),
    ] {
        assert!(
            call(&f, COPY_FOR_USE, refused.clone()).await.is_err(),
            "{refused}"
        );
    }
    let session =
        serde_json::to_string(&f.state.owned.session_snapshot(&turn.session_id).unwrap()).unwrap();
    assert!(!session.contains(SECRET));
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn a_copy_request_replayed_with_another_source_is_refused() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    elevated(&f);
    unlock(&f);
    let entry = |request: &'static str, secret: &'static str| {
        let f = &f;
        async move {
            call(
                f,
                CAPTURE,
                json!({"request_id": request, "argv": printing(secret), "host": "github.com",
                    "use_binding":{"target":{"kind":"command_environment","name":"GH_TOKEN","origin":"https://github.com"}}}),
            )
            .await
            .unwrap()["credential_id"]
                .as_str()
                .unwrap()
                .to_string()
        }
    };
    let first = entry("first", SECRET).await;
    let second = entry("second", "ghp_second_entry_value").await;
    let site = json!({"target":{"kind":"site","origin":"https://api.github.com"}});
    let copy = |from: &str| {
        call(
            &f,
            COPY_FOR_USE,
            json!({"request_id":"api","from":from,"use_binding":site}),
        )
    };
    let of_first = copy(&first).await.unwrap();
    // The same request naming another entry is refused: it is not the copy the request already made.
    let refused = copy(&second).await.unwrap_err().to_string();
    assert!(
        refused
            .contains("request_id already made a copy of a different entry; use a new request_id"),
        "{refused}"
    );
    // Nor is an entry that does not exist answered with the first copy.
    assert!(copy("nope").await.is_err());
    // The same source still gets its copy back, holding the first entry's value.
    let again = copy(&first).await.unwrap();
    assert_eq!(
        (again["credential_id"].clone(), again["created"].clone()),
        (of_first["credential_id"].clone(), json!(false))
    );
    let authorization = f
        .state
        .home_runtime_secret_service()
        .unwrap()
        .app_account_authorization(
            of_first["credential_id"].as_str().unwrap(),
            "https://api.github.com",
        )
        .unwrap();
    assert_eq!(authorization.as_str(), format!("Bearer {SECRET}"));
}

#[tokio::test]
async fn a_captured_command_secret_refused_for_http_points_to_a_copy_not_a_change_of_kind() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    let captured = capture(&f, "key", printing(SECRET), json!({"kind":"stdout"}))
        .await
        .unwrap();
    let handle = captured["credential_id"].as_str().unwrap();
    let refused = call(
        &f,
        "chariox.http_request_with_credential",
        json!({"credential_id": handle, "url": "https://api.example.com/", "timeout_ms": 5000}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        refused.contains("saved as Command secret")
            && refused.contains("chariox.vault.copy_for_use"),
        "{refused}"
    );
    assert!(!refused.contains("change Kind"), "{refused}");
    assert!(!refused.contains(SECRET));
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn a_captured_command_secret_refused_for_browser_fill_points_to_a_new_password_not_a_copy() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    let captured = capture(&f, "key", printing(SECRET), json!({"kind":"stdout"}))
        .await
        .unwrap();
    let handle = captured["credential_id"].as_str().unwrap();
    let refused = f
        .state
        .home_runtime_secret_service()
        .unwrap()
        .validate_browser_secret_input_for_target_url(handle, "https://api.example.com/login")
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("saved as Command secret")
            && refused.contains("new Password entry")
            && refused.contains("chariox.vault.generate"),
        "{refused}"
    );
    assert!(!refused.contains("copy_for_use"), "{refused}");
    assert!(!refused.contains(SECRET));
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn a_captured_private_key_is_restored_byte_for_byte_and_loads() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    elevated(&f);
    unlock(&f);
    let key = workspace(&f).join("id_ed25519");
    let made = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "vault7", "-f"])
        .arg(&key)
        .status()
        .unwrap();
    assert!(made.success());
    let original = std::fs::read_to_string(&key).unwrap();
    assert!(
        original.ends_with("-----\n"),
        "ssh-keygen writes a final newline"
    );
    std::fs::create_dir(workspace(&f).join("restored")).unwrap();
    for (request_id, tool, args) in [
        (
            "key-file",
            CAPTURE_FILE,
            json!({"path": "id_ed25519", "extract": {"kind": "whole"}}),
        ),
        (
            "key-stdout",
            CAPTURE,
            json!({"argv": ["/bin/cat", key], "extract": {"kind": "stdout"}}),
        ),
    ] {
        let restored = workspace(&f).join("restored").join(request_id);
        let mut request = json!({"request_id": request_id, "host": "server.example.com",
            "use_binding": {"target": {"kind": "file", "path": restored}}});
        request
            .as_object_mut()
            .unwrap()
            .extend(args.as_object().unwrap().clone());
        let captured = call(&f, tool, request).await.unwrap();
        let handle = captured["credential_id"].as_str().unwrap();
        assert_eq!(stored(&f, handle).as_str(), original, "{request_id}");
        call(
            &f,
            WRITE_FILE,
            json!({"path": format!("restored/{request_id}"), "template": "{{KEY}}",
                "values": {"KEY": handle}}),
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read_to_string(&restored).unwrap(), original);
        let loads = std::process::Command::new("ssh-keygen")
            .arg("-y")
            .arg("-f")
            .arg(&restored)
            .output()
            .unwrap();
        assert!(
            loads.status.success(),
            "{request_id}: the restored key does not load"
        );
    }
    let token = capture(&f, "token", printing(SECRET), json!({"kind":"stdout"}))
        .await
        .unwrap();
    assert_eq!(
        stored(&f, token["credential_id"].as_str().unwrap()).as_str(),
        SECRET,
        "a one-line value keeps no line ending"
    );
    f.state.shutdown_cleanup().await.unwrap();
}

/// Row 555: a setup script that needs a Vault token and prints a new secret is captured in one
/// step; the token reaches the command as env and the new value goes from the process into the
/// Vault, with no file between them.
#[tokio::test]
async fn capture_command_binds_another_vault_entry_as_env_and_stores_what_it_prints() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let turn = elevated(&f);
    unlock(&f);
    let token = capture(&f, "token", printing(SECRET), json!({"kind": "stdout"}))
        .await
        .unwrap();
    let token_id = token["credential_id"].as_str().unwrap().to_string();
    let files = |dir: &std::path::Path| {
        let mut names = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        names.sort();
        names
    };
    let before = files(&workspace(&f));
    let created = call(
        &f,
        CAPTURE,
        json!({"request_id": "derived", "host": "api.example.com", "origin": "https://api.example.com",
            "env": {"KEY": token_id}, "label": "derived key",
            "argv": ["/bin/sh", "-c", "printf 'derived-%s\\n' \"$KEY\""],
            "use_binding": {"target": {"kind": "command_environment", "name": "NEW", "origin": "https://api.example.com"}}}),
    )
    .await
    .unwrap();
    let derived_id = created["credential_id"].as_str().unwrap().to_string();
    assert_ne!(derived_id, token_id);
    assert_eq!(
        stored(&f, &derived_id).as_str(),
        format!("derived-{SECRET}"),
        "the command got the token from the Vault and its output was stored"
    );
    assert!(!created.to_string().contains(SECRET), "{created}");
    assert_eq!(files(&workspace(&f)), before, "no file was written");
    // A failing command's stderr excerpt never carries the bound value.
    let failed = call(
        &f,
        CAPTURE,
        json!({"request_id": "fails", "host": "api.example.com", "origin": "https://api.example.com",
            "env": {"KEY": token_id},
            "argv": ["/bin/sh", "-c", "echo \"bad $KEY\" >&2; exit 3"],
            "use_binding": {"target": {"kind": "command_environment", "name": "NEW", "origin": "https://api.example.com"}}}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(failed.contains("nothing was stored"), "{failed}");
    assert!(!failed.contains(SECRET), "{failed}");
    // Refused before the command runs: no origin, an origin the entry is not for, an unknown entry.
    let ran = workspace(&f).join("ran");
    let touch = json!([
        "/bin/sh",
        "-c",
        format!("touch '{}'; echo x", ran.display())
    ]);
    let binding = json!({"target": {"kind": "command_environment", "name": "NEW", "origin": "https://api.example.com"}});
    for (request, extra) in [
        ("no-origin", json!({"env": {"KEY": token_id}})),
        (
            "wrong-origin",
            json!({"origin": "https://other.example.com", "env": {"KEY": token_id}}),
        ),
        (
            "unknown",
            json!({"origin": "https://api.example.com", "env": {"KEY": "missing"}}),
        ),
    ] {
        let mut arguments = json!({"request_id": request, "host": "api.example.com",
            "argv": touch, "use_binding": binding});
        arguments
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert!(call(&f, CAPTURE, arguments).await.is_err(), "{request}");
    }
    assert!(!ran.exists(), "a refused capture ran nothing");
    let session =
        serde_json::to_string(&f.state.owned.session_snapshot(&turn.session_id).unwrap()).unwrap();
    assert!(!session.contains(SECRET) && !session.contains("derived-sk_"));
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn entries_are_named_by_description_in_use_env_write_file_and_copy_for_use() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let _turn = elevated(&f);
    unlock(&f);
    let captured = call(
        &f,
        CAPTURE,
        json!({"request_id": "named", "argv": printing(SECRET), "host": "api.example.com",
            "label": "Webhook signing secret", "extract": {"kind":"stdout"},
            "use_binding":{"target":{"kind":"command_environment","name":"KEY","origin":"https://api.example.com"}}}),
    )
    .await
    .unwrap();
    let handle = captured["credential_id"].as_str().unwrap().to_string();
    // use_env: a description names the entry; the result still masks it by id.
    let used = call(
        &f,
        USE_ENV,
        json!({"origin":"https://api.example.com","argv":["/usr/bin/env"],"env":{"KEY":" webhook SIGNING secret "}}),
    )
    .await
    .unwrap();
    assert!(!used.to_string().contains(SECRET), "{used}");
    assert!(used["stdout"]
        .as_str()
        .unwrap()
        .contains(&format!("KEY=[vault:{handle}]")));
    // copy_for_use: the copy records the resolved id as its source.
    let copied = call(
        &f,
        COPY_FOR_USE,
        json!({"request_id":"by-name","from":"Webhook signing secret",
            "use_binding":{"target":{"kind":"site","origin":"https://api.example.com"}}}),
    )
    .await
    .unwrap();
    assert_eq!(copied["from"], handle.as_str(), "{copied}");
    assert!(!copied.to_string().contains(SECRET), "{copied}");
    // write_file needs a file-bound entry; a name that matches nothing keeps the tool's own refusal.
    assert!(call(
        &f,
        WRITE_FILE,
        json!({"path":"out.env","template":"KEY={{KEY}}","values":{"KEY":"no such entry"}})
    )
    .await
    .is_err());
    // Two entries with one description: refused with both ids, nothing runs; the exact id still works.
    let twin = capture(&f, "twin-a", printing(SECRET), json!({"kind":"stdout"}))
        .await
        .unwrap();
    let twin_b = capture(&f, "twin-b", printing(SECRET), json!({"kind":"stdout"}))
        .await
        .unwrap();
    let (a, b) = (
        twin["credential_id"].as_str().unwrap(),
        twin_b["credential_id"].as_str().unwrap(),
    );
    let marker = workspace(&f).join("must-not-run");
    let refused = call(
        &f,
        USE_ENV,
        json!({"origin":"https://api.example.com","argv":["/usr/bin/touch",marker],"env":{"KEY":"example key"}}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        refused.contains("more than one") && refused.contains(a) && refused.contains(b),
        "{refused}"
    );
    assert!(!marker.exists());
    assert!(call(
        &f,
        USE_ENV,
        json!({"origin":"https://api.example.com","argv":["/usr/bin/env"],"env":{"KEY":a}})
    )
    .await
    .is_ok());
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn a_copy_retry_by_name_still_answers_when_the_copy_carries_the_same_label() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let _turn = elevated(&f);
    unlock(&f);
    let pushed = call(
        &f,
        CAPTURE,
        json!({"request_id": "push", "argv": printing(SECRET), "host": "github.com",
            "label": "deploy key", "extract": {"kind":"stdout"},
            "use_binding":{"target":{"kind":"command_environment","name":"GH_TOKEN","origin":"https://github.com"}}}),
    )
    .await
    .unwrap();
    let source = pushed["credential_id"].as_str().unwrap().to_string();
    let request = json!({"request_id":"api","from":"deploy key","label":"deploy key",
        "use_binding":{"target":{"kind":"site","origin":"https://api.github.com"}}});
    let first = call(&f, COPY_FOR_USE, request.clone()).await.unwrap();
    assert_eq!(first["created"], true, "{first}");
    assert_eq!(first["from"], source.as_str(), "{first}");
    // The copy now shares the description; the identical request still names its source.
    let again = call(&f, COPY_FOR_USE, request).await.unwrap();
    assert_eq!(again["created"], false, "{again}");
    assert_eq!(again["credential_id"], first["credential_id"], "{again}");
    assert_eq!(again["from"], source.as_str(), "{again}");
    // A new request by that name is now ambiguous and says so; the id still works.
    let other = json!({"request_id":"api2","from":"deploy key",
        "use_binding":{"target":{"kind":"site","origin":"https://api.github.com"}}});
    let refused = call(&f, COPY_FOR_USE, other).await.unwrap_err().to_string();
    assert!(refused.contains("more than one"), "{refused}");
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn a_failed_capture_cut_inside_a_bound_value_returns_no_start_of_it() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let turn = elevated(&f);
    unlock(&f);
    let token = capture(&f, "token", printing(SECRET), json!({"kind": "stdout"}))
        .await
        .unwrap();
    let token_id = token["credential_id"].as_str().unwrap().to_string();
    let failing = |request: &str, script: String| {
        json!({"request_id": request, "host": "api.example.com", "origin": "https://api.example.com",
            "env": {"KEY": token_id}, "argv": ["/bin/sh", "-c", script],
            "use_binding": {"target": {"kind": "command_environment", "name": "NEW", "origin": "https://api.example.com"}}})
    };
    // stderr is collected up to 1 MiB: 12 bytes of the value fall before that limit.
    let before = (1 << 20) - 12;
    let cut = call(
        &f,
        CAPTURE,
        failing(
            "cut",
            format!(
                "yes pad | head -c {before} >&2; printf '%s' \"$KEY\" >&2; echo more >&2; exit 3"
            ),
        ),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(cut.contains("exited with code 3"), "{cut}");
    assert!(cut.contains("pad"), "the excerpt is still shown: {cut}");
    assert!(!cut.contains(&SECRET[..6]), "{cut}");
    // A failure far from the limit still shows its excerpt, with the value masked.
    let plain = call(
        &f,
        CAPTURE,
        failing("plain", "echo \"denied for $KEY\" >&2; exit 4".into()),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        plain.contains(&format!("denied for [vault:{token_id}]")),
        "{plain}"
    );
    // A successful command that printed more than the limit still stores nothing.
    let long = call(
        &f,
        CAPTURE,
        failing("long", "yes pad | head -c 1048600".into()),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        long.contains("more than 1 MiB; nothing was stored"),
        "{long}"
    );
    let session =
        serde_json::to_string(&f.state.owned.session_snapshot(&turn.session_id).unwrap()).unwrap();
    assert!(
        !session.contains(&SECRET[..6]),
        "nothing of the value in the session"
    );
    f.state.shutdown_cleanup().await.unwrap();
}

#[cfg(target_os = "linux")]
fn delegated_cgroup_parent_fixture() -> (
    crate::test_support::TestTempDir,
    crate::runtime::process_resources::DelegatedParentTestGuard,
) {
    let dir = crate::test_support::TestTempDir::new("vault-cgroup-parent");
    std::fs::write(dir.path().join("cgroup.subtree_control"), "memory\n").unwrap();
    let guard = crate::runtime::process_resources::override_delegated_parent_for_test(
        dir.path().to_path_buf(),
    );
    (dir, guard)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn use_env_retries_when_its_process_cgroup_vanishes_before_admission() {
    use std::sync::{Arc, Mutex};
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let _turn = elevated(&f);
    unlock(&f);
    let created = capture(&f, "key", printing(SECRET), json!({"kind": "stdout"}))
        .await
        .unwrap();
    let handle = created["credential_id"].as_str().unwrap().to_string();
    const STDIN_SECRET: &str = "vault-retry-stdin-secret-value-99";
    let stdin_capture = call(
        &f,
        CAPTURE,
        json!({"request_id":"stdin-retry", "host":"api.example.com", "argv":printing(STDIN_SECRET),
            "use_binding":{"target":{"kind":"command_stdin","origin":"https://api.example.com"}}}),
    )
    .await
    .unwrap();
    let stdin_handle = stdin_capture["credential_id"].as_str().unwrap().to_string();
    let (_cgroup_dir, _cgroup_guard) = delegated_cgroup_parent_fixture();
    let seen: Arc<Mutex<Vec<std::path::PathBuf>>> = Arc::default();
    let seen_hook = seen.clone();
    let _hook =
        crate::runtime::state::agent_process_watch::before_spawn_hook::install(move |cgroup| {
            let path = cgroup
                .expect("delegated cgroup required for vanished-cgroup reproduction")
                .to_path_buf();
            let mut recorded = seen_hook.lock().unwrap();
            let first = recorded.is_empty();
            recorded.push(path.clone());
            if first {
                // Simulate an external racing cleaner removing both the empty leaf
                // and its empty unit before `/bin/sh` opens `$1/cgroup.procs`.
                std::fs::remove_dir_all(&path).unwrap();
                if let Some(unit) = path.parent() {
                    let _ = std::fs::remove_dir(unit);
                }
            } else {
                // On a temp directory fixture (not real cgroupfs), create an empty
                // `cgroup.procs` as the kernel would on `mkdir` so the watch thread
                // can read it before `/bin/sh` writes its PID.
                let _ = std::fs::File::create(path.join("cgroup.procs"));
            }
        });
    let used = call(
        &f,
        USE_ENV,
        json!({
            "origin": "https://api.example.com",
            "argv": ["/bin/sh", "-c", "printf '%s:%s' \"$KEY\" \"$(cat)\""],
            "env": {"KEY": handle},
            "stdin": stdin_handle,
        }),
    )
    .await
    .unwrap();
    let recorded = seen.lock().unwrap().clone();
    assert_eq!(
        used,
        json!({
            "status": "exited",
            "exit_code": 0,
            "stdout": format!("[vault:{handle}]:[vault:{stdin_handle}]"),
            "stderr": "",
            "truncated": false
        }),
        "vanished cgroup must be retried transparently before the command ran"
    );
    assert_eq!(recorded.len(), 2, "expected initial attempt plus one retry");
    assert_ne!(recorded[0], recorded[1], "retry must use a fresh cgroup");
    f.state.shutdown_cleanup().await.unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn use_env_does_not_retry_when_the_command_itself_exits_125_with_the_notice() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let _turn = elevated(&f);
    unlock(&f);
    let created = capture(&f, "key", printing(SECRET), json!({"kind": "stdout"}))
        .await
        .unwrap();
    let handle = created["credential_id"].as_str().unwrap().to_string();
    let (_cgroup_dir, _cgroup_guard) = delegated_cgroup_parent_fixture();
    let runs = workspace(&f).join("runs");
    let spawns = Arc::new(AtomicUsize::new(0));
    let spawns_hook = spawns.clone();
    let _hook =
        crate::runtime::state::agent_process_watch::before_spawn_hook::install(move |cgroup| {
            let path = cgroup.expect("delegated cgroup required");
            let _ = std::fs::File::create(path.join("cgroup.procs"));
            spawns_hook.fetch_add(1, Ordering::SeqCst);
        });
    let notice = crate::runtime::process_resources::RESOURCE_GROUP_UNAVAILABLE_NOTICE;
    let used = call(
        &f,
        USE_ENV,
        json!({
            "origin": "https://api.example.com",
            "argv": ["/bin/sh", "-c", format!("printf x >> '{}'; printf '%s\\n' '{notice}' >&2; exit 125", runs.display())],
            "env": {"KEY": handle},
        }),
    )
    .await
    .unwrap();
    assert_eq!(used["status"], "exited");
    assert_eq!(used["exit_code"], 125);
    assert_eq!(
        std::fs::read_to_string(&runs).unwrap(),
        "x",
        "a command that actually ran must never be retried"
    );
    assert_eq!(spawns.load(Ordering::SeqCst), 1);
    f.state.shutdown_cleanup().await.unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn use_env_bounds_cgroup_vanished_retries_and_surfaces_125_when_all_vanish() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let _turn = elevated(&f);
    unlock(&f);
    let created = capture(&f, "key", printing(SECRET), json!({"kind": "stdout"}))
        .await
        .unwrap();
    let handle = created["credential_id"].as_str().unwrap().to_string();
    let (_cgroup_dir, _cgroup_guard) = delegated_cgroup_parent_fixture();
    let marker = workspace(&f).join("should-not-run");
    let spawns = Arc::new(AtomicUsize::new(0));
    let spawns_hook = spawns.clone();
    let _hook =
        crate::runtime::state::agent_process_watch::before_spawn_hook::install(move |cgroup| {
            let path = cgroup.expect("delegated cgroup required");
            spawns_hook.fetch_add(1, Ordering::SeqCst);
            std::fs::remove_dir_all(path).unwrap();
        });
    let used = call(
        &f,
        USE_ENV,
        json!({
            "origin": "https://api.example.com",
            "argv": ["/bin/sh", "-c", format!("touch '{}'", marker.display())],
            "env": {"KEY": handle},
        }),
    )
    .await
    .unwrap();
    assert_eq!(used["status"], "exited");
    assert_eq!(used["exit_code"], 125);
    let stderr = used["stderr"].as_str().unwrap();
    assert!(stderr.contains("The command did not run"), "{stderr}");
    assert!(stderr.contains("safe to retry"), "{stderr}");
    assert!(!marker.exists(), "command must not have run");
    assert_eq!(
        spawns.load(Ordering::SeqCst),
        4,
        "must retry vanished cgroup setup up to the bounded attempt limit before giving up"
    );
    f.state.shutdown_cleanup().await.unwrap();
}

async fn owner_create_command_secret(f: &Fixture, name: &str, value: &str) -> String {
    use crate::local::{
        LocalDaemonRequest, LocalDaemonResponse, OwnerVaultRequest, OwnerVaultResult,
        VaultPassphrase,
    };
    use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
    let request = LocalDaemonRequest::OwnerVault(OwnerVaultRequest::Create {
        name: name.into(),
        kind: "Command secret".into(),
        use_binding: crate::config::VaultUseBinding {
            target: crate::config::VaultUseTarget::CommandEnvironment {
                name: "GH_TOKEN".into(),
                origin: "https://github.com".into(),
            },
            extra_targets: Vec::new(),
            value_kind: crate::config::VaultValueKind::Secret,
        },
        value: VaultPassphrase::new(value),
    });
    let caller = KernelCaller::for_source(&KernelCommandSource::LocalCli)
        .with_connection_class(crate::local::KernelConnectionClass::Terminal);
    let command = KernelCommand::from_local_request_with_caller(
        "owner-create-vault-entry",
        KernelCommandSource::LocalCli,
        caller,
        None,
        None,
        &request,
    );
    match f.router.dispatch(command, request).await.unwrap() {
        LocalDaemonResponse::OwnerVault {
            result: OwnerVaultResult::Saved { id },
        } => id,
        other => panic!("expected owner vault Saved response, got {other:?}"),
    }
}

#[tokio::test]
async fn agent_removes_origin_bound_vault_copy_leaving_owner_entry_untouched() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    let owner_id = owner_create_command_secret(&f, "Owner GitHub push token", SECRET).await;
    let site = json!({"target":{"kind":"site","origin":"https://api.github.com"}});
    let copied = call(
        &f,
        COPY_FOR_USE,
        json!({
            "request_id": "drill-api-copy",
            "from": owner_id,
            "use_binding": site,
            "label": "Temporary drill API copy",
        }),
    )
    .await
    .unwrap();
    let copy_id = copied["credential_id"].as_str().unwrap().to_string();
    assert!(copy_id.starts_with("cpy-"), "{copied}");
    assert_ne!(copy_id, owner_id);

    // Confirm observation protection is active before removal.
    assert_eq!(
        f.state
            .owned
            .room_secret_observations
            .scrub_text_or_withhold(&f.request.session_id, &format!("token {SECRET}")),
        "token [redacted]"
    );

    let removed = call(&f, REMOVE_CAPTURE, json!({"credential_id": copy_id}))
        .await
        .unwrap();
    assert_eq!(removed["removed"][0]["credential_id"], copy_id.as_str());
    assert_eq!(removed["removed"][0]["label"], "Temporary drill API copy");
    assert_eq!(removed["removed"][0]["length"], SECRET.chars().count());
    assert_eq!(
        removed["protection_dropped"], false,
        "owner entry still holds the identical secret bytes, so protection must remain active"
    );
    assert!(
        !removed.to_string().contains(SECRET),
        "secret value must never be returned in remove result"
    );

    // Copy handle and Vault slot are gone; removing again fails.
    let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
    let service = f.state.home_runtime_secret_service().unwrap();
    assert!(registry.get(&copy_id).unwrap().is_none());
    assert!(service
        .vault_secret_for_dictation(&copy_id)
        .unwrap()
        .is_none());
    assert!(
        call(&f, REMOVE_CAPTURE, json!({"credential_id": copy_id}))
            .await
            .is_err(),
        "already removed copy must fail"
    );

    // Owner entry, its secret bytes, and observation protection remain completely untouched.
    let owner_entry = registry
        .get(&owner_id)
        .unwrap()
        .expect("owner entry must remain in registry");
    assert_eq!(
        owner_entry.description.as_deref(),
        Some("Owner GitHub push token")
    );
    assert_eq!(
        service
            .vault_secret_for_dictation(&owner_id)
            .unwrap()
            .expect("owner secret must remain in Vault")
            .as_str(),
        SECRET
    );
    assert_eq!(
        f.state
            .owned
            .room_secret_observations
            .scrub_text_or_withhold(&f.request.session_id, &format!("token {SECRET}")),
        "token [redacted]",
        "observation masking for the owner's secret must not be dropped"
    );
    let activity = service.vault_activity(&copy_id).unwrap();
    assert!(
        activity
            .iter()
            .any(|event| event.event == "Removed by the agent that copied it"),
        "expected copy-removal activity entry, got {activity:?}"
    );
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn remove_capture_refuses_owner_generated_and_foreign_vault_copies() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    unlock(&f);
    let agent_id = f.request.target_agent_id.clone().unwrap();
    let owner_id = owner_create_command_secret(&f, "Owner token", SECRET).await;
    let generated = call(
        &f,
        VAULT_GENERATE,
        json!({"request_id": "gen-pw", "origin": "https://login.example.com"}),
    )
    .await
    .unwrap();
    let generated_id = generated["credential_id"].as_str().unwrap().to_string();

    // Seed two foreign vault_copy entries: one from another agent in the same session,
    // and one from the same agent in another session.
    let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
    let service = f.state.home_runtime_secret_service().unwrap();
    for (id, created_by_id, session_id) in [
        (
            "cpy-other-agent-copy",
            "other-agent-id",
            f.request.session_id.as_str(),
        ),
        ("cpy-other-session-copy", agent_id.as_str(), "other-session"),
    ] {
        service
            .upsert_vault_backed_credential_with_secret(
                &registry,
                crate::config::UserCredentialConfig {
                    id: id.into(),
                    description: Some(format!("Copy {id}")),
                    source: crate::config::UserCredentialSourceConfig::Vault { key: id.into() },
                    allowed_hosts: vec!["api.github.com".into()],
                    allowed_uses: vec![crate::config::UserCredentialUse::Http],
                    injection: crate::config::UserCredentialInjectionConfig::Header {
                        name: "Authorization".into(),
                        value: "Bearer ${secret}".into(),
                    },
                    metadata: Some(crate::config::UserCredentialMetadataConfig {
                        payment_card: None,
                        use_binding: Some(crate::config::VaultUseBinding {
                            target: crate::config::VaultUseTarget::Site {
                                origin: "https://api.github.com".into(),
                            },
                            extra_targets: Vec::new(),
                            value_kind: crate::config::VaultValueKind::Secret,
                        }),
                        created_by_kind: Some("vault_copy".into()),
                        created_by_id: Some(created_by_id.into()),
                        session_id: Some(session_id.into()),
                        provider: None,
                        provider_run_id: None,
                        vault_key: Some(id.into()),
                        created_at_ms: None,
                        updated_at_ms: None,
                        copied_from: Some(owner_id.clone()),
                        requested_id: None,
                    }),
                },
                SECRET,
                false,
            )
            .unwrap();
    }

    for refused_id in [
        owner_id.as_str(),
        generated_id.as_str(),
        "cpy-other-agent-copy",
        "cpy-other-session-copy",
    ] {
        let err = call(&f, REMOVE_CAPTURE, json!({"credential_id": refused_id}))
            .await
            .expect_err(&format!("{refused_id} must be refused"));
        assert!(
            err.to_string()
                .contains("only a capture or copy that this agent made"),
            "{refused_id}: {err}"
        );
        assert!(
            registry.get(refused_id).unwrap().is_some(),
            "{refused_id} must remain in registry after refusal"
        );
    }
    f.state.shutdown_cleanup().await.unwrap();
}

async fn owner_vault_dispatch(
    f: &Fixture,
    request: crate::local::OwnerVaultRequest,
) -> Result<crate::local::OwnerVaultResult, DaemonError> {
    use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
    use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
    let req = LocalDaemonRequest::OwnerVault(request);
    let caller = KernelCaller::for_source(&KernelCommandSource::LocalCli)
        .with_connection_class(crate::local::KernelConnectionClass::Terminal);
    let command = KernelCommand::from_local_request_with_caller(
        "owner-vault-test",
        KernelCommandSource::LocalCli,
        caller,
        None,
        None,
        &req,
    );
    match f.router.dispatch(command, req).await? {
        LocalDaemonResponse::OwnerVault { result } => Ok(result),
        other => panic!("expected OwnerVault response, got {other:?}"),
    }
}

async fn vault_uses_line(f: &Fixture, command: &str) -> Result<Value, Value> {
    let res = Box::pin(f.router.dispatch_authenticated_runtime_tool_call(
        "sudo-fixture-bearer",
        ROOM_RUN_COMMAND,
        json!({ "command": command }),
    ))
    .await
    .map_err(|error| json!(error.to_string()))?;
    if res.ok {
        Ok(res.payload)
    } else {
        Err(res.payload)
    }
}

async fn vault_uses_cmd(f: &Fixture, action: &str, body: Value) -> Result<Value, Value> {
    vault_uses_line(f, &format!("vault uses {action} '{body}'")).await
}

#[tokio::test]
async fn row_1064_agent_adds_uses_exercises_env_http_file_and_rotates_once() {
    use crate::config::{VaultUseBinding, VaultUseTarget};
    use crate::local::{OwnerVaultRequest, OwnerVaultResult, VaultPassphrase};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    crate::test_support::isolated_env_test!();
    let f = fixture_with_options(None, true);
    unlock(&f);
    assert!(
        !names(&f).iter().any(|name| name == "chariox.vault.uses"),
        "vault uses must be an on-demand room command, not a listed tool"
    );
    let docs = call(&f, COMMANDS_DOCS, json!({ "command": "vault uses" }))
        .await
        .unwrap();
    assert_eq!(docs["name"], "vault uses", "vault uses doc: {docs}");
    assert_ne!(
        docs["metaagent_policy"], "deny",
        "vault uses must be admitted on regular room surface: {docs}"
    );

    // Local HTTP server that records each Authorization header and echoes it back to test scrubbing.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let http_origin = format!("http://127.0.0.1:{port}");
    let seen_headers: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = seen_headers.clone();
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let auth = req
                .lines()
                .find(|line| line.to_ascii_lowercase().starts_with("authorization:"))
                .unwrap_or("")
                .to_string();
            seen_clone.lock().unwrap().push(auth.clone());
            let body = format!("{{\"echo\":\"{auth}\"}}");
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    // 1. Owner creates ONE Password entry bound to console.twilio.test.
    let OwnerVaultResult::Saved { id } = owner_vault_dispatch(
        &f,
        OwnerVaultRequest::Create {
            name: "twilio-test".into(),
            kind: "Password".into(),
            use_binding: VaultUseBinding::single(VaultUseTarget::Site {
                origin: "https://console.twilio.test".into(),
            }),
            value: VaultPassphrase::new("sk-twilio-v1-secret-999"),
        },
    )
    .await
    .unwrap() else {
        panic!("expected Saved");
    };

    // 2. Agent adds command_environment, http_header, and workspace file uses to the SAME entry.
    let env_file = workspace(&f).join(".twilio.env");
    let env_file_str = env_file.to_str().unwrap().to_string();
    let add_env = vault_uses_cmd(
        &f,
        "add",
        json!({
            "credential_id": "twilio-test",
            "target": {"kind": "command_environment", "name": "TWILIO_AUTH_TOKEN", "origin": "https://api.twilio.test"}
        }),
    )
    .await
    .unwrap();
    assert_eq!(add_env["credential_id"], id);
    assert_eq!(add_env["changed"], true);
    assert!(!add_env.to_string().contains("sk-twilio-v1-secret-999"));
    // Idempotent second add (case-insensitive command and unquoted JSON rest-of-line).
    let add_env_again = vault_uses_line(
        &f,
        &format!(
            "VAULT USES ADD {}",
            json!({
                "credential_id": id,
                "target": {"kind": "command_environment", "name": "TWILIO_AUTH_TOKEN", "origin": "https://api.twilio.test"}
            })
        ),
    )
    .await
    .unwrap();
    assert_eq!(add_env_again["changed"], false);

    let add_http = vault_uses_cmd(
        &f,
        "add",
        json!({
            "credential_id": id,
            "target": {"kind": "http_header", "origin": http_origin}
        }),
    )
    .await
    .unwrap();
    assert_eq!(add_http["changed"], true);

    let add_file = vault_uses_cmd(
        &f,
        "add",
        json!({
            "credential_id": id,
            "target": {"kind": "file", "path": env_file_str}
        }),
    )
    .await
    .unwrap();
    assert_eq!(add_file["changed"], true);

    // 3. Exercise command env, HTTP header, workspace file, and browser validation on the ONE entry.
    let env_out = call(
        &f,
        USE_ENV,
        json!({
            "origin": "https://api.twilio.test",
            "argv": ["/bin/sh", "-c", "printf '%s|%s' \"$TWILIO_AUTH_TOKEN\" \"$(printf '%s' \"$TWILIO_AUTH_TOKEN\" | wc -c | tr -d ' ')\""],
            "env": {"TWILIO_AUTH_TOKEN": id}
        }),
    )
    .await
    .unwrap();
    assert_eq!(env_out["exit_code"], 0);
    assert_eq!(env_out["stdout"], format!("[vault:{id}]|23"));
    // Wrong env name or wrong origin is refused.
    assert!(call(
        &f,
        USE_ENV,
        json!({
            "origin": "https://console.twilio.test",
            "argv": ["/usr/bin/env"],
            "env": {"TWILIO_AUTH_TOKEN": id}
        }),
    )
    .await
    .is_err());

    let http_out = call(
        &f,
        "chariox.http_request_with_credential",
        json!({
            "credential_id": id,
            "method": "GET",
            "url": format!("{http_origin}/v1/calls")
        }),
    )
    .await
    .unwrap();
    assert_eq!(http_out["status"], 200);
    assert!(!http_out.to_string().contains("sk-twilio-v1-secret-999"));
    assert!(call(
        &f,
        "chariox.http_request_with_credential",
        json!({
            "credential_id": id,
            "method": "GET",
            "url": "https://console.twilio.test/v1/calls"
        }),
    )
    .await
    .is_err());

    let wrote = call(
        &f,
        WRITE_FILE,
        json!({
            "path": env_file_str,
            "template": "TOKEN={{T}}\n",
            "values": {"T": id}
        }),
    )
    .await
    .unwrap();
    assert_eq!(wrote["path"], env_file_str);
    assert_eq!(
        std::fs::read_to_string(&env_file).unwrap(),
        "TOKEN=sk-twilio-v1-secret-999\n"
    );

    // Browser fill allows console.twilio.test and refuses the HTTP-only origin.
    let service = f.state.home_runtime_secret_service().unwrap();
    assert_eq!(
        service
            .browser_secret_input_for_target_url(&id, "https://console.twilio.test/login")
            .unwrap(),
        "sk-twilio-v1-secret-999"
    );
    assert!(service
        .browser_secret_input_for_target_url(&id, &format!("{http_origin}/v1/calls"))
        .is_err());

    // 4. Owner rotates the secret ONCE -> env, HTTP, file, and browser all immediately observe v2.
    owner_vault_dispatch(
        &f,
        OwnerVaultRequest::Replace {
            id: id.clone(),
            value: VaultPassphrase::new("sk-twilio-v2-rotated-12345"),
        },
    )
    .await
    .unwrap();

    let env_v2 = call(
        &f,
        USE_ENV,
        json!({
            "origin": "https://api.twilio.test",
            "argv": ["/bin/sh", "-c", "printf '%s|%s' \"$TWILIO_AUTH_TOKEN\" \"$(printf '%s' \"$TWILIO_AUTH_TOKEN\" | wc -c | tr -d ' ')\""],
            "env": {"TWILIO_AUTH_TOKEN": id}
        }),
    )
    .await
    .unwrap();
    assert_eq!(env_v2["stdout"], format!("[vault:{id}]|26"));

    let http_v2 = call(
        &f,
        "chariox.http_request_with_credential",
        json!({
            "credential_id": id,
            "method": "GET",
            "url": format!("{http_origin}/v1/calls")
        }),
    )
    .await
    .unwrap();
    assert_eq!(http_v2["status"], 200);
    assert!(!http_v2.to_string().contains("sk-twilio-v2-rotated-12345"));

    call(
        &f,
        WRITE_FILE,
        json!({
            "path": env_file_str,
            "template": "TOKEN={{T}}\n",
            "values": {"T": id}
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(&env_file).unwrap(),
        "TOKEN=sk-twilio-v2-rotated-12345\n"
    );

    // 5. Remove command_environment use -> use_env refused immediately, http_header still works.
    let removed = vault_uses_cmd(
        &f,
        "remove",
        json!({
            "credential_id": id,
            "target": {"kind": "command_environment", "name": "TWILIO_AUTH_TOKEN", "origin": "https://api.twilio.test"}
        }),
    )
    .await
    .unwrap();
    assert_eq!(removed["changed"], true);
    assert!(call(
        &f,
        USE_ENV,
        json!({
            "origin": "https://api.twilio.test",
            "argv": ["/usr/bin/env"],
            "env": {"TWILIO_AUTH_TOKEN": id}
        }),
    )
    .await
    .is_err());
    let http_v3 = call(
        &f,
        "chariox.http_request_with_credential",
        json!({
            "credential_id": id,
            "method": "GET",
            "url": format!("{http_origin}/v1/calls")
        }),
    )
    .await
    .unwrap();
    assert_eq!(http_v3["status"], 200);

    server.abort();
    let headers = seen_headers.lock().unwrap().clone();
    assert_eq!(headers.len(), 3);
    assert!(headers[0].contains("Bearer sk-twilio-v1-secret-999"));
    assert!(headers[1].contains("Bearer sk-twilio-v2-rotated-12345"));
    assert!(headers[2].contains("Bearer sk-twilio-v2-rotated-12345"));

    // 6. Verify encrypted Vault Activity captured add, replace, and remove without leaking values.
    let OwnerVaultResult::Activity { events, .. } =
        owner_vault_dispatch(&f, OwnerVaultRequest::Activity { id: id.clone() })
            .await
            .unwrap()
    else {
        panic!("expected Activity");
    };
    let joined = events
        .iter()
        .map(|e| e.event.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("Use added by"), "{joined}");
    assert!(joined.contains("Replaced by owner"), "{joined}");
    assert!(joined.contains("Use removed by"), "{joined}");
    assert!(!joined.contains("sk-twilio-v1-secret-999"));
    assert!(!joined.contains("sk-twilio-v2-rotated-12345"));
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn row_1064_vault_uses_refuses_protected_kinds_last_use_and_workspace_escape() {
    use crate::config::{VaultUseBinding, VaultUseTarget, VaultValueKind};
    use crate::local::{OwnerVaultRequest, OwnerVaultResult, VaultPassphrase};

    crate::test_support::isolated_env_test!();
    let f = fixture_with_options(None, true);
    unlock(&f);

    let OwnerVaultResult::Saved { id: totp_id } = owner_vault_dispatch(
        &f,
        OwnerVaultRequest::Create {
            name: "2fa-entry".into(),
            kind: "2FA code".into(),
            use_binding: VaultUseBinding::single(VaultUseTarget::Totp {
                origin: "https://example.test".into(),
            }),
            value: VaultPassphrase::new("JBSWY3DPEHPK3PXP"),
        },
    )
    .await
    .unwrap() else {
        panic!("expected Saved");
    };
    let OwnerVaultResult::Saved { id: card_id } = owner_vault_dispatch(
        &f,
        OwnerVaultRequest::Create {
            name: "corp-card".into(),
            kind: "Payment card".into(),
            use_binding: VaultUseBinding {
                target: VaultUseTarget::AnySite,
                extra_targets: Vec::new(),
                value_kind: VaultValueKind::PaymentCard,
            },
            value: VaultPassphrase::new(
                r#"{"number":"4242424242424242","expiry_month":8,"expiry_year":2099,"security_code":"123"}"#,
            ),
        },
    )
    .await
    .unwrap()
    else {
        panic!("expected Saved");
    };
    let OwnerVaultResult::Saved { id: pw_id } = owner_vault_dispatch(
        &f,
        OwnerVaultRequest::Create {
            name: "single-pw".into(),
            kind: "Password".into(),
            use_binding: VaultUseBinding::single(VaultUseTarget::Site {
                origin: "https://single.example.test".into(),
            }),
            value: VaultPassphrase::new("pw-only-once"),
        },
    )
    .await
    .unwrap() else {
        panic!("expected Saved");
    };

    // Protected kinds cannot add extra uses.
    let env_target = json!({"kind": "command_environment", "name": "TOKEN", "origin": "https://api.example.test"});
    assert!(vault_uses_cmd(
        &f,
        "add",
        json!({"credential_id": totp_id, "target": env_target})
    )
    .await
    .is_err());
    assert!(vault_uses_cmd(
        &f,
        "add",
        json!({"credential_id": card_id, "target": env_target})
    )
    .await
    .is_err());

    // Workspace-escaping file path is refused.
    assert!(vault_uses_cmd(
        &f,
        "add",
        json!({"credential_id": pw_id, "target": {"kind": "file", "path": "/etc/chariox-outside-workspace"}})
    )
    .await
    .is_err());

    // Embedded action or unknown fields in JSON are refused.
    assert!(vault_uses_cmd(
        &f,
        "add",
        json!({"action": "remove", "credential_id": pw_id, "target": env_target})
    )
    .await
    .is_err());
    assert!(vault_uses_cmd(
        &f,
        "add",
        json!({"credential_id": pw_id, "target": env_target, "unexpected": true})
    )
    .await
    .is_err());

    // Removing the last remaining use is refused.
    assert!(vault_uses_cmd(
        &f,
        "remove",
        json!({"credential_id": pw_id, "target": {"kind": "site", "origin": "https://single.example.test"}})
    )
    .await
    .is_err());

    // During a completion check, `vault uses` is refused by the shared room-command gate and
    // mutates no Vault entry.
    f.state.start_completion_check_for_test(
        &f.request.session_id,
        f.request.target_agent_id.as_deref().unwrap(),
    );
    let refused = vault_uses_cmd(
        &f,
        "add",
        json!({"credential_id": pw_id, "target": env_target}),
    )
    .await
    .expect_err("completion check must refuse vault uses");
    assert!(
        refused["error"]
            .as_str()
            .is_some_and(|message| message.contains("completion_check")),
        "expected completion_check refusal: {refused}"
    );
    let OwnerVaultResult::Activity { events, .. } =
        owner_vault_dispatch(&f, OwnerVaultRequest::Activity { id: pw_id.clone() })
            .await
            .unwrap()
    else {
        panic!("expected Activity");
    };
    assert!(
        !events.iter().any(|e| e.event.contains("Use added by")),
        "refused completion-check command must not mutate Vault entry uses"
    );
    f.state.shutdown_cleanup().await.unwrap();
}

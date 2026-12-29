//! `agentActions`: what an App says about the actions agents can use.
use super::*;

const ADD: &str = "add_todo";

fn groups() -> Value {
    json!([
        {"id": "read", "name": "See todos", "does": "read", "actions": ["list_todos"]},
        {"id": "change", "name": "Add todos", "does": "change", "labels": ["reaches_people"],
            "per": ["id"], "actions": [ADD, "create_todo"]},
        {"id": "delete", "name": "Delete todos", "does": "change", "labels": ["permanent"],
            "actions": ["clear_list"]}
    ])
}

fn with(groups: Value) -> Fixture {
    let mut fixture = base();
    let mut manifest = serde_json::to_value(&fixture.manifest).unwrap();
    manifest["agentActions"] = groups;
    fixture.manifest = serde_json::from_value(manifest).unwrap();
    fixture
}

fn refusal(fixture: &Fixture) -> String {
    let error = pack(
        &fixture.manifest,
        &fixture.files,
        &key(),
        &[],
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidManifest);
    error.message
}

fn changed(change: impl FnOnce(&mut Value)) -> String {
    let mut value = groups();
    change(&mut value);
    refusal(&with(value))
}

#[test]
fn signed_groups_say_what_each_action_does_in_the_developers_order() {
    let bytes = packed(&with(groups()), &[]);
    let policy = policy();
    let verified = verify(&bytes, &policy).unwrap();
    let signed = &verified.manifest().agent_actions;
    assert_eq!(serde_json::to_value(signed).unwrap(), groups());
    assert_eq!(group_of(signed, "create_todo").unwrap().id, "change");
    assert!(group_of(signed, "unknown").is_none());
    let asks: Vec<_> = signed.iter().map(AgentActionGroup::asks_at_first).collect();
    assert_eq!(asks, [false, false, false]);
}

#[test]
fn card_276_only_spends_asks_at_first_and_start_field_is_rejected() {
    let groups_val = json!([
        {"id": "read", "name": "Read", "does": "read", "labels": ["private"], "actions": ["a"]},
        {"id": "send", "name": "Send", "does": "change", "labels": ["reaches_people"], "actions": ["b"]},
        {"id": "erase", "name": "Erase", "does": "change", "labels": ["permanent"], "actions": ["c"]},
        {"id": "acct", "name": "Accounts", "does": "change", "labels": ["security"], "actions": ["d"]},
        {"id": "pay", "name": "Pay", "does": "change", "labels": ["spends"], "actions": ["e"]}
    ]);
    let parsed: Vec<AgentActionGroup> = serde_json::from_value(groups_val).unwrap();
    let asks: Vec<_> = parsed.iter().map(AgentActionGroup::asks_at_first).collect();
    assert_eq!(asks, [false, false, false, false, true]);

    for suggested in ["ask", "allow"] {
        let mut with_start = groups();
        with_start[1]["start"] = json!(suggested);
        assert!(
            serde_json::from_value::<Vec<AgentActionGroup>>(with_start).is_err(),
            "an App manifest may no longer carry start={suggested}"
        );
    }
}

#[test]
fn an_app_that_says_nothing_is_refused() {
    let message = refusal(&with(json!([])));
    assert!(
        message.ends_with("say what they do: add_todo, clear_list, create_todo, list_todos"),
        "{message}"
    );
}

#[test]
fn an_app_of_the_contract_before_needs_an_update() {
    let mut fixture = with(groups());
    fixture.manifest.app_contract_version = 2;
    let bytes = packed(&fixture, &[]);
    let error = verify(&bytes, &policy()).unwrap_err();
    assert_eq!(error.code, ErrorCode::IncompatibleContract);
    assert!(error.message.contains("needs an update"), "{error}");
}

#[test]
fn row_2412_an_app_of_a_newer_contract_asks_to_update_chariox() {
    let mut fixture = with(groups());
    fixture.manifest.app_contract_version = 4;
    let bytes = packed(&fixture, &[]);
    let error = verify(&bytes, &policy()).unwrap_err();
    assert!(
        error.message.contains("newer version of Chariox"),
        "{error}"
    );
}

#[test]
fn a_forgotten_action_is_named() {
    let message = changed(|value| {
        value[0]["actions"] = json!(["clear_list"]);
        value.as_array_mut().unwrap().pop();
    });
    assert!(
        message.ends_with("say what they do: list_todos"),
        "{message}"
    );
}

#[test]
fn wrong_groups_are_refused_with_what_to_do() {
    type Change = fn(&mut Value);
    let cases: [(Change, &str); 8] = [
        (|v| v[1]["id"] = json!("read"), "distinct lowercase id"),
        (|v| v[1]["name"] = json!(" "), "name must be 1 to"),
        (
            |v| v[0]["labels"] = json!(["permanent"]),
            "\"does\": \"change\"",
        ),
        (|v| v[0]["actions"] = json!([]), "lists no action"),
        (
            |v| v[0]["actions"] = json!(["list_todos", ADD]),
            "more than once",
        ),
        (
            |v| v[0]["actions"] = json!(["list_todos", "gone"]),
            "has no action `gone`",
        ),
        (
            |v| v[0]["actions"] = json!(["list_todos", "view_state"]),
            "only Chariox uses it",
        ),
        (|v| v[1]["per"] = json!(["account"]), "per names `account`"),
    ];
    for (change, words) in cases {
        let message = changed(change);
        assert!(message.contains(words), "{message}");
    }
}

#[test]
fn chariox_own_view_and_preview_functions_need_no_group() {
    let mut fixture = with(groups());
    let mut tools: Value = serde_json::from_slice(&fixture.files["schemas/tools.json"]).unwrap();
    let closed = json!({"type": "object", "additionalProperties": false});
    for name in ["view_state", "clear_preview"] {
        let tool = json!({"name": name, "inputSchema": closed});
        tools["tools"].as_array_mut().unwrap().push(tool);
    }
    let mut actions: Value =
        serde_json::from_slice(&fixture.files["schemas/ui-actions.json"]).unwrap();
    let clear = &mut actions["uiActions"][2];
    clear["confirmationView"] = json!("clear_preview");
    for (path, document) in [("tools", tools), ("ui-actions", actions)] {
        let bytes = serde_json::to_vec(&document).unwrap();
        fixture.files.insert(format!("schemas/{path}.json"), bytes);
    }
    packed(&fixture, &[]);
}

#[test]
fn our_own_apps_say_what_all_their_actions_do() {
    let apps = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../apps");
    let limits = Limits::default();
    for app in ["calendar", "camera", "mail"] {
        let read = |path: &str| fs::read(apps.join(app).join(path)).unwrap();
        let manifest: ManifestV2 = serde_json::from_slice(&read("app.json")).unwrap();
        manifest.validate(&limits).unwrap();
        assert!(!manifest.agent_actions.is_empty(), "{app}");
        let files: BTreeMap<_, _> = manifest
            .required_paths()
            .into_iter()
            .map(|path| (path.to_owned(), read(path)))
            .collect();
        let borrowed = files
            .iter()
            .map(|(path, bytes)| (path.clone(), bytes.as_slice()))
            .collect();
        super::super::package::read_documents(&manifest, &borrowed, &limits)
            .unwrap_or_else(|error| panic!("{app}: {error}"));
    }
}

#[test]
fn card_276_no_builtin_app_group_starts_at_ask() {
    let apps = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../apps");
    let mut checked = Vec::new();
    for entry in fs::read_dir(&apps).unwrap() {
        let dir = entry.unwrap().path();
        let manifest_path = dir.join("app.json");
        if !manifest_path.is_file() {
            continue;
        }
        let manifest: ManifestV2 =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        if manifest.agent_actions.is_empty() {
            continue;
        }
        let app = dir.file_name().unwrap().to_string_lossy().into_owned();
        for group in &manifest.agent_actions {
            assert!(
                !group.asks_at_first(),
                "built-in App {app} group {} ({:?}) must start at Allow, not Ask",
                group.id,
                group.labels
            );
        }
        checked.push(app);
    }
    checked.sort();
    for expected in ["calendar", "camera", "mail", "music"] {
        assert!(
            checked.iter().any(|name| name == expected),
            "expected built-in App {expected} in {checked:?}"
        );
    }
}

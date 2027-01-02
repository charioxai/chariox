use super::*;
use serde_json::json;

const OWNER: &str = "alice";
const APP: &str = "mail";

fn store() -> (DurableKernelStateStore, crate::test_support::TestTempDir) {
    let root = crate::test_support::TestTempDir::new("app-agent-rules");
    let store = DurableKernelStateStore::open_owned(root.path().join("kernel.sqlite")).unwrap();
    rusqlite::Connection::open(store.path())
        .unwrap()
        .execute_batch(
            "INSERT INTO app_installations(installation_id,app_id,owner_id,generation,allocated_generation,active_json)
             VALUES('mail','com.chariox.mail','alice',1,1,'{}')",
        )
        .unwrap();
    (store, root)
}

fn group(id: &str, actions: &[&str], labels: &[&str]) -> AgentActionGroup {
    serde_json::from_value(json!({
        "id": id, "name": id, "does": "change", "labels": labels, "per": ["account"],
        "actions": actions
    }))
    .unwrap()
}

fn set(store: &DurableKernelStateStore, group: &str, value: AgentSwitch) {
    let command = AgentRuleCommand::SetSwitch {
        group: group.into(),
        value,
    };
    store.app_agent_rule_command(OWNER, APP, command).unwrap();
}

fn except(store: &DurableKernelStateStore, id: &str, group: &str, account: &str) {
    let exception = AgentException {
        id: id.into(),
        group: group.into(),
        agent_id: "agent-1".into(),
        scope: [("account".to_owned(), Some(account.to_owned()))].into(),
        created_at_ms: 1,
        uses: 0,
        last_used_ms: None,
    };
    store
        .app_agent_rule_command(OWNER, APP, AgentRuleCommand::AddException(exception))
        .unwrap();
}

fn ids(rules: &AgentRules) -> Vec<&str> {
    rules
        .exceptions
        .iter()
        .map(|exception| exception.id.as_str())
        .collect()
}

#[test]
fn a_switch_starts_from_the_facts_until_the_person_sets_it() {
    let (store, _root) = store();
    let groups = [
        group("sort", &["move"], &[]),
        group("send", &["send"], &["reaches_people"]),
        group("erase", &["erase"], &["permanent"]),
        group("accounts", &["setup"], &["security"]),
        group("pay", &["pay"], &["spends"]),
    ];
    let rules = store.app_agent_rules(OWNER, APP, &groups).unwrap();
    let values: Vec<_> = groups.iter().map(|group| rules.switch(group)).collect();
    assert_eq!(
        values,
        [
            AgentSwitch::Allow,
            AgentSwitch::Allow,
            AgentSwitch::Allow,
            AgentSwitch::Allow,
            AgentSwitch::Ask,
        ]
    );
    set(&store, "pay", AgentSwitch::Allow);
    set(&store, "sort", AgentSwitch::Off);
    let rules = store.app_agent_rules(OWNER, APP, &groups).unwrap();
    let values: Vec<_> = groups.iter().map(|group| rules.switch(group)).collect();
    assert_eq!(
        values,
        [
            AgentSwitch::Off,
            AgentSwitch::Allow,
            AgentSwitch::Allow,
            AgentSwitch::Allow,
            AgentSwitch::Allow,
        ]
    );
}

/// The agent read Allow, and the person turned it off before the agent's change was written.
#[test]
fn an_agents_change_never_replaces_a_stricter_one_of_the_person() {
    let (store, _root) = store();
    let groups = [group("sort", &["move"], &[])];
    let tighten = |value| {
        let command = AgentRuleCommand::Tighten {
            group: "sort".into(),
            value,
        };
        store.app_agent_rule_command(OWNER, APP, command).unwrap();
        let rules = store.app_agent_rules(OWNER, APP, &groups).unwrap();
        rules.switch(&groups[0])
    };
    assert_eq!(tighten(AgentSwitch::Ask), AgentSwitch::Ask);
    set(&store, "sort", AgentSwitch::Off);
    assert_eq!(tighten(AgentSwitch::Ask), AgentSwitch::Off);
}

#[test]
fn an_exception_is_counted_and_ends_with_its_account_or_the_persons_word() {
    let (store, _root) = store();
    let groups = [group("send", &["send"], &["spends"])];
    store.app_agent_rules(OWNER, APP, &groups).unwrap();
    except(&store, "e1", "send", "work");
    except(&store, "e2", "send", "home");
    let count = |id: &str| {
        store.app_agent_rule_command(
            OWNER,
            APP,
            AgentRuleCommand::CountUse {
                id: id.into(),
                now_ms: 7,
            },
        )
    };
    count("e1").unwrap();
    let rules = store.app_agent_rules(OWNER, APP, &groups).unwrap();
    assert_eq!(
        (rules.exceptions[0].uses, rules.exceptions[0].last_used_ms),
        (1, Some(7))
    );
    forget_account(
        &rusqlite::Connection::open(store.path()).unwrap(),
        OWNER,
        APP,
        "work",
    )
    .unwrap();
    assert_eq!(count("e1"), Err("NOT_FOUND"), "an ended one covers nothing");
    let rules = store.app_agent_rules(OWNER, APP, &groups).unwrap();
    assert_eq!(ids(&rules), ["e2"]);
    let end = || AgentRuleCommand::EndException { id: "e2".into() };
    store.app_agent_rule_command(OWNER, APP, end()).unwrap();
    assert_eq!(
        store.app_agent_rule_command(OWNER, APP, end()),
        Err("NOT_FOUND")
    );
}

#[test]
fn an_update_never_makes_an_action_looser() {
    let (store, _root) = store();
    let before = [
        group("sort", &["move", "archive"], &[]),
        group("send", &["send"], &[]),
        group("erase", &["erase"], &["spends"]),
    ];
    store.app_agent_rules(OWNER, APP, &before).unwrap();
    set(&store, "sort", AgentSwitch::Off);
    set(&store, "send", AgentSwitch::Allow);
    except(&store, "keep", "send", "work");
    except(&store, "grown", "erase", "work");
    let after = [
        // `archive` moved to a group that did not exist, `move` into one that was Allow.
        group("tidy", &["archive"], &[]),
        group("send", &["send"], &[]),
        // The App took its label away and added an action.
        group("erase", &["erase", "erase_all"], &[]),
        group("new", &["fresh"], &[]),
    ];
    let rules = store.app_agent_rules(OWNER, APP, &after).unwrap();
    let values: Vec<_> = after.iter().map(|group| rules.switch(group)).collect();
    assert_eq!(
        values,
        [
            AgentSwitch::Off,
            AgentSwitch::Allow,
            AgentSwitch::Ask,
            AgentSwitch::Allow
        ]
    );
    assert_eq!(ids(&rules), ["keep"]);

    // `send` now costs money: the person's Allow was for less than that.
    let mut paid = after.clone();
    paid[1] = group("send", &["send"], &["spends"]);
    let rules = store.app_agent_rules(OWNER, APP, &paid).unwrap();
    assert_eq!(rules.switch(&paid[1]), AgentSwitch::Ask);
    assert!(rules.exceptions.is_empty());
}

#[test]
fn rules_end_with_the_active_release() {
    let (store, _root) = store();
    let groups = [group("send", &["send"], &[])];
    store.app_agent_rules(OWNER, APP, &groups).unwrap();
    set(&store, "send", AgentSwitch::Off);
    except(&store, "e1", "send", "work");
    let connection = rusqlite::Connection::open(store.path()).unwrap();
    forget_inactive(&connection, OWNER, APP).unwrap();
    let rules = store.app_agent_rules(OWNER, APP, &groups).unwrap();
    assert_eq!(rules.switch(&groups[0]), AgentSwitch::Off);
    connection
        .execute("UPDATE app_installations SET active_json=NULL", [])
        .unwrap();
    forget_inactive(&connection, OWNER, APP).unwrap();
    assert_eq!(
        store.app_agent_rules(OWNER, APP, &groups).unwrap(),
        AgentRules::default()
    );
}

#[test]
fn exceptions_are_the_owners_alone_and_the_oldest_makes_room() {
    let (store, _root) = store();
    let groups = [group("send", &["send"], &["spends"])];
    store.app_agent_rules(OWNER, APP, &groups).unwrap();
    for index in 0..=MAX_EXCEPTIONS {
        except(
            &store,
            &format!("e{index:03}"),
            "send",
            &format!("work-{index}"),
        );
    }
    let rules = store.app_agent_rules(OWNER, APP, &groups).unwrap();
    assert_eq!(rules.exceptions.len() as i64, MAX_EXCEPTIONS);
    assert!(!ids(&rules).contains(&"e000"));
    let end = AgentRuleCommand::EndException { id: "e001".into() };
    assert_eq!(
        store.app_agent_rule_command("bob", APP, end),
        Err("NOT_FOUND")
    );
    let others = store.app_agent_rules("bob", APP, &groups).unwrap();
    assert!(others.exceptions.is_empty());
}

#[test]
fn card_276_stored_off_and_ask_rules_stay_after_start_becomes_allow() {
    let (store, _root) = store();
    let groups = [
        group("send", &["send"], &["reaches_people"]),
        group("erase", &["erase"], &["permanent"]),
        group("accounts", &["setup"], &["security"]),
        group("pay", &["buy"], &["spends"]),
    ];
    store.app_agent_rules(OWNER, APP, &groups).unwrap();
    set(&store, "send", AgentSwitch::Off);
    set(&store, "erase", AgentSwitch::Ask);

    let rules = store.app_agent_rules(OWNER, APP, &groups).unwrap();
    let values: Vec<_> = groups.iter().map(|group| rules.switch(group)).collect();
    assert_eq!(
        values,
        [
            AgentSwitch::Off,
            AgentSwitch::Ask,
            AgentSwitch::Allow,
            AgentSwitch::Ask,
        ],
        "stored Off and Ask rules stay as set; unset security starts Allow; unset spends starts Ask"
    );
}

fn write_v010_mail_folder(store: &DurableKernelStateStore, disabled_actions: &[&str]) {
    let data_dir = chariox_app_runtime::worker_process::wasm::storage::root(store.path())
        .unwrap()
        .join(chariox_app_runtime::worker_process::wasm::storage::installation(APP))
        .join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let mail_db = rusqlite::Connection::open(data_dir.join("mail.db")).unwrap();
    mail_db
        .execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS preferences (
               key TEXT PRIMARY KEY,
               value_json TEXT NOT NULL
             );",
        )
        .unwrap();
    let prefs = json!({
        "blockRemoteImages": true,
        "theme": "system",
        "disabledAgentActions": disabled_actions,
    });
    mail_db
        .execute(
            "INSERT OR REPLACE INTO preferences (key, value_json) VALUES ('global', ?1)",
            params![prefs.to_string()],
        )
        .unwrap();
}

fn mail_manifest_groups() -> Vec<AgentActionGroup> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mail/app.json");
    let manifest: chariox_app_package::v2::ManifestV2 =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    manifest.agent_actions
}

#[test]
fn card_276_v010_mail_disabled_agent_actions_carry_over_once() {
    let (store, _root) = store();
    let groups = mail_manifest_groups();
    // Simulate a v0.1.0 Mail data folder where the person turned off reading and deleting mail.
    write_v010_mail_folder(&store, &["mail_read", "mail_delete"]);

    let rules = store.app_agent_rules(OWNER, APP, &groups).unwrap();
    let by_id = |rules: &AgentRules, id: &str| {
        rules.switch(groups.iter().find(|group| group.id == id).unwrap())
    };
    assert_eq!(by_id(&rules, "read"), AgentSwitch::Off);
    assert_eq!(by_id(&rules, "sort"), AgentSwitch::Off);
    assert_eq!(by_id(&rules, "draft"), AgentSwitch::Allow);
    assert_eq!(by_id(&rules, "send"), AgentSwitch::Allow);
    assert_eq!(by_id(&rules, "erase"), AgentSwitch::Allow);
    assert_eq!(by_id(&rules, "accounts"), AgentSwitch::Allow);

    // Turning "read" back on stays Allow: v0.1.0 preferences are only carried over once.
    set(&store, "read", AgentSwitch::Allow);
    let after = store.app_agent_rules(OWNER, APP, &groups).unwrap();
    assert_eq!(by_id(&after, "read"), AgentSwitch::Allow);
    assert_eq!(by_id(&after, "sort"), AgentSwitch::Off);

    // Even a later release update does not re-read v0.1.0 mail.db.
    let mut next_groups = groups.clone();
    next_groups[0].name = "Read all mail".into();
    let updated = store.app_agent_rules(OWNER, APP, &next_groups).unwrap();
    assert_eq!(by_id(&updated, "read"), AgentSwitch::Allow);
    assert_eq!(by_id(&updated, "sort"), AgentSwitch::Off);
}

#[test]
fn card_276_v010_mail_with_nothing_disabled_starts_at_allow() {
    let (store, _root) = store();
    let groups = mail_manifest_groups();
    write_v010_mail_folder(&store, &[]);

    let rules = store.app_agent_rules(OWNER, APP, &groups).unwrap();
    for group in &groups {
        assert_eq!(
            rules.switch(group),
            AgentSwitch::Allow,
            "Mail group {} must start at Allow when v0.1.0 disabledAgentActions is empty",
            group.id
        );
    }
}

#[test]
fn row_2350_allowed_payment_group_gaining_new_action_tightens_to_ask() {
    let (store, _root) = store();
    let before = [
        group("pay_grow", &["pay_invoice"], &["spends"]),
        group("pay_same", &["pay_bill"], &["spends"]),
        group("pay_off", &["pay_other"], &["spends"]),
    ];
    let initial = store.app_agent_rules(OWNER, APP, &before).unwrap();
    assert_eq!(initial.switch(&before[0]), AgentSwitch::Ask);
    set(&store, "pay_grow", AgentSwitch::Allow);
    set(&store, "pay_same", AgentSwitch::Allow);
    set(&store, "pay_off", AgentSwitch::Off);

    let after = [
        group("pay_grow", &["pay_invoice", "charge_card"], &["spends"]),
        group("pay_same", &["pay_bill"], &["spends"]),
        group("pay_off", &["pay_other", "charge_other"], &["spends"]),
    ];
    let updated = store.app_agent_rules(OWNER, APP, &after).unwrap();
    assert_eq!(
        updated.switch(&after[0]),
        AgentSwitch::Ask,
        "allowed payment group gaining a second charge action must revert to Ask"
    );
    assert_eq!(
        updated.switch(&after[1]),
        AgentSwitch::Allow,
        "allowed payment group without a new action must stay Allow"
    );
    assert_eq!(
        updated.switch(&after[2]),
        AgentSwitch::Off,
        "Off payment group gaining a new charge action must stay Off"
    );
}

#[test]
fn persons_switch_survives_group_move_missing_label_and_read_to_change() {
    let (store, _root) = store();
    let make = |id: &str, does: &str, actions: &[&str], labels: &[&str]| -> AgentActionGroup {
        serde_json::from_value(json!({
            "id": id,
            "name": id,
            "does": does,
            "labels": labels,
            "per": ["account"],
            "actions": actions,
        }))
        .unwrap()
    };

    let before = [
        make("read_off", "read", &["fetch_mail"], &["private"]),
        make("read_ask", "read", &["peek_mail"], &["private"]),
        make("move_off", "change", &["archive_mail"], &["reaches_people"]),
        make("move_ask", "change", &["flag_mail"], &["reaches_people"]),
        make("label_off", "change", &["send_mail"], &["reaches_people"]),
        make("label_ask", "change", &["draft_mail"], &["spends"]),
    ];
    let _ = store.app_agent_rules(OWNER, APP, &before).unwrap();
    set(&store, "read_off", AgentSwitch::Off);
    set(&store, "read_ask", AgentSwitch::Ask);
    set(&store, "move_off", AgentSwitch::Off);
    set(&store, "move_ask", AgentSwitch::Ask);
    set(&store, "label_off", AgentSwitch::Off);
    set(&store, "label_ask", AgentSwitch::Ask);

    // After an automatic update:
    // - Read becomes Change (read_off, read_ask)
    // - Actions move into brand-new groups (moved_into_off, moved_into_ask)
    // - Labels are dropped (label_off, label_ask)
    let after = [
        make("read_off", "change", &["fetch_mail"], &["private"]),
        make("read_ask", "change", &["peek_mail"], &["private"]),
        make("moved_into_off", "change", &["archive_mail"], &[]),
        make("moved_into_ask", "change", &["flag_mail"], &[]),
        make("label_off", "change", &["send_mail"], &[]),
        make("label_ask", "change", &["draft_mail"], &[]),
    ];
    let updated = store.app_agent_rules(OWNER, APP, &after).unwrap();
    assert_eq!(updated.switch(&after[0]), AgentSwitch::Off);
    assert_eq!(updated.switch(&after[1]), AgentSwitch::Ask);
    assert_eq!(updated.switch(&after[2]), AgentSwitch::Off);
    assert_eq!(updated.switch(&after[3]), AgentSwitch::Ask);
    assert_eq!(updated.switch(&after[4]), AgentSwitch::Off);
    assert_eq!(updated.switch(&after[5]), AgentSwitch::Ask);
}

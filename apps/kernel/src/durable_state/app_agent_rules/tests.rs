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
    ];
    let rules = store.app_agent_rules(OWNER, APP, &groups).unwrap();
    let values: Vec<_> = groups.iter().map(|group| rules.switch(group)).collect();
    assert_eq!(
        values,
        [AgentSwitch::Allow, AgentSwitch::Allow, AgentSwitch::Ask]
    );
    set(&store, "erase", AgentSwitch::Allow);
    set(&store, "sort", AgentSwitch::Off);
    let rules = store.app_agent_rules(OWNER, APP, &groups).unwrap();
    let values: Vec<_> = groups.iter().map(|group| rules.switch(group)).collect();
    assert_eq!(
        values,
        [AgentSwitch::Off, AgentSwitch::Allow, AgentSwitch::Allow]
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
        group("erase", &["erase"], &["permanent"]),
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

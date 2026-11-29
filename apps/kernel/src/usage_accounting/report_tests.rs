use super::*;
use serde_json::json;

fn turn(prompt: &str, agent: &str, parent: Option<&str>, amount: u64) -> TurnUsage {
    let usage = super::super::codex_usage(&json!({"inputTokens":amount,"cachedInputTokens":0,"outputTokens":1,"reasoningOutputTokens":0})).unwrap();
    let t = TurnUsage {
        session_id: "session".into(),
        agent_id: agent.into(),
        parent_agent_id: parent.map(str::to_string),
        prompt_id: prompt.into(),
        provider_run_id: "run".into(),
        provider: "codex".into(),
        model: "gpt-5.3-codex".into(),
        completed: true,
        usage: Some(usage),
        provider_counters: Some(usage),
    };
    t
}
#[test]
fn mp08_mp10_mp11_cumulative_reset_missing_and_reasoning_are_checked() {
    let a = super::super::codex_usage(&json!({"inputTokens":100,"cachedInputTokens":40,"outputTokens":10,"reasoningOutputTokens":6})).unwrap();
    let b = super::super::codex_usage(&json!({"inputTokens":130,"cachedInputTokens":60,"outputTokens":15,"reasoningOutputTokens":8})).unwrap();
    let diff = b.difference(a).unwrap();
    assert_eq!(diff.input, Some(30));
    assert_eq!(diff.cached_input, Some(20));
    assert_eq!(diff.output, Some(5));
    assert_eq!(diff.reasoning, Some(2));
    assert!(a.difference(b).is_none());
    assert_eq!(b.difference(Usage::default()).unwrap().input, None);
}
#[test]
fn mp08_mp10_mp11_agent_tree_totals_do_not_double_count_child_usage() {
    let report = from_turns(
        "session",
        vec![
            turn("p1", "root", None, 10),
            turn("p2", "child", Some("root"), 20),
            turn("p3", "other", None, 30),
        ],
    );
    assert_eq!(report.total.usage.input, Some(60));
    assert_eq!(report.agents["root"].usage.input, Some(10));
    assert_eq!(report.delegation_trees["root"].usage.input, Some(30));
    assert_eq!(report.delegation_trees["child"].usage.input, Some(20));
}
#[test]
fn mp08_mp10_mp11_durable_latest_update_survives_reopen_and_paging() {
    let dir = crate::test_support::TestWorktree::new("mp08-mp10-mp11-usage");
    let file = dir.path().join("usage.db");
    let store = OperationalHistoryStore::open(file.clone()).unwrap();
    for n in 0..502 {
        let t = turn("p1", "root", None, n);
        store
            .append_operational_event(
                crate::history::HistoryEventKind::ProviderStatus,
                None,
                None,
                BTreeMap::from([(METADATA_KEY.into(), json!(t))]),
                crate::history::HistoryEventTurnContext {
                    session_id: Some("session".into()),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    let a = load(&store, "session").unwrap();
    assert_eq!(a.turns.len(), 1);
    assert_eq!(a.total.usage.input, Some(501));
    assert_eq!(load(&store, "foreign").unwrap().turns.len(), 0);
    drop(store);
    let b = load(&OperationalHistoryStore::open(file).unwrap(), "session").unwrap();
    assert_eq!(a, b);
}
#[test]
fn mp08_mp10_mp11_unknown_model_does_not_erase_counters_and_missing_remains_unavailable() {
    let mut t = turn("p1", "root", None, 10);
    t.model = "gpt-6.1-sol".into();
    let measured = from_turns("session", vec![t.clone()]);
    assert_eq!(measured.total.usage.input, Some(10));
    assert_eq!(measured.total.unavailable_turns, 0);
    let wire = serde_json::to_value(&t).unwrap();
    assert!(wire.get("api_equivalent_nanodollars").is_none());
    assert!(wire.get("price_table_version").is_none());
    assert!(wire.get("price_table_date").is_none());
    t.usage = None;
    let r = from_turns("session", vec![t]);
    assert_eq!(r.total.unavailable_turns, 1);
    assert_eq!(r.total.usage.input, None);
}

#[test]
fn mp08_mp10_mp11_unmeasured_bound_prompt_does_not_disappear_from_total() {
    let dir = crate::test_support::TestWorktree::new("mp08-mp10-mp11-usage");
    let store = OperationalHistoryStore::open(dir.path().join("usage.db")).unwrap();
    store
        .append_operational_event(
            crate::history::HistoryEventKind::UserPrompt,
            None,
            None,
            BTreeMap::new(),
            crate::history::HistoryEventTurnContext {
                session_id: Some("session".into()),
                agent_id: Some("root".into()),
                prompt_id: Some("missing".into()),
                provider_run_id: Some("run".into()),
                provider: Some("codex".into()),
                model: Some("gpt-5.3-codex".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let report = load(&store, "session").unwrap();
    assert_eq!(report.total.turns, 1);
    assert_eq!(report.total.unavailable_turns, 1);
    assert_eq!(report.total.usage.input, None);
}

#[test]
fn mp08_mp10_mp11_previous_usage_lookup_does_not_decode_other_turns() {
    let dir = crate::test_support::TestWorktree::new("mp08-usage-scoped-lookup");
    let store = OperationalHistoryStore::open(dir.path().join("usage.db")).unwrap();
    let t = turn("p1", "root", None, 10);
    store
        .append_operational_event(
            HistoryEventKind::ProviderStatus,
            None,
            None,
            BTreeMap::from([(METADATA_KEY.into(), json!(t))]),
            crate::history::HistoryEventTurnContext {
                session_id: Some("session".into()),
                prompt_id: Some("p1".into()),
                provider_run_id: Some("run".into()),
                ..Default::default()
            },
        )
        .unwrap();
    store
        .append_operational_event(
            HistoryEventKind::ProviderStatus,
            None,
            None,
            BTreeMap::from([(METADATA_KEY.into(), json!("malformed unrelated record"))]),
            crate::history::HistoryEventTurnContext {
                session_id: Some("session".into()),
                prompt_id: Some("unrelated".into()),
                provider_run_id: Some("other-run".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(latest(&store, "session", "p1", "run").unwrap(), Some(t));
    assert!(latest(&store, "session", "p1", "foreign-run")
        .unwrap()
        .is_none());
}

#[test]
fn session_usage_empty_and_populated_preserve_counter_only_wire() {
    for turns in [vec![], vec![turn("prompt", "agent", None, 0)]] {
        let response = crate::local::LocalDaemonResponse::SessionUsage {
            report: from_turns("session", turns),
        };
        let wire = serde_json::to_value(&response).unwrap();
        let report = &wire["SessionUsage"]["report"];
        assert!(report["total"]["usage"]["input_tokens"].is_number());
        assert!(report["total"].get("api_equivalent_nanodollars").is_none());
        for turn in report["turns"].as_array().unwrap() {
            assert_eq!(turn["usage"]["input_tokens"], 0);
            assert!(turn.get("api_equivalent_nanodollars").is_none());
            assert!(turn.get("price_table_version").is_none());
            assert!(turn.get("price_table_date").is_none());
        }
        let decoded: crate::local::LocalDaemonResponse = serde_json::from_value(wire).unwrap();
        assert_eq!(decoded, response);
    }
}

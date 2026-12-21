use super::*;

const ROUTED_COMMAND_CASES: &[&str] = &[
    "prompt agent-2 investigate",
    "room create --name Bench --provider dev-stub --account-profile drill",
    "session create --name Bench",
    "session new",
    "room delete room-2",
    "agent list",
    "agent ls",
    "agent spawn reviewer",
    "agent focus reviewer",
    "agent alias reviewer code-reviewer",
    "agent name reviewer code-reviewer",
    "agent delete code-reviewer",
    "agent destroy code-reviewer",
    "agent remove code-reviewer",
    "agent sub-agents hide coordinator",
    "agent sub-agents show coordinator",
    "agent sub-agents unhide coordinator",
    "agent wait cancel wake-123",
    "agent wait cancel-all work-1 1797430000000",
    "agent steer worker-1 stop",
    "agent message worker-1 hello --room 18e6036479710b80 --reply-requested",
    "workflow",
    "workflow list",
    "workflow ls",
    "workflow new qa-flow",
    "workflow create qa-flow",
    "workflow resolve qa-flow",
    "workflow show qa-flow",
    "workflow alias wf-1 qa-flow",
    "workflow responsible qa-flow",
    "workflow responsible qa-flow me",
    "workflow responsible qa-flow you",
    "workflow responsible qa-flow reviewer",
    "workflow node add qa-flow reviewer",
    "workflow node remove qa-flow node-1",
    "workflow node instructions qa-flow node-1 Review the implementation",
    "workflow node can-complete qa-flow node-1 true",
    "workflow node intermediate-output qa-flow node-1 false",
    "workflow node wait-for-all-inputs qa-flow node-1 true",
    "workflow node max-turns qa-flow node-1 3",
    "workflow endpoint new qa-flow node-1 default",
    "workflow endpoint create qa-flow node-1 default",
    "workflow endpoint alias qa-flow endpoint-1 default",
    "workflow edge add qa-flow node-1 node-2",
    "workflow edge remove qa-flow edge-1",
    "workflow run qa-flow default Run QA",
    "workflow run qa-flow default --queue urgent Run QA",
    "workflow queue list",
    "workflow queue move 01a2723c urgent",
    "workflow start qa-flow default Run QA",
    "workflow runs qa-flow",
    "workflow get-run run-1",
    "workflow run get run-1",
    "workflow cancel run-1",
    "workflow resume run-1",
    "mcp list",
    "mcp ls",
    "mcp show playwright",
    "mcp get playwright",
    "mcp install-json {\"name\":\"playwright\"}",
    "mcp update-json {\"name\":\"playwright\"}",
    "mcp uninstall playwright",
    "mcp remove playwright",
    "mcp import codex playwright",
    "mcp grant reviewer playwright",
    "mcp revoke reviewer playwright",
    "skills list",
    "skills load skill-id",
    "skills preview {}",
    "skills mutate review-id {}",
    "credential list",
    "credential ls",
    "credential get credential-1",
    "credential show credential-1",
    "credential upsert-json {\"id\":\"credential-1\"}",
    "credential remove credential-1",
    "credential vault status",
    "credential vault manage",
    "credentials list",
    "credentials get credential-1",
];

#[test]
fn documented_routed_examples_match_execution_policy() {
    for command in meta_commands().filter(|command| command.routed) {
        for example in command
            .examples
            .iter()
            .filter(|example| !example.starts_with("chariox.meta."))
        {
            let tokens = tokenize_command(example).unwrap_or_else(|error| {
                panic!("documented example `{example}` should parse: {error:?}")
            });
            assert_eq!(
                execution_policy(&tokens),
                MetaCommandExecutionPolicy::Routed,
                "documented example `{example}` for `{}` is not routed",
                command.name
            );
        }
    }
}

#[test]
fn routed_command_cases_match_execution_policy() {
    for command in ROUTED_COMMAND_CASES {
        let tokens = tokenize_command(command).unwrap_or_else(|error| {
            panic!("routed command case `{command}` should parse: {error:?}")
        });
        assert_eq!(
            execution_policy(&tokens),
            MetaCommandExecutionPolicy::Routed,
            "`{command}` should be routed by the metaagent command registry",
        );
    }
}

#[test]
fn agent_sub_agents_and_wait_commands_are_admitted_on_room_surface() {
    for allowed in [
        "agent sub-agents hide coordinator",
        "agent sub-agents show coordinator",
        "agent sub-agents unhide coordinator",
        "agent wait cancel wake-123",
        "agent wait cancel-all work-1 1797430000000",
    ] {
        let tokens = tokenize_command(allowed).expect("allowed command should tokenize");
        assert_eq!(
            execution_policy(&tokens),
            MetaCommandExecutionPolicy::Routed,
            "`{allowed}` should be routed",
        );
        assert!(
            crate::runtime::room_tool_admission::command(&tokens).is_ok(),
            "`{allowed}` should be admitted on the regular room surface",
        );
    }
    for name in ["agent sub-agents hide", "agent wait cancel"] {
        let doc = command_docs(MetaCommandDocsArgs {
            command: name.to_string(),
        })
        .unwrap_or_else(|| panic!("docs for `{name}` should exist"));
        let room_doc = crate::runtime::room_tool_admission::command_doc(doc);
        assert_eq!(
            room_doc.get("routed").and_then(serde_json::Value::as_bool),
            Some(true),
            "room discovery should keep `{name}` routed: {room_doc:?}"
        );
        assert_eq!(
            room_doc
                .get("metaagent_policy")
                .and_then(serde_json::Value::as_str),
            Some("allow"),
            "room discovery should keep `{name}` allowed: {room_doc:?}"
        );
    }
    for refused in [
        "agent wait",
        "agent wait list",
        "agent sub-agents",
        "agent sub-agents delete coordinator",
    ] {
        let tokens = tokenize_command(refused).expect("refused command should tokenize");
        assert!(
            matches!(
                execution_policy(&tokens),
                MetaCommandExecutionPolicy::NotRouted { .. }
            ),
            "`{refused}` should not be routed",
        );
        assert!(
            crate::runtime::room_tool_admission::command(&tokens).is_err(),
            "`{refused}` should be refused on the regular room surface",
        );
    }
}

#[test]
fn list_commands_filters_descriptor_table_without_query() {
    let commands = list_commands(MetaCommandListArgs {
        tag: Some("credential".to_string()),
        scope: Some("global".to_string()),
        mutates: Some(true),
        policy: Some("allow".to_string()),
        limit: Some(10),
    });

    assert!(commands.iter().any(|command| {
        matches!(
            command.get("name").and_then(serde_json::Value::as_str),
            Some("credential upsert-json" | "credential remove" | "credential vault")
        )
    }));
    assert!(commands.iter().all(|command| {
        command
            .get("tags")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|tags| tags.iter().any(|tag| tag.as_str() == Some("credential")))
            && command.get("scope").and_then(serde_json::Value::as_str) == Some("global")
            && command.get("mutates").and_then(serde_json::Value::as_bool) == Some(true)
            && command
                .get("metaagent_policy")
                .and_then(serde_json::Value::as_str)
                == Some("allow")
    }));
}

#[test]
fn search_commands_ranks_natural_language_intents() {
    let cases = [
        ("create new agent", "agent spawn"),
        ("make worker", "agent spawn"),
        ("delegate task", "prompt"),
        ("store credential", "credential upsert-json"),
        ("enter new secret", "credential vault"),
        ("stop workflow", "workflow cancel"),
        ("continue workflow", "workflow resume"),
        ("connect workflow nodes", "workflow edge add"),
    ];

    for (query, expected_name) in cases {
        let commands = search_commands(MetaCommandSearchArgs {
            query: Some(query.to_string()),
            tag: None,
            scope: None,
            mutates: None,
            policy: Some("allow".to_string()),
            limit: Some(3),
        });
        assert!(
            commands.iter().any(|command| {
                command.get("name").and_then(serde_json::Value::as_str) == Some(expected_name)
            }),
            "`{query}` should return `{expected_name}` near the top: {commands:?}"
        );
        assert!(
            commands
                .iter()
                .all(|command| command.get("search_score").is_some()),
            "query searches should include match diagnostics"
        );
    }
}

#[test]
fn documented_unrouted_workflow_commands_return_specific_policy_errors() {
    let cases = [
        "workflow endpoint bind qa-flow default queue-1",
        "workflow run-output-schema qa-flow schema-1",
        "workflow edit qa-flow",
    ];

    for command in cases {
        let tokens = tokenize_command(command).expect("command should tokenize");
        let documented = documented_workflow_command(&tokens)
            .unwrap_or_else(|| panic!("`{command}` should resolve to documented workflow docs"));
        assert!(
            !documented.routed,
            "`{command}` should resolve to unrouted docs `{}`",
            documented.name
        );
        let policy = execution_policy(&tokens);
        match policy {
            MetaCommandExecutionPolicy::NotRouted { message } => {
                assert!(
                    message.contains("not routed")
                        || message.contains("not available")
                        || message.contains("not currently exposed")
                        || message.contains("not implemented"),
                    "`{command}` should produce a specific documented error: {message}"
                );
            }
            MetaCommandExecutionPolicy::Denied { message } => {
                assert!(
                    message.contains("not routed")
                        || message.contains("not available")
                        || message.contains("not currently exposed")
                        || message.contains("not implemented"),
                    "`{command}` should produce a specific documented error: {message}"
                );
            }
            MetaCommandExecutionPolicy::Routed => {
                panic!("`{command}` should not be routed");
            }
        }
    }
}

#[test]
fn tokenizer_preserves_quoted_prompt_text() {
    assert_eq!(
        tokenize_command(r#"prompt worker "please inspect the failing test""#)
            .expect("double-quoted prompt should parse"),
        vec!["prompt", "worker", "please inspect the failing test"],
    );
    assert_eq!(
        tokenize_command(r#"prompt worker 'do not expand \slashes'"#)
            .expect("single-quoted prompt should parse"),
        vec!["prompt", "worker", r#"do not expand \slashes"#],
    );
    assert_eq!(
        tokenize_command(r#"prompt worker escaped\ space"#)
            .expect("escaped whitespace should parse"),
        vec!["prompt", "worker", "escaped space"],
    );
}

#[test]
fn tokenizer_rejects_unterminated_quotes() {
    let error = tokenize_command(r#"prompt worker "unterminated"#)
        .expect_err("unterminated quotes should fail");
    assert_eq!(error.message(), "unterminated quote");
}

#[test]
fn tokenizer_takes_agent_answer_free_text_verbatim_and_keeps_quoted_forms() {
    assert_eq!(
        tokenize_command("agent answer card-1 don't stop, it's fine")
            .expect("apostrophes in free text should parse"),
        vec!["agent", "answer", "card-1", "don't stop, it's fine"],
    );
    assert_eq!(
        tokenize_command(r#"agent answer card-1 say "hello" and don't drop "quotes""#)
            .expect("double quotes in free text should parse"),
        vec![
            "agent",
            "answer",
            "card-1",
            r#"say "hello" and don't drop "quotes""#,
        ],
    );
    assert_eq!(
        tokenize_command(r#"agent answer card-1 width is 12" and don't change it"#)
            .expect("unmatched double quote in free text should parse"),
        vec![
            "agent",
            "answer",
            "card-1",
            r#"width is 12" and don't change it"#,
        ],
    );
    assert_eq!(
        tokenize_command(r#"agent answer card-1 "first" and "second""#)
            .expect("multiple quoted phrases stay verbatim"),
        vec!["agent", "answer", "card-1", r#""first" and "second""#],
    );
    assert_eq!(
        tokenize_command("agent answer card-1 line one: don't\nline two: \"quoted\"\nline three")
            .expect("multi-line free text should preserve newlines"),
        vec![
            "agent",
            "answer",
            "card-1",
            "line one: don't\nline two: \"quoted\"\nline three",
        ],
    );
    assert_eq!(
        tokenize_command("agent answer card-1 don't stop\nline two --room room-42")
            .expect("trailing --room splits cleanly from multi-line free text"),
        vec![
            "agent",
            "answer",
            "card-1",
            "don't stop\nline two",
            "--room",
            "room-42",
        ],
    );
    assert_eq!(
        tokenize_command("agent answer card-1 don't mention --room inside a sentence")
            .expect("--room in the middle of free text stays verbatim"),
        vec![
            "agent",
            "answer",
            "card-1",
            "don't mention --room inside a sentence",
        ],
    );
    // Existing quoted forms keep working identically.
    assert_eq!(
        tokenize_command(r#"agent answer card-1 "yes, don't stop""#)
            .expect("double-quoted answer should unquote"),
        vec!["agent", "answer", "card-1", "yes, don't stop"],
    );
    assert_eq!(
        tokenize_command("agent answer card-1 'single quoted'")
            .expect("single-quoted answer should unquote"),
        vec!["agent", "answer", "card-1", "single quoted"],
    );
    assert_eq!(
        tokenize_command(r#"agent answer card-1 "yes, proceed" --room room-42"#)
            .expect("quoted answer with --room should work"),
        vec![
            "agent",
            "answer",
            "card-1",
            "yes, proceed",
            "--room",
            "room-42"
        ],
    );
    assert_eq!(
        tokenize_command(r#"agent answer card-1 "pass --room later""#)
            .expect("--room inside outer quotes must not be split"),
        vec!["agent", "answer", "card-1", "pass --room later"],
    );
    // Explicit `--` separator and flag errors stay intact.
    assert_eq!(
        tokenize_command("agent answer card-1 -- --don't treat as flag\nline 2")
            .expect("-- literal separator preserves verbatim free text"),
        vec![
            "agent",
            "answer",
            "card-1",
            "--",
            "--don't treat as flag\nline 2",
        ],
    );
    assert_eq!(
        tokenize_command("agent answer perm-flag --choice allow")
            .expect("leading flag token stays separate for unknown-flag validation"),
        vec!["agent", "answer", "perm-flag", "--choice", "allow"],
    );
    assert_eq!(
        tokenize_command("agent answer card-1 \"Note\"\n---\nkeep going")
            .expect("quoted lead followed by markdown divider stays verbatim"),
        vec!["agent", "answer", "card-1", "\"Note\"\n---\nkeep going"],
    );
    assert_eq!(
        tokenize_command("agent answer perm-peer allow --kernel elsewhere")
            .expect("trailing --kernel splits for peer_decision_refused validation"),
        vec![
            "agent",
            "answer",
            "perm-peer",
            "allow",
            "--kernel",
            "elsewhere"
        ],
    );
}

#[test]
fn command_docs_prefer_specific_denial_policy_entries() {
    let docs = command_docs(MetaCommandDocsArgs {
        command: "credential set-secret".to_string(),
    })
    .expect("credential secret mutation docs should exist");

    assert_eq!(
        docs.get("name").and_then(serde_json::Value::as_str),
        Some("credential secret mutation")
    );
    assert_eq!(
        docs.get("metaagent_policy")
            .and_then(serde_json::Value::as_str),
        Some("deny")
    );
    assert_eq!(
        docs.get("routed").and_then(serde_json::Value::as_bool),
        Some(false)
    );
}

#[test]
fn command_search_returns_only_short_relevant_matches() {
    let search = |query: &str| {
        search_commands(MetaCommandSearchArgs {
            query: Some(query.to_string()),
            tag: None,
            scope: None,
            mutates: None,
            policy: None,
            limit: Some(100),
        })
    };
    let commands = search("interaction cards answer open");
    assert!((1..=5).contains(&commands.len()), "{commands:?}");
    assert!(commands
        .iter()
        .any(|command| command["name"] == "agent answer"));
    assert!(commands.iter().all(|command| {
        command["search_score"]
            .as_i64()
            .is_some_and(|score| score > 5)
            && command.get("usage").is_none()
            && command.get("examples").is_none()
    }));
    assert!(search("xylophonenomatch").is_empty());
    let docs = command_docs(MetaCommandDocsArgs {
        command: "agent answer".into(),
    })
    .unwrap();
    assert!(docs["usage"].is_string());
}

#[test]
fn a_room_can_be_created_and_deleted_but_never_attached_switched_or_dropped_as_a_session() {
    for command in [
        "session attach room-2",
        "session use room-2",
        "session delete room-2",
    ] {
        let tokens = tokenize_command(command).unwrap();
        assert!(
            matches!(
                execution_policy(&tokens),
                MetaCommandExecutionPolicy::Denied { message } if message.contains("room create")
            ),
            "`{command}` stays denied and names the Room commands"
        );
    }
}

#[test]
fn withdrawing_a_reply_is_routed() {
    let tokens = tokenize_command("agent withdraw-reply 42").unwrap();
    assert!(matches!(
        execution_policy(&tokens),
        MetaCommandExecutionPolicy::Routed
    ));
    assert!(crate::runtime::room_tool_admission::command(&tokens).is_ok());
}

#[test]
fn agent_parent_help_describes_the_tree_change_and_continued_peer_control() {
    // Row 405 lets the owner's agents control each other, so a move changes the tree and never
    // promises that the old parent loses control.
    let docs = command_docs(MetaCommandDocsArgs {
        command: "agent parent".to_string(),
    })
    .expect("agent parent docs should exist");
    let text = docs["description"].as_str().unwrap().to_lowercase();
    assert!(text.contains("tree"), "{text}");
    assert!(text.contains("peers"), "{text}");
    for promise in ["no longer does", "no longer prompts", "loses control"] {
        assert!(!text.contains(promise), "{text}");
    }
}

#[test]
fn row275_agent_move_is_discoverable_routed_and_admitted() {
    for query in [
        "move-agent-to-kernel",
        "move_agent_to_remote",
        "move existing agent history rented machine",
        "return agent local",
    ] {
        let matches = search_commands(MetaCommandSearchArgs {
            query: Some(query.to_string()),
            tag: None,
            scope: None,
            mutates: None,
            policy: None,
            limit: Some(5),
        });
        assert!(
            matches
                .iter()
                .any(|item| item.get("name").and_then(serde_json::Value::as_str)
                    == Some("agent move")),
            "query `{query}` should discover `agent move`: {matches:?}"
        );
    }
    let docs = command_docs(MetaCommandDocsArgs {
        command: "agent move".to_string(),
    })
    .expect("agent move docs should exist");
    assert_eq!(
        docs.get("routed").and_then(serde_json::Value::as_bool),
        Some(true)
    );

    for cmd in [
        "agent move worker-1 --kernel boat-1",
        "agent move worker-1 --machine boat-1",
        "agent move worker-1 --local",
        "agent move worker-1 --local --abort-pending",
    ] {
        let tokens = tokenize_command(cmd).unwrap();
        assert!(matches!(
            execution_policy(&tokens),
            MetaCommandExecutionPolicy::Routed
        ));
        assert!(crate::runtime::room_tool_admission::command(&tokens).is_ok());
    }
}

#[test]
fn row603_agent_settings_set_is_discoverable_with_intents_and_cost_note() {
    for query in [
        "change a running agent's model",
        "set reasoning effort",
        "switch to another account/profile",
        "switch model for the next turn",
    ] {
        let matches = search_commands(MetaCommandSearchArgs {
            query: Some(query.to_string()),
            tag: None,
            scope: None,
            mutates: None,
            policy: None,
            limit: Some(5),
        });
        assert!(
            matches
                .iter()
                .any(|item| item.get("name").and_then(serde_json::Value::as_str)
                    == Some("agent settings set")),
            "query `{query}` should discover `agent settings set`: {matches:?}"
        );
    }
    let docs = command_docs(MetaCommandDocsArgs {
        command: "agent settings set".to_string(),
    })
    .expect("agent settings set docs should exist");
    let description = docs
        .get("description")
        .and_then(serde_json::Value::as_str)
        .expect("description");
    assert!(
        description.contains("cold prompt cache"),
        "expected cold-cache cost note in description: {description}"
    );
    assert!(
        description.contains("at_step_boundary") && description.contains("at_turn_end"),
        "expected apply timings in description: {description}"
    );
    assert!(
        description.contains("agent above it, or the owner"),
        "expected authority guidance in description: {description}"
    );
}

#[test]
fn search_commands_returns_only_exact_match_for_exact_name_or_alias() {
    let search = |query: &str, mutates: Option<bool>| {
        search_commands(MetaCommandSearchArgs {
            query: Some(query.to_string()),
            tag: None,
            scope: None,
            mutates,
            policy: None,
            limit: Some(5),
        })
    };

    for (query, expected) in [
        ("agent ls", "agent list"),
        ("  AGENT   LS  ", "agent list"),
        ("agent list", "agent list"),
        ("agent destroy", "agent delete"),
        ("agent name", "agent alias"),
        ("move-agent-to-kernel", "agent move"),
        ("mcp revoke", "mcp revoke"),
        ("workflow start", "workflow run"),
        ("prompt", "prompt"),
        ("context", "session overview"),
    ] {
        let matches = search(query, None);
        let names = matches
            .iter()
            .filter_map(|item| item.get("name").and_then(serde_json::Value::as_str))
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            vec![expected],
            "exact query `{query}` should return only `{expected}`, got: {matches:?}"
        );
        assert!(matches[0]
            .get("search_score")
            .and_then(serde_json::Value::as_i64)
            .is_some());
    }

    // Filters still apply before exact matching.
    let mutating_agent_ls = search("agent ls", Some(true));
    assert!(
        mutating_agent_ls
            .iter()
            .all(|item| item.get("name").and_then(serde_json::Value::as_str) != Some("agent list")),
        "mutates=true must not return non-mutating `agent list`: {mutating_agent_ls:?}"
    );

    // Single-word family prefixes keep multi-command discovery instead of collapsing to `<family> list`.
    for family in ["workflow", "mcp"] {
        let matches = search(family, None);
        assert!(
            matches.len() > 1,
            "family query `{family}` should keep discovering subcommands: {matches:?}"
        );
    }
}

#[test]
fn row262_agent_status_is_routed_admitted_and_documented() {
    let tokens = tokenize_command("agent status worker-1").unwrap();
    assert_eq!(
        execution_policy(&tokens),
        MetaCommandExecutionPolicy::Routed
    );
    assert!(crate::runtime::room_tool_admission::command(&tokens).is_ok());
    let docs = command_docs(MetaCommandDocsArgs {
        command: "agent status".to_string(),
    })
    .expect("agent status docs should exist");
    assert_eq!(
        docs.get("routed").and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        docs.get("mutates").and_then(serde_json::Value::as_bool),
        Some(false)
    );
}

#[test]
fn row1477_goal_commands_are_routed_admitted_and_documented() {
    for (line, doc_name, mutates) in [
        ("goal status worker-1", "goal status", false),
        ("goal resume worker-1", "goal resume", true),
        ("goal edit worker-1 Finish verification", "goal edit", true),
        ("goal cancel worker-1", "goal cancel", true),
        ("goal pause worker-1", "goal pause", true),
        ("goal interval worker-1 15", "goal interval", true),
    ] {
        let tokens = tokenize_command(line).unwrap();
        assert_eq!(
            execution_policy(&tokens),
            MetaCommandExecutionPolicy::Routed,
            "`{line}` should be routed"
        );
        assert!(
            crate::runtime::room_tool_admission::command(&tokens).is_ok(),
            "`{line}` should be admitted for room agents"
        );
        let docs = command_docs(MetaCommandDocsArgs {
            command: doc_name.to_string(),
        })
        .unwrap_or_else(|| panic!("missing docs for `{doc_name}`"));
        assert_eq!(
            docs.get("routed").and_then(serde_json::Value::as_bool),
            Some(true)
        );
        assert_eq!(
            docs.get("mutates").and_then(serde_json::Value::as_bool),
            Some(mutates)
        );
    }
}

/// Row 1247: an agent finds the Notification Center actions in the `notifications` command's docs;
/// no tool lists them.
#[test]
fn notifications_docs_name_the_notification_center_actions() {
    let docs = command_docs(MetaCommandDocsArgs {
        command: "notifications".to_string(),
    })
    .expect("notifications docs should exist");
    let text = docs.to_string();
    for action in ["list_inbox", "show", "act", "clear_group"] {
        assert!(text.contains(action), "{action}: {text}");
    }
}

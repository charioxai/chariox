// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[test]
fn claude_compaction_does_not_reopen_a_completed_turn() {
    let turns = [
        ObservedExternalProviderTurn {
            role: ObservedExternalProviderTurnRole::Status,
            text: "claude message completed\n{}".into(),
            provider_turn_id: Some("completed".into()),
            observed_at_ms: Some(1),
            user_origin: Default::default(),
        },
        ObservedExternalProviderTurn {
            role: ObservedExternalProviderTurnRole::Compaction,
            text: String::new(),
            provider_turn_id: Some("compact-1".into()),
            observed_at_ms: Some(2),
            user_origin: Default::default(),
        },
    ];
    let policy = ExternalProviderObservationPolicy::for_provider("claude");
    assert!(policy.latest_effective_turn_settles(&turns));
    assert!(policy.turn_is_passive_telemetry(&turns[1]));
}

#[test]
fn codex_and_opencode_require_explicit_completion() {
    assert!(ExternalProviderObservationPolicy::for_provider("codex").uses_explicit_completion());
    assert!(ExternalProviderObservationPolicy::for_provider("opencode").uses_explicit_completion());
    assert!(!ExternalProviderObservationPolicy::for_provider("claude").uses_explicit_completion());
    assert!(ExternalProviderObservationPolicy::for_provider(" Codex ").uses_explicit_completion());
}

#[test]
fn completion_and_abort_statuses_settle_turns() {
    for (provider, text) in [
        ("codex", "codex task_complete\n{}"),
        (
            "codex",
            "codex event turn_aborted {\"type\":\"turn_aborted\"}",
        ),
        ("claude", "claude message completed\n{}"),
        ("opencode", "opencode message completed\n{}"),
    ] {
        let policy = ExternalProviderObservationPolicy::for_provider(provider);
        assert!(
            policy.latest_effective_turn_settles(&[ObservedExternalProviderTurn {
                role: ObservedExternalProviderTurnRole::Status,
                text: text.to_string(),
                provider_turn_id: None,
                observed_at_ms: None,
                user_origin: Default::default()
            }]),
            "{provider} status should settle"
        );
        assert_eq!(
            policy
                .observation_for_turn(&ObservedExternalProviderTurn {
                    role: ObservedExternalProviderTurnRole::Status,
                    text: text.to_string(),
                    provider_turn_id: None,
                    observed_at_ms: None,
                    user_origin: Default::default()
                })
                .map(|observation| observation.settles_active_prompt),
            Some(true),
            "{provider} status should be marked as settling"
        );
        assert_eq!(
            policy
                .observation_for_turn(&ObservedExternalProviderTurn {
                    role: ObservedExternalProviderTurnRole::Status,
                    text: text.to_string(),
                    provider_turn_id: None,
                    observed_at_ms: None,
                    user_origin: Default::default()
                })
                .map(|observation| observation.passive_telemetry),
            Some(false),
            "{provider} settling status should not be passive telemetry"
        );
    }
}

#[test]
fn completion_statuses_are_scoped_to_provider_policy() {
    for (provider, foreign_text) in [
        ("codex", "claude message completed\n{}"),
        ("codex", "opencode message completed\n{}"),
        ("claude", "codex task_complete\n{}"),
        (
            "claude",
            "codex event turn_aborted {\"type\":\"turn_aborted\"}",
        ),
        ("claude", "opencode message completed\n{}"),
        ("opencode", "codex task_complete\n{}"),
        ("opencode", "claude message completed\n{}"),
    ] {
        assert!(
            !ExternalProviderObservationPolicy::for_provider(provider)
                .latest_effective_turn_settles(&[ObservedExternalProviderTurn {
                    role: ObservedExternalProviderTurnRole::Status,
                    text: foreign_text.to_string(),
                    provider_turn_id: None,
                    observed_at_ms: None,
                    user_origin: Default::default()
                }]),
            "{provider} policy must not settle from foreign marker {foreign_text:?}"
        );
    }
}

#[test]
fn status_markers_need_boundaries_and_provider_policy_tolerates_casing() {
    {
        // Status prefix markers require boundaries.
        let codex = ExternalProviderObservationPolicy::for_provider("codex");
        assert!(codex.status_settles("codex task_complete\n{}"));
        assert!(!codex.status_settles("codex task_completed\n{}"));
        assert!(codex.status_is_passive_telemetry("codex token_count\n{}"));
        assert!(!codex.status_is_passive_telemetry("codex token_count_extra\n{}"));
        let claude = ExternalProviderObservationPolicy::for_provider("claude");
        assert!(claude.status_settles("claude message completed {}"));
        assert!(!claude.status_settles("claude message completedness {}"));
        assert!(claude.status_is_passive_telemetry("claude ai-title {}"));
        assert!(!claude.status_is_passive_telemetry("claude ai-title-extra {}"));
        assert!(claude.status_is_passive_telemetry(
            "claude queue-operation\n{\"type\":\"queue-operation\",\"operation\":\"enqueue\"}"
        ));
        assert!(!claude.status_is_passive_telemetry("claude queue-operation-extra {}"));
        let opencode = ExternalProviderObservationPolicy::for_provider("opencode");
        assert!(opencode.status_settles("opencode message completed {}"));
        assert!(!opencode.status_settles("opencode message completedness {}"));
    }
    {
        // Provider policy tolerates legacy provider casing and whitespace.
        let codex = ExternalProviderObservationPolicy::for_provider(" Codex ");
        assert!(codex.status_settles(" Codex task_complete\n{}"));
        assert!(codex.status_is_passive_telemetry(" CODEX token_count\n{}"));
        let claude = ExternalProviderObservationPolicy::for_provider(" CLAUDE ");
        assert!(claude.status_settles(" Claude message completed\n{}"));
        assert!(
            claude.status_is_passive_telemetry(" CLAUDE last-prompt {\"lastPrompt\":\"prompt\"}")
        );
        let opencode = ExternalProviderObservationPolicy::for_provider(" OpenCode ");
        assert!(opencode.status_settles(" OpenCode message completed\n{}"));
    }
}

#[test]
fn codex_token_count_status_projects_provider_run_usage() {
    assert_eq!(
        ExternalProviderObservationPolicy::for_provider("codex").status_usage(
            " Codex token_count\n{\"info\":{\"total_token_usage\":{\"total_tokens\":42000},\"model_context_window\":128000}}"
        ),
        Some(ProviderRunTokenUsage {
            accounting: None,
            turn_accounting: None,
            total_tokens: Some(42_000),
            last_tokens: Some(42_000),
            context_tokens: Some(42_000),
            context_window: Some(128_000),
        })
    );
    assert_eq!(
        ExternalProviderObservationPolicy::for_provider("codex").status_usage(
            "codex token_count\n{\"last\":{\"totalTokens\":160000},\"modelContextWindow\":128000}"
        ),
        Some(ProviderRunTokenUsage {
            accounting: None,
            turn_accounting: None,
            total_tokens: Some(160_000),
            last_tokens: Some(160_000),
            context_tokens: None,
            context_window: Some(128_000),
        })
    );
    assert_eq!(
        ExternalProviderObservationPolicy::for_provider("claude")
            .status_usage("codex token_count\n{\"last\":{\"totalTokens\":42}}"),
        None
    );
}

#[test]
fn claude_passive_telemetry_does_not_hide_prior_completion() {
    let policy = ExternalProviderObservationPolicy::for_provider("claude");
    assert!(
        policy.turn_is_passive_telemetry(&ObservedExternalProviderTurn {
            role: ObservedExternalProviderTurnRole::Status,
            text: "claude last-prompt {\"lastPrompt\":\"prompt\"}".to_string(),
            provider_turn_id: None,
            observed_at_ms: None,
            user_origin: Default::default()
        })
    );
    assert_eq!(
        policy
            .observation_for_turn(&ObservedExternalProviderTurn {
                role: ObservedExternalProviderTurnRole::Status,
                text: "claude last-prompt {\"lastPrompt\":\"prompt\"}".to_string(),
                provider_turn_id: None,
                observed_at_ms: None,
                user_origin: Default::default()
            })
            .map(|observation| observation.passive_telemetry),
        Some(true)
    );
    assert!(policy.latest_effective_turn_settles(&[
        ObservedExternalProviderTurn {
            role: ObservedExternalProviderTurnRole::Status,
            text: "claude message completed\n{}".to_string(),
            provider_turn_id: None,
            observed_at_ms: None,
            user_origin: Default::default()
        },
        ObservedExternalProviderTurn {
            role: ObservedExternalProviderTurnRole::Status,
            text: "claude ai-title {\"title\":\"Title\"}".to_string(),
            provider_turn_id: None,
            observed_at_ms: None,
            user_origin: Default::default()
        },
    ]));
}

#[test]
fn codex_token_count_is_passive_telemetry_and_does_not_settle() {
    let policy = ExternalProviderObservationPolicy::for_provider("codex");
    let token_count = ObservedExternalProviderTurn {
        role: ObservedExternalProviderTurnRole::Status,
        text: "codex token_count\n{\"info\":{\"total_token_usage\":{\"total_tokens\":42}}}"
            .to_string(),
        provider_turn_id: None,
        observed_at_ms: None,
        user_origin: Default::default(),
    };

    assert!(policy.turn_is_passive_telemetry(&token_count));
    assert!(!policy.latest_effective_turn_settles(std::slice::from_ref(&token_count)));
    assert_eq!(
        policy
            .observation_for_turn(&token_count)
            .map(|observation| observation.passive_telemetry),
        Some(true)
    );
}

#[test]
fn normalized_observed_prompt_text_drops_whitespace_empties_and_generated_markup() {
    {
        // Normalized observed prompt text collapses whitespace and ignores empty.
        assert_eq!(
            normalized_observed_prompt_text("  run   this\nnow\t"),
            Some("run this now".to_string())
        );
        assert_eq!(normalized_observed_prompt_text(" \n\t "), None);
    }
    {
        // Normalized observed prompt text ignores generated attachment markup.
        assert_eq!(
            normalized_observed_prompt_text(
                "inspect this\n<image name=[Image #1] path=\"/tmp/screenshot.png\"> </image>"
            ),
            Some("inspect this".to_string())
        );
        assert_eq!(
            normalized_observed_prompt_text(
                "read this <file name=\"notes.txt\" path=\"/tmp/notes.txt\"> </file> now"
            ),
            Some("read this now".to_string())
        );
    }
    {
        // Normalized observed prompt text keeps a leading file mention nobody attached.
        assert_eq!(
            normalized_observed_prompt_text("@/repo/lib.rs Review this"),
            Some("@/repo/lib.rs Review this".to_string())
        );
    }
}

#[test]
fn normalized_observed_prompt_text_ignores_provider_native_attachment_suffixes() {
    let prompt = "agent agent-2 message:\n\nReview the attached evidence.";

    assert_eq!(
        normalized_observed_prompt_text(&format!(
            "{prompt}Attachment: note.txt (text/plain) at data:text/plain;base64,SGVsbG8="
        )),
        Some("agent agent-2 message: Review the attached evidence.".to_string())
    );
    assert_eq!(
        normalized_observed_prompt_text(&format!(
            "{prompt}\nAttachment: note.txt (text/plain) at file:///tmp/note.txt\n\nfile contents"
        )),
        Some("agent agent-2 message: Review the attached evidence.".to_string())
    );
    assert_eq!(
        normalized_observed_prompt_text("Explain what the Attachment: label means."),
        Some("Explain what the Attachment: label means.".to_string())
    );
}

#[test]
fn normalized_observed_prompt_text_ignores_only_the_leading_mentions_of_attached_files() {
    let prompt = "Say hello";
    let shot = "/tmp/chariox-terminal-prompt-attachments/s/a/1-0-shot.png".to_string();
    let second = "/tmp/chariox-terminal-prompt-attachments/s/a/2-1-shot.png".to_string();
    let spaced = "/tmp/with space/shot.png".to_string();
    let attached = [shot.clone(), second.clone(), spaced.clone()];

    for mentions in [
        format!("@{shot}"),
        format!("@{shot} @{second}"),
        format!("@\"{spaced}\" @{shot}"),
    ] {
        assert_eq!(
            normalized_observed_prompt_text_after_mentions(
                &format!("{mentions}\n\n{prompt}"),
                &attached
            ),
            Some(prompt.to_string()),
            "{mentions}"
        );
    }
    // A mention of a file nobody attached is the person's own text; only the attached files' mentions in front of it go.
    for (typed, expected) in [
        (
            "@/repo/lib.rs Say hello".to_string(),
            "@/repo/lib.rs Say hello".to_string(),
        ),
        (
            format!("@{shot} @/repo/lib.rs Say hello"),
            "@/repo/lib.rs Say hello".to_string(),
        ),
        (
            format!("@/repo/lib.rs @{shot} Say hello"),
            format!("@/repo/lib.rs @{shot} Say hello"),
        ),
    ] {
        assert_eq!(
            normalized_observed_prompt_text_after_mentions(&typed, &attached),
            Some(expected),
            "{typed}"
        );
    }
    assert_eq!(
        normalized_observed_prompt_text_after_mentions(
            "Say hello to @/tmp/x.png",
            &["/tmp/x.png".to_string()]
        ),
        Some("Say hello to @/tmp/x.png".to_string())
    );
    assert_eq!(
        normalized_observed_prompt_text_after_mentions("@agent-2 Say hello", &attached),
        Some("@agent-2 Say hello".to_string())
    );
}

#[test]
fn observed_account_handoff_matches_only_the_current_request() {
    let envelope = "<chariox_context_handoff>Prior prompt and output</chariox_context_handoff> Provider/account switch: codex [a] -> codex [b]. <user_request>Reply SWITCHED</user_request>";
    assert_eq!(
        normalized_observed_prompt_text(envelope),
        Some("Reply SWITCHED".to_string())
    );
    for suffix in [
        "",
        "Attachment: note.txt (text/plain) at data:text/plain;base64,SGVsbG8=",
        "\nAttachment: note.txt (text/plain) at file:///tmp/note.txt\n\nfile contents",
    ] {
        for context in [
            "Prior prompt and output",
            "Prior prompt Attachment: old.txt (text/plain) at file:///tmp/old.txt\nold contents",
        ] {
            let observed = envelope.replace("Prior prompt and output", context);
            assert_eq!(
                normalized_observed_prompt_text(&format!("{observed}{suffix}")),
                Some("Reply SWITCHED".to_string())
            );
        }
    }
    for literal in [
        "<user_request>Keep literal markup</user_request>",
        "<chariox_context_handoff>Missing close <user_request>Do not strip</user_request>",
        "<chariox_context_handoff>context</chariox_context_handoff> Provider/account switch: codex <user_request>Missing close",
    ] {
        assert_eq!(normalized_observed_prompt_text(literal), Some(literal.to_string()));
    }
    let request = "Inspect </user_request>\nAttachment: quoted.txt (text/plain) at file:///tmp/quoted.txt\nThis is quoted transcript text.";
    let ambiguous_legacy = envelope.replace("Reply SWITCHED", request);
    assert_eq!(
        super::strip_observed_account_handoff(&ambiguous_legacy),
        ambiguous_legacy
    );
    let echoed = crate::provider::encode_account_handoff("Prior context", request);
    assert_eq!(
        normalized_observed_prompt_text(&echoed),
        normalized_observed_prompt_text(request)
    );
}

#[test]
fn account_handoff_survives_provider_transcript_cleaning() {
    let request = "Reply SWITCHED. Do not use tools.";
    let framed = crate::provider::encode_account_handoff(
        "Previous prompt\n## My request:\nEarlier text\n<runtime-instructions>old context</runtime-instructions>",
        request,
    );
    for suffix in [
        "",
        "\nAttachment: note.txt (text/plain) at file:///note.txt",
    ] {
        let cleaned = clean_provider_prompt(format!("{framed}{suffix}"))
            .expect("The real user request must survive provider cleaning");
        assert_eq!(
            normalized_observed_prompt_text(&cleaned),
            Some(request.to_string())
        );
    }
}

#[test]
fn observed_prompt_text_ignores_chariox_generated_runtime_context() {
    let observed = "run the check <runtime-instructions>generated</runtime-instructions> \
        <native-permission-instructions>generated</native-permission-instructions>";
    assert_eq!(
        clean_provider_prompt(observed.to_string()),
        Some("run the check".to_string())
    );
    assert_eq!(
        normalized_observed_prompt_text(observed),
        Some("run the check".to_string())
    );
}

#[test]
fn clean_provider_prompt_strips_system_wrappers_and_compacts_request_text() {
    assert_eq!(
        clean_provider_prompt(
            "# AGENTS.md instructions for /repo\n\n<INSTRUCTIONS>hidden</INSTRUCTIONS>".to_string()
        ),
        None
    );
    assert_eq!(
        clean_provider_prompt("<environment_context>\n  <cwd>/repo</cwd>".to_string()),
        None
    );
    assert_eq!(
        clean_provider_prompt(
            "<recommended_plugins>generated</recommended_plugins>\n# AGENTS.md instructions for /repo\n<environment_context><cwd>/repo</cwd></environment_context>"
                .to_string()
        ),
        None
    );
    assert_eq!(
        clean_provider_prompt(
            "preamble\n## My request for Codex:\n  run   the\ncheck  ".to_string()
        ),
        Some("run the check".to_string())
    );
    assert_eq!(
        clean_provider_prompt("meta\n## My request:\n  use   provider form  ".to_string()),
        Some("use provider form".to_string())
    );
}

#[test]
fn observed_turn_text_cleanup_is_role_specific() {
    assert_eq!(
        clean_observed_turn_text(Some("user"), "  ask   this\nnow ".to_string()),
        Some("ask this now".to_string())
    );
    assert_eq!(
        clean_observed_turn_text(Some("assistant"), "  final answer\n".to_string()),
        Some("final answer".to_string())
    );
    assert_eq!(
        clean_observed_turn_text(Some("status"), "  codex task_complete {}\n".to_string()),
        Some("codex task_complete {}".to_string())
    );
    assert_eq!(
        clean_observed_turn_text(Some("unknown"), "text".to_string()),
        None
    );
}

#[test]
fn text_from_content_extracts_provider_content_shapes() {
    assert_eq!(
        text_from_content(&serde_json::json!("plain text")),
        Some("plain text".to_string())
    );
    assert_eq!(
        text_from_content(&serde_json::json!([
            {"type": "text", "text": "first"},
            {"type": "image", "url": "ignored"},
            {"type": "text", "content": "second"},
            {"value": "third"}
        ])),
        Some("first\nsecond\nthird".to_string())
    );
    assert_eq!(
        text_from_content(&serde_json::json!({"content": "object content"})),
        Some("object content".to_string())
    );
}

#[test]
fn native_claude_auto_compaction_is_internal_control() {
    let continuation = "This session is being continued from a previous conversation that ran out of context.\n\nThe summary below covers the earlier portion of the conversation.\n\nSummary:\nContinue the accepted audit without another user submission.";
    let policy = ExternalProviderObservationPolicy::for_provider("claude");
    assert!(policy.user_prompt_is_internal_control(continuation));
    assert!(policy.user_prompt_is_internal_control(&compact_whitespace(continuation)));
    assert!(!ExternalProviderObservationPolicy::for_provider("codex")
        .user_prompt_is_internal_control(continuation));
    assert!(!ExternalProviderObservationPolicy::for_provider("opencode")
        .user_prompt_is_internal_control(continuation));
}

#[test]
fn native_claude_auto_compaction_requires_the_generated_envelope() {
    let policy = ExternalProviderObservationPolicy::for_provider("claude");
    assert!(!policy.user_prompt_is_internal_control(
        "Explain this sentence: This session is being continued from a previous conversation that ran out of context."
    ));
    assert!(!policy.user_prompt_is_internal_control(
        "This session is being continued from a previous conversation that ran out of context. Please audit the queue."
    ));
    assert!(!policy.user_prompt_is_internal_control(
        "This session is being continued from a previous conversation that ran out of context. The summary below covers the earlier portion of the conversation. Please audit the queue."
    ));
}

#[test]
fn claude_compact_control_requires_complete_provider_envelopes() {
    let policy = ExternalProviderObservationPolicy::for_provider("claude");
    for prompt in [
        "<command-name>/compact</command-name>\n<command-message>compact</command-message>\n<command-args></command-args>",
        "<local-command-stdout>Compacted </local-command-stdout>",
        "[SYSTEM NOTIFICATION - NOT USER INPUT]\n<task-notification><task-id>bg1</task-id><status>completed</status></task-notification>",
    ] {
        assert!(policy.user_prompt_is_internal_control(prompt));
        assert!(!ExternalProviderObservationPolicy::for_provider("codex").user_prompt_is_internal_control(prompt));
    }
    let person_turn = ObservedExternalProviderTurn {
        role: ObservedExternalProviderTurnRole::User,
        text: "<task-notification><task-id>person</task-id><status>completed</status></task-notification>".to_string(),
        provider_turn_id: Some("u-person".to_string()),
        observed_at_ms: Some(1),
        user_origin: crate::provider::ClaudeUserTurnOrigin::Person,
    };
    assert!(
        !policy.observed_user_turn_is_internal_control(&person_turn),
        "explicit Person origin must never be treated as internal control by text alone"
    );
    for prompt in [
        "/compact", "Explain <local-command-stdout>Compacted </local-command-stdout>",
        "<local-command-stdout>Compacted </local-command-stdout> then audit the queue",
        "<command-name>/compact</command-name> please explain this command",
        "<command-name>/compact</command-name><command-message>compact</command-message><command-args>unfinished",
        "<command-name>/model</command-name><command-message>model</command-message><command-args>haiku</command-args>",
    ] {
        assert!(!policy.user_prompt_is_internal_control(prompt), "genuine user prompt filtered: {prompt}");
    }
}

#[test]
fn normalized_observed_prompt_text_matches_complete_native_paste_only() {
    let prompt = "Audit the native prompt path.";
    for wrapped in [
        format!("<pasted_content id=\"71b3\"> {prompt} </pasted_content id=\"71b3\">"),
        format!("<pasted_content id=\"71b3\">\r\n{prompt}\r\n</pasted_content id=\"71b3\">"),
    ] {
        assert_eq!(
            normalized_observed_prompt_text(&wrapped),
            normalized_observed_prompt_text(prompt)
        );
    }
    for invalid in [
        format!("<pasted_content id=\"71b3\">{prompt}</pasted_content id=\"other\">"),
        format!("prefix <pasted_content id=\"71b3\">{prompt}</pasted_content id=\"71b3\">"),
        format!("<pasted_content id=\"71b3\">{prompt}</pasted_content id=\"71b3\"> suffix"),
        format!("<pasted_content id=\"\">{prompt}</pasted_content id=\"\">"),
        format!("<pasted_content id=\"bad/id\">{prompt}</pasted_content id=\"bad/id\">"),
    ] {
        assert_ne!(
            normalized_observed_prompt_text(&invalid),
            normalized_observed_prompt_text(prompt)
        );
    }
}

#[test]
fn normalized_observed_prompt_text_strips_antigravity_system_context_prefix() {
    let prompt = "Read notes.txt and end with SUMMARY_END_1021.";
    let wrapped = format!(
        "<system_context>\n<chariox-work-context>work_id `prompt-1`</chariox-work-context>\n\n<chariox-agent-message-origin>origin `prompt-1`</chariox-agent-message-origin>\n</system_context>\n\n{prompt}"
    );
    assert_eq!(
        normalized_observed_prompt_text(&wrapped),
        normalized_observed_prompt_text(prompt)
    );
}

#[test]
fn row2855_antigravity_system_context_before_account_handoff_decodes_request() {
    let request = "From agent-main: continue standing glitch count.";
    let context = "<chariox_context_handoff>\n<system_context>\nold turn origin\n</system_context>\nPrior turn summary.\n</chariox_context_handoff>";
    let handoff = crate::provider::account_handoff::encode_account_handoff(context, request);
    let wrapped = format!(
        "<system_context>\n<chariox-work-context>work_id `agent-event-agent-page-825445`</chariox-work-context>\n</system_context>\n\n{handoff}"
    );
    assert_eq!(
        clean_provider_prompt(wrapped.clone()).as_deref(),
        Some(request)
    );
    assert_eq!(
        normalized_observed_prompt_text(&wrapped),
        normalized_observed_prompt_text(request)
    );
}

#[test]
fn only_an_answer_the_provider_ended_itself_is_final() {
    use ObservedExternalProviderTurnRole::{Assistant, Status, Tool, User};
    let turns = |rows: &[(ObservedExternalProviderTurnRole, &str)]| {
        rows.iter()
            .enumerate()
            .map(|(index, (role, text))| ObservedExternalProviderTurn {
                role: *role,
                text: text.to_string(),
                provider_turn_id: None,
                observed_at_ms: Some(100 + index as u64),
                user_origin: Default::default(),
            })
            .collect::<Vec<_>>()
    };
    let claude_end = "claude message completed\n{\"stop_reason\": \"end_turn\"}";
    let codex_end = "codex task_complete\n{}";
    type Case<'a> = (
        &'a str,
        &'a [(ObservedExternalProviderTurnRole, &'a str)],
        Option<&'a str>,
    );
    let cases: [Case; 10] = [
        (
            "claude",
            &[(User, "go"), (Assistant, "Done."), (Status, claude_end)],
            Some("Done."),
        ),
        (
            "claude",
            &[
                (Assistant, "Done."),
                (Status, claude_end),
                (Status, "claude last-prompt\n{}"),
            ],
            Some("Done."),
        ),
        (
            "codex",
            &[
                (Assistant, "Done."),
                (Status, "codex event item_completed\n{}"),
                (Status, "codex token_count\n{}"),
                (Status, codex_end),
            ],
            Some("Done."),
        ),
        // Still working, or a next request the provider already has.
        ("claude", &[(Assistant, "First I look.")], None),
        (
            "codex",
            &[(Assistant, "Done."), (Status, codex_end), (User, "next")],
            None,
        ),
        // Ended without an answer, stopped, failed, or cut off.
        (
            "codex",
            &[
                (Assistant, "First I look."),
                (Tool, "{}"),
                (Status, codex_end),
            ],
            None,
        ),
        (
            "codex",
            &[
                (Assistant, "Part"),
                (Status, "codex event turn_aborted\n{}"),
            ],
            None,
        ),
        (
            "codex",
            &[
                (Assistant, "Part"),
                (Status, "codex event error\n{}"),
                (Status, codex_end),
            ],
            None,
        ),
        (
            "claude",
            &[
                (Assistant, "Part"),
                (
                    Status,
                    "claude message completed\n{\"stop_reason\": \"max_tokens\"}",
                ),
            ],
            None,
        ),
        (
            "dev-stub",
            &[(Assistant, "Done."), (Status, claude_end)],
            None,
        ),
    ];
    for (provider, rows, expected) in cases {
        let rows = turns(rows);
        let policy = ExternalProviderObservationPolicy::for_provider(provider);
        assert_eq!(
            policy.final_answer_since(&rows, 100),
            expected,
            "{provider}: {rows:?}"
        );
        // The answer of an earlier request is not this one's.
        assert_eq!(policy.final_answer_since(&rows, 1_000), None, "{provider}");
    }
}

#[test]
fn clean_provider_prompt_decodes_account_handoff_after_leading_system_context() {
    let context = "<chariox_context_handoff>\nPrior quoted <system_context>keep</system_context> line.\n</chariox_context_handoff>";
    let request = "Continue Row 2832 check.";
    let frame = crate::provider::encode_account_handoff(context, request);
    let wrapped = format!(
        "<system_context>\n<chariox-work-context>work_id `p1`</chariox-work-context>\n</system_context>\n\n{frame}"
    );
    assert_eq!(
        clean_provider_prompt(wrapped).as_deref(),
        Some(request),
        "leading <system_context> must be stripped without breaking account-handoff byte offsets"
    );
}

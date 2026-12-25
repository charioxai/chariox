// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

fn call(name: Option<&str>, number: Option<&str>) -> CallSnapshot {
    serde_json::from_value(serde_json::json!({
        "call_id": "call-1", "direction": "incoming", "number": number, "contact_name": name,
        "state": { "phase": "ended", "reason": "remote_ended" },
        "handler": { "kind": "agent", "session_id": "s", "agent_id": "a", "instruction": "" },
        "audio": { "muted": false, "speaker": false },
        "started_at_ms": 1_797_260_000_000_u64, "answered_at_ms": 1_797_260_002_000_u64,
        "ended_at_ms": 1_797_260_062_000_u64,
        "audit": {
            "voice_mode": "cascade", "voice_services": [], "disclosure_played": true, "tools_used": [],
            "audio_kept": false
        },
    }))
    .unwrap()
}

fn line(seq: u64, speaker: CallTranscriptSpeaker, text: &str) -> CallTranscriptLine {
    CallTranscriptLine {
        seq,
        at_ms: 1_797_260_003_000 + seq,
        speaker,
        text: text.into(),
        is_final: true,
    }
}

#[test]
fn row_1802_a_call_is_found_by_name_or_by_a_number_in_any_form() {
    let mia = call(Some("Mía Berg-Olsen"), Some("+1 (202) 555-0123"));
    for who in [
        "mia",
        "Mia Berg",
        "BERG",
        "olsen",
        "2025550123",
        "+1 202 555 0123",
    ] {
        assert!(is_with(&mia, who), "{who}");
    }
    for who in ["Mia Kohl", "ia", "2025550124", "-", "0123"] {
        assert!(!is_with(&mia, who), "{who}");
    }
    let withheld = call(None, None);
    assert!(!is_with(&withheld, "Mia") && !is_with(&withheld, "2025550123"));
    assert_eq!(other_side(&withheld), "a withheld number");
}

#[test]
fn row_1802_a_day_is_written_out_or_today_or_yesterday() {
    let today = chrono::NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
    for (day, expected) in [
        ("today", "2027-01-01"),
        ("Yesterday", "2026-12-31"),
        ("2026-12-23", "2026-12-23"),
    ] {
        assert_eq!(day_of(day, today).unwrap().to_string(), expected);
    }
    assert!(day_of("last week", today).is_err());
}

#[test]
fn row_1802_the_answer_says_who_said_what_and_says_so_when_no_text_was_kept() {
    let mut mia = call(Some("Mia Berg"), Some("+12025550123"));
    let empty = answer(&mia, &[line(1, CallTranscriptSpeaker::Caller, " ")], 0);
    assert_eq!(empty["note"], NO_TEXT);
    assert_eq!(empty["call"]["with"], "Mia Berg");
    assert_eq!(empty["call"]["length_seconds"], 60);
    assert!(empty.get("said").is_none() && !holds_words(&mia, &[]));
    let mut locked = mia.clone();
    locked.text_locked = Some(CallTextLock::Vault);
    let locked = answer(&locked, &[], 0);
    assert_eq!(locked["note"], VAULT_CLOSED);
    assert_eq!(locked["call"]["with"], "Mia Berg");

    mia.audit.summary = Some("She comes on Friday.".into());
    let lines = [
        line(1, CallTranscriptSpeaker::Agent, "Hello."),
        line(2, CallTranscriptSpeaker::Caller, "I come on Friday."),
        line(3, CallTranscriptSpeaker::PersonInstruction, "Ask when."),
    ];
    let read = answer(&mia, &lines, 0);
    assert_eq!(read["summary"], "She comes on Friday.");
    let said = |index: usize| {
        (
            read["said"][index]["who"].as_str().unwrap(),
            read["said"][index]["text"].as_str().unwrap(),
        )
    };
    assert_eq!(said(0), ("the call agent", "Hello."));
    assert_eq!(said(1), ("Mia Berg", "I come on Friday."));
    assert_eq!(said(2), ("the person, to the call agent only", "Ask when."));
    assert!(read.get("more_after_line").is_none());
}

#[test]
fn row_1802_a_long_call_comes_in_parts_without_losing_or_repeating_a_line() {
    let mia = call(Some("Mia Berg"), None);
    let long = "w".repeat(MAX_TEXT_CHARS / 3);
    let mut lines: Vec<_> = (1..=7)
        .map(|seq| line(seq, CallTranscriptSpeaker::Caller, &long))
        .collect();
    // One line longer than an answer still comes, alone.
    lines.push(line(
        8,
        CallTranscriptSpeaker::Caller,
        &"w".repeat(MAX_TEXT_CHARS + 1),
    ));
    let (mut after, mut parts) = (0, Vec::new());
    loop {
        let part = answer(&mia, &lines, after);
        parts.push(part["said"].as_array().unwrap().len());
        match part["more_after_line"].as_u64() {
            Some(next) => after = next,
            None => break,
        }
    }
    assert_eq!(parts, [3, 3, 1, 1]);
}

#[test]
fn row_1802_only_an_answer_with_words_leaves_a_row_also_from_a_newer_phone() {
    let answer = |lines: serde_json::Value, summary: serde_json::Value| {
        serde_json::json!({
            "event": "call", "next_seq": 1, "something_new": true, "lines": lines,
            "call": {
                "call_id": "call-1", "contact_name": null, "number": "+12025550123",
                "started_at_ms": 5, "audit": { "summary": summary }, "something_new": true
            }
        })
    };
    let words = serde_json::json!([{ "text": "Hello" }]);
    let row = ReadCall {
        call_id: "call-1".into(),
        with: "+12025550123".into(),
        started_at_ms: 5,
        kernel_id: None,
    };
    let none = serde_json::Value::Null;
    assert_eq!(
        calls_read(&answer(words.clone(), none.clone())),
        std::slice::from_ref(&row)
    );
    assert_eq!(
        calls_read(&answer(serde_json::json!([]), "Friday".into())),
        std::slice::from_ref(&row)
    );
    assert!(calls_read(&answer(serde_json::json!([]), none.clone())).is_empty());
    let open = answer(words, none);
    let status = serde_json::json!({ "event": "status", "status": { "open_calls": [open] } });
    assert_eq!(calls_read(&status), [row]);
    let history = serde_json::json!({ "event": "history", "calls": [{ "call_id": "call-1" }] });
    assert!(calls_read(&history).is_empty());
}

/// The words of a call go to the agent, not into the Room's history, whichever tool brought them.
#[test]
fn row_1802_the_rooms_history_keeps_the_row_of_a_read_call_without_its_words() {
    use crate::terminal::TerminalOutputKind;
    let answer =
        serde_json::json!({ "call": { "call_id": "call-1" }, "said": [{ "text": "WORDS" }] });
    let row = |tool: &str, input: serde_json::Value, output: serde_json::Value| {
        serde_json::json!({
            "id": "t1", "tool": tool, "status": "completed", "input": input, "output": output,
            "started_at_ms": 5, "raw": "WORDS",
        })
    };
    let kept = |row: &serde_json::Value| {
        let bytes = serde_json::to_vec(row).unwrap();
        row_without_call_words(&TerminalOutputKind::ProviderTool, &bytes)
            .map(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).unwrap())
    };
    let text = serde_json::json!(answer.to_string());
    let request = serde_json::json!({ "request": { "Call": { "command": { "op": "read" } } } });
    for (tool, input) in [
        (
            "mcp__chariox__chariox_call_read",
            serde_json::json!({ "who": "Mia" }),
        ),
        ("chariox.call.read", serde_json::json!({})),
        (
            "chariox.tools.find",
            serde_json::json!({ "call": { "name": "chariox.call.read", "arguments": {} } }),
        ),
        (
            "call_mcp_tool",
            serde_json::json!({ "Arguments": "{\"name\":\"chariox_call_read\"}" }),
        ),
        (
            "mcp__chariox__chariox_room_run_command",
            serde_json::json!({ "command": "calls read call-1" }),
        ),
        (
            "chariox.room.run_command",
            serde_json::json!({ "command": "calls" }),
        ),
        ("chariox_kernel_request", request.clone()),
        (
            "chariox_kernel_request",
            serde_json::json!({ "request": request["request"].to_string() }),
        ),
    ] {
        for output in [&text, &answer] {
            let row = kept(&row(tool, input.clone(), output.clone()))
                .unwrap_or_else(|| panic!("{tool} {input}"));
            assert!(!row.to_string().contains("WORDS"), "{tool}: {row}");
            assert_eq!(row["output"], NOT_KEPT, "{tool}");
            assert_eq!(
                (&row["id"], &row["input"]),
                (&"t1".into(), &input),
                "{tool}"
            );
            assert_eq!(row["started_at_ms"], 5, "{tool}");
        }
    }
    for (tool, input, output) in [
        // Work on this very code is not a call.
        (
            "Bash",
            serde_json::json!({ "command": "grep chariox.call.read" }),
            text.clone(),
        ),
        (
            "chariox.room.run_command",
            serde_json::json!({ "command": "callsigns" }),
            text.clone(),
        ),
        (
            "chariox.send_agent_message",
            serde_json::json!({ "message": "hi" }),
            text,
        ),
        // Why it was refused stays readable.
        (
            "chariox.call.read",
            serde_json::json!({}),
            "The phone is locked.".into(),
        ),
    ] {
        assert_eq!(kept(&row(tool, input, output)), None, "{tool}");
    }
}

/// Row 1967: the call agent hears the caller and speaks, so its own tools carry the words both ways. Its Room keeps
/// only what it did.
#[test]
fn row_1967_the_call_agents_room_keeps_what_it_did_without_a_word_of_the_call() {
    use crate::terminal::TerminalOutputKind;
    let kept = |row: serde_json::Value| {
        let bytes = serde_json::to_vec(&row).unwrap();
        row_without_call_words(&TerminalOutputKind::ProviderTool, &bytes)
            .map(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).unwrap())
    };
    let words =
        |name: &str| serde_json::json!({ "text": "WORDS", "summary": "WORDS", "name": name });
    for (tool, input) in [
        ("mcp__chariox__chariox_call_speak", words("")),
        ("chariox.call.note", words("")),
        ("chariox.call.hang_up", words("")),
        ("chariox_call_hand_over", words("")),
        ("chariox.call.answer", words("")),
        ("mcp__chariox__chariox_call_place", words("")),
        ("call_mcp_tool", words("chariox_call_speak")),
        ("chariox.tools.find", words("chariox.call.hang_up")),
    ] {
        let row = |output: serde_json::Value| {
            serde_json::json!({
                "id": "t1", "tool": tool, "status": "completed", "input": input, "output": output, "raw": "WORDS",
            })
        };
        // A refused tool made no call: its reason stays, and nothing says that a text is in Recents.
        let mut refused = row("call_agent_only: only the call agent places calls".into());
        refused["status"] = "error".into();
        let refused = kept(refused).unwrap().to_string();
        assert!(
            refused.contains("call_agent_only") && !refused.contains("WORDS"),
            "{tool}: {refused}"
        );
        let done =
            kept(row(serde_json::json!({ "heard": "WORDS" }))).unwrap_or_else(|| panic!("{tool}"));
        assert!(!done.to_string().contains("WORDS"), "{tool}: {done}");
        assert_eq!(done["output"], IN_RECENTS, "{tool}");
        assert_eq!((&done["id"], &done["tool"]), (&"t1".into(), &tool.into()));
        // While it still runs there is no answer, and what it says is not shown either.
        let running = kept(row(serde_json::Value::Null)).unwrap();
        assert!(!running.to_string().contains("WORDS"), "{tool}: {running}");
        assert!(running["output"].is_null(), "{tool}");
    }
    for (tool, input) in [
        // Another agent's wish to have somebody called is its own, and so is work on this code.
        ("chariox.call.request", words("")),
        ("Bash", words("chariox.call.speak")),
        ("chariox.notify_person", words("")),
    ] {
        let row = serde_json::json!({ "id": "t1", "tool": tool, "input": input, "output": "done" });
        assert_eq!(kept(row), None, "{tool}");
    }
}

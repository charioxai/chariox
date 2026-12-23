//! Row 2044: an agent that is told of another agent's answer reads the answer from its beginning,
//! and reads what is missing and where it is.
use super::child_finished::{child_finished, team, Team};
use crate::durable_state::agent_lifecycle::{occurrence, InboxEvent, Operation, Outcome};
use crate::history::SessionHistoryEntry;

async fn finish_with(team: &Team, answer: &str) -> InboxEvent {
    finish_after(team, "I look into the file first.", answer).await
}

/// The child says `remark`, then `answer`, and ends its turn.
async fn finish_after(team: &Team, remark: &str, answer: &str) -> InboxEvent {
    let output = |text: &str, key: &str| {
        SessionHistoryEntry::provider_output(
            &team.room,
            &team.child_run,
            Some(&team.child),
            crate::terminal::TerminalOutputKind::ProviderOutput,
            Some(key.into()),
            text,
        )
    };
    let prompt_id = team.child_prompt.id();
    let mut prompt =
        SessionHistoryEntry::user_prompt(&team.room, prompt_id, &team.child, "find the number");
    prompt.merge_key = Some(format!("prompt:{prompt_id}"));
    for entry in [prompt, output(remark, "remark"), output(answer, "answer")] {
        team.runtime
            .owned
            .operational_history_store
            .append_transcript(&entry, Default::default())
            .unwrap();
    }
    team.runtime
        .finish_agent_task_settlement(
            Some((team.task.clone(), team.correction)),
            &team.child_prompt,
        )
        .await
        .unwrap();
    let mut events = child_finished(team);
    assert_eq!(events.len(), 1, "{events:?}");
    events.remove(0)
}

fn wake(team: &Team, lead: &InboxEvent, batch: &[InboxEvent]) -> String {
    team.runtime
        .inline_wake(&team.room, &team.parent, lead, batch, 0)
        .unwrap()
        .text
}

fn event(team: &Team, id: &str, kind: &str, payload: serde_json::Value) -> InboxEvent {
    let Outcome::Event(event) = team
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Occur(occurrence(
            &team.room,
            &team.parent,
            &team.child,
            id,
            kind,
            payload,
        )))
        .unwrap()
    else {
        panic!("event")
    };
    event
}

#[tokio::test]
async fn row2044_a_finish_notice_carries_the_whole_answer_into_the_wake() {
    let team = team("row2044-whole", false, false).await;
    let answer = format!("The number is 4711. {}The end.", "word ".repeat(700));
    let told = finish_with(&team, &answer).await;
    assert_eq!(told.payload["public_answer"]["excerpt"], answer);
    assert!(told.payload["public_answer"].get("missing_chars").is_none());
    let text = wake(&team, &told, &[]);
    assert!(text.contains(&answer), "{text}");
}

#[tokio::test]
async fn row2044_a_longer_finish_notice_begins_with_the_beginning() {
    let team = team("row2044-long", false, false).await;
    // Quotes and line ends make its JSON longer than the text.
    let answer = format!("The number is 4711.\n{}", "a \"word\"\n".repeat(900));
    let told = finish_with(&team, &answer).await;
    let excerpt = told.payload["public_answer"]["excerpt"].as_str().unwrap();
    let (shown, line) = excerpt.split_once("\n\n[").unwrap();
    assert!(shown.starts_with("The number is 4711.\na"), "{shown}");
    let missing = answer.trim().chars().count() - shown.chars().count();
    assert_eq!(told.payload["public_answer"]["missing_chars"], missing);
    assert!(
        line.starts_with(&format!("{missing} more characters. "))
            && line.contains("chariox.history.turn")
            && line.contains(&team.child)
            && line.contains(team.child_prompt.id()),
        "{line}"
    );
    let text = wake(&team, &told, &[]);
    assert!(
        text.contains("The number is 4711.") && text.contains("more characters. Read the whole"),
        "the wake must show the notice, not only point at it: {text}"
    );
}

#[tokio::test]
async fn row2044_a_short_final_message_is_told_whole_after_a_long_report() {
    let team = team("row2044-short-final", false, false).await;
    let report = format!("Interim report. {}", "word ".repeat(1_000));
    let told = finish_after(&team, &report, "FINAL: number is 4711").await;
    let excerpt = told.payload["public_answer"]["excerpt"].as_str().unwrap();
    assert!(excerpt.starts_with("Interim report. word"), "{excerpt}");
    assert!(excerpt.ends_with("]\n\nFINAL: number is 4711"), "{excerpt}");
    assert!(told.payload["public_answer"]["missing_chars"].is_number());
    let text = wake(&team, &told, &[]);
    assert!(text.contains("FINAL: number is 4711"), "{text}");
}

/// Three finish notices as long as they get, together in one wake: today's three short ones fit.
#[tokio::test]
async fn row2044_a_wake_shows_as_many_notices_as_before_and_names_the_rest() {
    let team = team("row2044-many", false, false).await;
    let told = finish_with(&team, &"word ".repeat(3_000)).await;
    let more: Vec<_> = (0..5)
        .map(|n| {
            event(
                &team,
                &format!("more-{n}"),
                "child_finished",
                told.payload.clone(),
            )
        })
        .collect();
    let text = wake(&team, &told, &more);
    for event in std::iter::once(&told).chain(&more[..2]) {
        assert!(text.contains(&format!("Event {} (child finished", event.sequence)));
    }
    let left = &more[more.len() - 1];
    let shown = text.matches("> {").count();
    assert!(shown >= 3, "{shown} shown");
    for event in &more[shown - 1..] {
        assert!(
            text.contains(&format!(
                "- event {} (child finished) from ",
                event.sequence
            )),
            "event {} is not named: {text}",
            event.sequence
        );
    }
    assert!(text.contains(&format!("- event {}", left.sequence)));
}

#[tokio::test]
async fn row2044_a_reply_too_long_for_a_wake_is_named_with_its_beginning() {
    let team = team("row2044-reply", false, false).await;
    let long = format!("The number is 4711. {}", "word ".repeat(4_000));
    let reply = event(
        &team,
        "reply",
        "message",
        serde_json::json!({"message": long}),
    );
    let text = wake(&team, &reply, &[]);
    assert!(
        text.contains(&format!("- event {} (message) from ", reply.sequence))
            && text.contains(&format!("{} characters", long.trim().chars().count()))
            && text.contains("> The number is 4711. word")
            && text.contains("chariox.events.inbox"),
        "{text}"
    );
    assert!(text.chars().count() < 1_500, "{}", text.chars().count());
}

/// A named reply is stored as the message and as the outcome of the request.
#[tokio::test]
async fn row2044_a_named_reply_is_shown_once_in_a_wake() {
    let team = team("row2044-once", false, false).await;
    let answer = format!("The number is 4711. {}", "word ".repeat(600));
    let answer = answer.trim();
    let message = event(
        &team,
        "reply",
        "message",
        serde_json::json!({"message": format!("Reply to message 7: {answer}")}),
    );
    let outcome = event(
        &team,
        "reply-terminal-7",
        "source_completed",
        serde_json::json!({"success": true, "public_answer": {"agent_id": team.child, "excerpt": answer}}),
    );
    let text = wake(&team, &message, std::slice::from_ref(&outcome));
    assert_eq!(text.matches("The number is 4711.").count(), 1, "{text}");
    assert!(text.contains(&format!("The text of event {} above.", message.sequence)));
    // Alone, the outcome carries the whole text.
    assert!(wake(&team, &outcome, &[]).contains(answer));
}

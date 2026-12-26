// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::{ReplyListeners, ReplyText, SentenceSplitter};

fn added(merge_key: &str, text: &str) -> ReplyText {
    ReplyText::chunk(Some(merge_key.to_owned()), text.to_owned(), false)
}

fn whole(merge_key: &str, text: &str) -> ReplyText {
    ReplyText::chunk(Some(merge_key.to_owned()), text.to_owned(), true)
}

#[test]
fn each_sentence_is_handed_out_once_as_soon_as_it_is_complete() {
    let mut splitter = SentenceSplitter::default();
    assert!(splitter
        .push(&added("a", "The deploy moved to Thu"))
        .is_empty());
    assert_eq!(
        splitter.push(&added("a", "rsday. It took 1.5 seconds! Next")),
        ["The deploy moved to Thursday.", "It took 1.5 seconds!"]
    );
    assert_eq!(
        splitter.push(&added("a", ": the notes.\n\nDone")),
        ["Next:", "the notes."]
    );
    assert_eq!(splitter.flush(), ["Done"]);
    assert!(
        splitter.flush().is_empty(),
        "a flushed tail is not said twice"
    );
}

#[test]
fn a_long_first_sentence_starts_with_its_first_part() {
    let mut splitter = SentenceSplitter::starting_early();
    assert!(splitter
        .push(&added("a", "Well, you have 1,500"))
        .is_empty());
    assert_eq!(
        splitter.push(&added("a", " unread letters, and the")),
        ["Well, you have 1,500 unread letters,"]
    );
    assert_eq!(
        splitter.push(&added(
            "a",
            " oldest is from May, or June. Next, the rest, "
        )),
        ["and the oldest is from May, or June."],
        "only the start is cut"
    );

    let mut short = SentenceSplitter::starting_early();
    assert_eq!(
        short.push(&added("a", "It is on your list, as asked. ")),
        ["It is on your list, as asked."],
        "a short sentence stays whole"
    );
}

#[test]
fn a_replacement_only_yields_what_is_new_and_a_rewrite_resumes_where_it_differs() {
    let mut splitter = SentenceSplitter::default();
    assert_eq!(splitter.push(&whole("live", "First. Sec")), ["First."]);
    assert_eq!(
        splitter.push(&whole("live", "First. Second. Th")),
        ["Second."]
    );
    assert_eq!(
        splitter.push(&whole("live", "First. Second, fixed. Third. ")),
        ["Second, fixed.", "Third."]
    );
}

#[tokio::test]
async fn only_listened_agents_receive_their_reply_text() {
    let listeners = ReplyListeners::default();
    listeners.publish("room", "ada", Some("a"), b"unheard", false);
    let mut ada = listeners.listen("room", "ada");
    listeners.publish("room", "bob", Some("b"), b"not for ada", false);
    listeners.publish("room", "ada", Some("a"), b"Hello.", false);
    assert_eq!(ada.recv().await.unwrap(), added("a", "Hello."));
    drop(ada);
    listeners.publish("room", "ada", Some("a"), b"gone", false);
    assert!(
        listeners.listeners().is_empty(),
        "the last listener leaving clears the entry"
    );
}

#[test]
fn an_early_start_stays_inside_the_first_sentence_and_waits_for_the_first_words() {
    let first = "The three letters that came in this morning are all from the same bank.";
    let mut splitter = SentenceSplitter::starting_early();
    assert_eq!(
        splitter.push(&added(
            "a",
            &format!("{first} You can read them later today, if you like. ")
        )),
        [first, "You can read them later today, if you like."]
    );

    let mut splitter = SentenceSplitter::starting_early();
    assert!(splitter.push(&added("a", "\n\n")).is_empty());
    assert_eq!(
        splitter.push(&added("a", "Well, you have 1,500 unread letters, and the")),
        ["Well, you have 1,500 unread letters,"]
    );
}

#[test]
fn streaming_fenced_code_blocks_are_skipped_without_splitting_or_reading_code_aloud() {
    let mut splitter = SentenceSplitter::starting_early();
    assert_eq!(
        splitter.push(&added("a", "Here is the patch.\n\n``")),
        ["Here is the patch."],
        "incomplete backtick opener waits for newline"
    );
    assert!(
        splitter
            .push(&added(
                "a",
                "`python\ndef greet(name):\n    return f'hi {name}. '\n"
            ))
            .is_empty(),
        "punctuation and colons inside an open code fence must never split or emit"
    );
    assert!(
        splitter
            .push(&added("a", "print('still inside.')\n```"))
            .is_empty(),
        "closing fence waits for newline or flush"
    );
    assert_eq!(
        splitter.push(&added("a", "\n\nNow run the tests. ")),
        ["Now run the tests."],
        "prose after the closed fence resumes cleanly"
    );
    assert!(splitter.flush().is_empty());
}

#[test]
fn unclosed_fenced_code_block_at_eof_is_dropped_on_flush() {
    let mut splitter = SentenceSplitter::default();
    assert_eq!(
        splitter.push(&added("a", "Intro sentence.\n~~~sh\necho secret. next\n")),
        ["Intro sentence."]
    );
    assert!(
        splitter.flush().is_empty(),
        "unclosed fence must not be spoken on flush"
    );
}

#[test]
fn prose_immediately_before_code_fence_without_trailing_punctuation_is_emitted_and_code_skipped() {
    let mut splitter = SentenceSplitter::default();
    assert_eq!(
        splitter.push(&added(
            "a",
            "Run this command\n```bash\ncargo test\n```\nThen restart."
        )),
        ["Run this command"]
    );
    assert_eq!(splitter.flush(), ["Then restart."]);
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::{Piece, ReplyListeners, ReplyText, SentenceSplitter};
use crate::voice::spoken::DEFAULT_MAX_SPOKEN_CHARS;

fn added(merge_key: &str, text: &str) -> ReplyText {
    ReplyText::chunk(Some(merge_key.to_owned()), text.to_owned(), false)
}

fn whole(merge_key: &str, text: &str) -> ReplyText {
    ReplyText::chunk(Some(merge_key.to_owned()), text.to_owned(), true)
}

fn texts(pieces: Vec<Piece>) -> Vec<String> {
    pieces.into_iter().map(|piece| piece.text).collect()
}

fn aloud(pieces: &[Piece]) -> String {
    pieces
        .iter()
        .map(|piece| piece.words(DEFAULT_MAX_SPOKEN_CHARS))
        .filter(|words| !words.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn heard(mut splitter: SentenceSplitter, answer: &str, chunk_chars: usize) -> String {
    let mut pieces = Vec::new();
    if chunk_chars == 0 {
        pieces.extend(splitter.pieces(&added("a", answer)));
    } else {
        let chars: Vec<char> = answer.chars().collect();
        for chunk in chars.chunks(chunk_chars) {
            let text: String = chunk.iter().collect();
            pieces.extend(splitter.pieces(&added("a", &text)));
        }
    }
    pieces.extend(splitter.last_pieces());
    aloud(&pieces)
}

/// Normalizes text into lowercase alphanumeric tokens (keeping digits/times/decimals) so we can
/// verify that every spoken word appears in the written answer in the exact same order.
fn word_tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric() && !matches!(c, ':' | '.' | '\'' | '’' | '-' | '$'))
        .map(|tok| tok.trim_matches(|c: char| matches!(c, '.' | ':' | '-' | '\'' | '’')))
        .filter(|tok| tok.chars().any(char::is_alphanumeric))
        .map(str::to_lowercase)
        .collect()
}

fn is_ordered_subsequence(spoken: &[String], written: &[String]) -> bool {
    let mut pos = 0usize;
    for word in spoken {
        let Some(found) = written[pos..].iter().position(|w| w == word) else {
            return false;
        };
        pos += found + 1;
    }
    true
}

#[test]
fn each_sentence_is_handed_out_once_as_soon_as_it_is_complete() {
    let mut splitter = SentenceSplitter::default();
    assert!(splitter
        .pieces(&added("a", "The deploy moved to Thu"))
        .is_empty());
    assert_eq!(
        texts(splitter.pieces(&added("a", "rsday. It took 1.5 seconds! Next"))),
        ["The deploy moved to Thursday.", "It took 1.5 seconds!"]
    );
    assert_eq!(
        texts(splitter.pieces(&added("a", ": the notes.\n\nDone"))),
        ["Next:", "the notes."]
    );
    assert_eq!(texts(splitter.last_pieces()), ["Done"]);
    assert!(
        splitter.last_pieces().is_empty(),
        "a flushed tail is not said twice"
    );
}

#[test]
fn a_long_first_sentence_starts_with_its_first_part() {
    let mut splitter = SentenceSplitter::starting_early();
    assert!(splitter
        .pieces(&added("a", "Well, you have 1,500"))
        .is_empty());
    assert_eq!(
        texts(splitter.pieces(&added("a", " unread letters, and the"))),
        ["Well, you have 1,500 unread letters,"]
    );
    assert_eq!(
        texts(splitter.pieces(&added(
            "a",
            " oldest is from May, or June. Next, the rest, "
        ))),
        ["and the oldest is from May, or June."],
        "only the start is cut"
    );

    let mut short = SentenceSplitter::starting_early();
    assert_eq!(
        texts(short.pieces(&added("a", "It is on your list, as asked. "))),
        ["It is on your list, as asked."],
        "a short sentence stays whole"
    );
}

#[test]
fn a_replacement_only_yields_what_is_new_and_a_rewrite_resumes_where_it_differs() {
    let mut splitter = SentenceSplitter::default();
    assert_eq!(
        texts(splitter.pieces(&whole("live", "First. Sec"))),
        ["First."]
    );
    assert_eq!(
        texts(splitter.pieces(&whole("live", "First. Second. Th"))),
        ["Second."]
    );
    assert_eq!(
        texts(splitter.pieces(&whole("live", "First. Second, fixed. Third. "))),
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
        texts(splitter.pieces(&added(
            "a",
            &format!("{first} You can read them later today, if you like. ")
        ))),
        [first, "You can read them later today, if you like."]
    );

    let mut splitter = SentenceSplitter::starting_early();
    assert!(splitter.pieces(&added("a", "\n\n")).is_empty());
    assert_eq!(
        texts(splitter.pieces(&added("a", "Well, you have 1,500 unread letters, and the"))),
        ["Well, you have 1,500 unread letters,"]
    );
}

#[test]
fn streaming_fenced_code_blocks_are_skipped_without_splitting_or_reading_code_aloud() {
    let mut splitter = SentenceSplitter::starting_early();
    assert_eq!(
        texts(splitter.pieces(&added("a", "Here is the patch.\n\n``"))),
        ["Here is the patch."],
        "incomplete backtick opener waits for newline"
    );
    assert!(
        splitter
            .pieces(&added(
                "a",
                "`python\ndef greet(name):\n    return f'hi {name}. '\n"
            ))
            .is_empty(),
        "punctuation and colons inside an open code fence must never split or emit"
    );
    assert!(
        splitter
            .pieces(&added("a", "print('still inside.')\n```"))
            .is_empty(),
        "closing fence waits for newline or flush"
    );
    assert_eq!(
        texts(splitter.pieces(&added("a", "\n\nNow run the tests. "))),
        ["Now run the tests."],
        "prose after the closed fence resumes cleanly"
    );
    assert!(splitter.last_pieces().is_empty());
}

#[test]
fn unclosed_fenced_code_block_at_eof_is_dropped_on_flush() {
    let mut splitter = SentenceSplitter::default();
    assert_eq!(
        texts(splitter.pieces(&added("a", "Intro sentence.\n~~~sh\necho secret. next\n"))),
        ["Intro sentence."]
    );
    assert!(
        splitter.last_pieces().is_empty(),
        "unclosed fence must not be spoken on flush"
    );
}

#[test]
fn prose_immediately_before_code_fence_without_trailing_punctuation_is_emitted_and_code_skipped() {
    let mut splitter = SentenceSplitter::default();
    assert_eq!(
        texts(splitter.pieces(&added(
            "a",
            "Run this command\n```bash\ncargo test\n```\nThen restart."
        ))),
        ["Run this command"]
    );
    assert_eq!(texts(splitter.last_pieces()), ["Then restart."]);
}

#[test]
fn row_2165_code_blocks_are_skipped_and_code_only_replies_invent_nothing() {
    for (answer, expected) in [
        (
            "Run this:\n```sh\ncd app\n\ncargo build --release\n```\nThen tell me what you see.",
            "Run this: Then tell me what you see.",
        ),
        (
            "Esto es lo primero:\n```\na: 1\n```\nY esto lo segundo:\n```\nb: 2\n\nc: 3\n```\n¿Sigo con el resto?",
            "Esto es lo primero: Y esto lo segundo: ¿Sigo con el resto?",
        ),
        ("Das ist der Befehl:\n```\nmake: all\n\n", "Das ist der Befehl:"),
        (
            "This is the text:\n```md\n```sh is how it begins\na: 1. b\n```\nShall I save it?",
            "This is the text: Shall I save it?",
        ),
        (
            "Run this on your computer: ```sh\ncargo build --release\n```\nThen tell me.",
            "Run this on your computer: Then tell me.",
        ),
        ("```\na: 1\n\nb: 2\n```", ""),
        ("\n\n```\na: 1\n```\n", ""),
    ] {
        for chunk_chars in [0, 1, 7] {
            for splitter in [SentenceSplitter::default(), SentenceSplitter::starting_early()] {
                let got = heard(splitter, answer, chunk_chars);
                assert_eq!(
                    got, expected,
                    "answer={answer:?} chunk_chars={chunk_chars}"
                );
                assert!(!got.contains("Done. I updated the code."));
            }
        }
    }
}

#[test]
fn row_2165_a_reply_that_goes_quiet_inside_code_goes_on_after_it() {
    let mut splitter = SentenceSplitter::default();
    let mut pieces = splitter.pieces(&added("a", "Run this:\n```sh\ncd app\n"));
    pieces.extend(splitter.last_pieces());
    assert_eq!(aloud(&pieces), "Run this:");
    let mut pieces = splitter.pieces(&added("a", "\nls: all. now\n"));
    pieces.extend(splitter.last_pieces());
    assert_eq!(aloud(&pieces), "", "still code");
    let mut pieces = splitter.pieces(&added("a", "```\nThen tell me. "));
    pieces.extend(splitter.last_pieces());
    assert_eq!(aloud(&pieces), "Then tell me.");
}

#[test]
fn row_2165_a_rewritten_reply_does_not_say_its_code() {
    let mut splitter = SentenceSplitter::default();
    let before = splitter.pieces(&whole("a", "Run this:\n```\na: 1\n```\nThen tell me. "));
    assert_eq!(aloud(&before), "Run this: Then tell me.");
    let after = splitter.pieces(&whole("a", "Run this:\n```\na: 2\n```\nThen wait. "));
    assert_eq!(aloud(&after), "Then wait.");
}

#[test]
fn row_2176_leading_code_pausing_says_nothing_until_prose_arrives() {
    let mut splitter = SentenceSplitter::default();
    let mut first = splitter.pieces(&added("a", "```sh\ncd app\n"));
    first.extend(splitter.last_pieces());
    assert_eq!(aloud(&first), "");
    let mut second = splitter.pieces(&added("a", "cargo test\n"));
    second.extend(splitter.last_pieces());
    assert_eq!(aloud(&second), "");
    let mut third = splitter.pieces(&added("a", "```\nAll tests passed."));
    third.extend(splitter.last_pieces());
    assert_eq!(aloud(&third), "All tests passed.");

    let mut code_only = SentenceSplitter::default();
    let mut p1 = code_only.pieces(&added("a", "```sh\ncd app\n"));
    p1.extend(code_only.last_pieces());
    let mut p2 = code_only.pieces(&added("a", "```"));
    p2.extend(code_only.last_pieces());
    assert_eq!(aloud(&p1), "");
    assert_eq!(aloud(&p2), "");
}

#[test]
fn row_2165_quiet_flush_mid_fence_or_mid_code_line_keeps_fence_sync() {
    // Pause mid-closing-fence must still recognize the closing fence when the final backtick arrives.
    let mut mid_close = SentenceSplitter::default();
    let mut a = mid_close.pieces(&added("a", "```sh\ncd app\n``"));
    a.extend(mid_close.last_pieces());
    assert_eq!(aloud(&a), "");
    let mut b = mid_close.pieces(&added("a", "`\nNow run the tests."));
    b.extend(mid_close.last_pieces());
    assert_eq!(aloud(&b), "Now run the tests.");

    // Pause mid-code-line must not treat trailing backticks on the same line as a closing fence.
    let mut mid_line = SentenceSplitter::default();
    let mut a = mid_line.pieces(&added("a", "```sh\necho "));
    a.extend(mid_line.last_pieces());
    assert_eq!(aloud(&a), "");
    let mut b = mid_line.pieces(&added("a", "```\ncargo test\n```\nDone."));
    b.extend(mid_line.last_pieces());
    assert_eq!(aloud(&b), "Done.");

    // Pause on an incomplete opening fence before newline must handle inline triple-backtick code.
    let mut inline = SentenceSplitter::default();
    let mut a = inline.pieces(&added("a", "```"));
    a.extend(inline.last_pieces());
    assert_eq!(aloud(&a), "");
    let mut b = inline.pieces(&added("a", "foo``` is text."));
    b.extend(inline.last_pieces());
    assert_eq!(aloud(&b), "foo is text.");

    // Pause on the first three backticks of a six-backtick fence must wait for the full fence length.
    let mut long_fence = SentenceSplitter::default();
    let mut a = long_fence.pieces(&added("a", "```"));
    a.extend(long_fence.last_pieces());
    assert_eq!(aloud(&a), "");
    let mut b = long_fence.pieces(&added("a", "```sh\ncode\n``````\nDone."));
    b.extend(long_fence.last_pieces());
    assert_eq!(aloud(&b), "Done.");
}

/// 30 realistic show sentences (English and Finnish: times, numbers, prices, lists, commas,
/// addresses, code blocks) streamed in realistic token chunks: every spoken word must stand in
/// the written answer in the exact same order, and no ordinary sentence may be missing.
#[test]
fn row_2158_thirty_sentences_word_for_word_subsequence_and_complete() {
    let cases: [(&str, &str); 30] = [
        (
            "Your next meetings are: at 9:30 and at 14:00.",
            "Your next meetings are: at 9:30 and at 14:00.",
        ),
        (
            "Two trains go to Berlin: at 7:45 and at 8:15. Shall I wake you?",
            "Two trains go to Berlin: at 7:45 and at 8:15. Shall I wake you?",
        ),
        (
            "Tomorrow morning, at 7:45, your train to Berlin leaves from platform 4.",
            "Tomorrow morning, at 7:45, your train to Berlin leaves from platform 4.",
        ),
        (
            "Next appointment: at 9:30 (conference room B) with Sarah.",
            "Next appointment: at 9:30 (conference room B) with Sarah.",
        ),
        (
            "The shop opens at 8:00 and closes at 20:30 every weekday.",
            "The shop opens at 8:00 and closes at 20:30 every weekday.",
        ),
        (
            "Your tasks for today:\n- Call Sarah at 9:30\n- Review the budget at 14:00\n- Send the notes",
            "Your tasks for today: Call Sarah at 9:30. Review the budget at 14:00. Send the notes",
        ),
        (
            "Steps to prepare:\n1. Open the calendar at 9:00\n2. Confirm the booking at 11:15",
            "Steps to prepare: Open the calendar at 9:00. Confirm the booking at 11:15",
        ),
        (
            "Shopping list: milk, bread, eggs, and coffee.",
            "Shopping list: milk, bread, eggs, and coffee.",
        ),
        (
            "The cafe is at 42.5 Main Street, and coffee costs $4.50.",
            "The cafe is at 42.5 Main Street, and coffee costs $4.50.",
        ),
        (
            "Total: 12.90 euros at 5.2 km away.",
            "Total: 12.90 euros at 5.2 km away.",
        ),
        (
            "The order total is $19.95 including $2.50 delivery.",
            "The order total is $19.95 including $2.50 delivery.",
        ),
        (
            "Office address: 24.5 Harbor Road, Suite 3, Helsinki.",
            "Office address: 24.5 Harbor Road, Suite 3, Helsinki.",
        ),
        (
            "Version 3.14 built in 1.5 seconds with 0 errors and 100 percent coverage.",
            "Version 3.14 built in 1.5 seconds with 0 errors and 100 percent coverage.",
        ),
        (
            "Discounts start at 1/2 price on Friday, and end at 18:00 on Sunday.",
            "Discounts start at 1/2 price on Friday, and end at 18:00 on Sunday.",
        ),
        (
            "Seuraavat tapaamiset: klo 14:00 ja klo 14.30 toimistolla.",
            "Seuraavat tapaamiset: klo 14:00 ja klo 14.30 toimistolla.",
        ),
        (
            "Juna lähtee klo 14:00, ja saapuu perille klo 14.30.",
            "Juna lähtee klo 14:00, ja saapuu perille klo 14.30.",
        ),
        (
            "Kokous alkaa 25. joulukuuta klo 14:00 osoitteessa Mannerheimintie 12 B.",
            "Kokous alkaa 25. joulukuuta klo 14:00 osoitteessa Mannerheimintie 12 B.",
        ),
        (
            "Hinta on 14.90 euroa, ja alennus on 2.50 euroa.",
            "Hinta on 14.90 euroa, ja alennus on 2.50 euroa.",
        ),
        (
            "Tänään tehtävälista:\n- Soita Mikolle klo 10:15\n- Lähetä raportti klo 14.30",
            "Tänään tehtävälista: Soita Mikolle klo 10:15. Lähetä raportti klo 14.30",
        ),
        (
            "Sää Helsingissä on 4.5 astetta, pilvistä, ja tuuli 6 m/s.",
            "Sää Helsingissä on 4.5 astetta, pilvistä, ja tuuli 6 m/s.",
        ),
        (
            "Huomenta! Kalenterissasi ei ole tänään uusia kutsuja.",
            "Huomenta! Kalenterissasi ei ole tänään uusia kutsuja.",
        ),
        (
            "Laitoin viestin eteenpäin, ja pyysin vastausta klo 16:00 mennessä.",
            "Laitoin viestin eteenpäin, ja pyysin vastausta klo 16:00 mennessä.",
        ),
        (
            "Good morning! You have 3 unread messages from Alex, Sarah, and Miguel.",
            "Good morning! You have 3 unread messages from Alex, Sarah, and Miguel.",
        ),
        (
            "Your battery is at 82 percent, charging, and ready in 25 minutes.",
            "Your battery is at 82 percent, charging, and ready in 25 minutes.",
        ),
        (
            "Your flight departs at 18:45 from gate 12B. Boarding begins at 18:10.",
            "Your flight departs at 18:45 from gate 12B. Boarding begins at 18:10.",
        ),
        (
            "I sent the note to Sarah; she replied that 10:30 works well.",
            "I sent the note to Sarah; she replied that 10:30 works well.",
        ),
        (
            "Here is the command:\n```sh\ncd app\n\ncargo build: release\n```\nThen tell me what you see.",
            "Here is the command: Then tell me what you see.",
        ),
        (
            "```sh\ncd app\ncargo test\n```\nAll 42 tests passed in 3.2 seconds.",
            "All 42 tests passed in 3.2 seconds.",
        ),
        (
            "See [the schedule](https://example.org/trains) for departures at 7:45 and 8:15.",
            "See the schedule for departures at 7:45 and 8:15.",
        ),
        (
            "Your call with Miguel lasted 6 minutes, and the summary is saved.",
            "Your call with Miguel lasted 6 minutes, and the summary is saved.",
        ),
    ];
    assert_eq!(cases.len(), 30);
    for (idx, (written, expected)) in cases.iter().enumerate() {
        for chunk_chars in [0, 5, 1] {
            for splitter in [
                SentenceSplitter::default(),
                SentenceSplitter::starting_early(),
            ] {
                let spoken = heard(splitter, written, chunk_chars);
                assert_eq!(
                    spoken, *expected,
                    "case #{idx} mismatch (chunk_chars={chunk_chars}): written={written:?}"
                );
                let spoken_words = word_tokens(&spoken);
                let written_words = word_tokens(written);
                assert!(
                    is_ordered_subsequence(&spoken_words, &written_words),
                    "case #{idx} invented or reordered words: spoken={spoken_words:?} written={written_words:?}"
                );
                assert!(
                    !spoken.contains("Done. I updated the code."),
                    "case #{idx} invented fallback sentence"
                );
            }
        }
    }
}

#[test]
fn row_2165_quiet_flush_after_partial_opening_fence_and_non_chunk_signals() {
    // Pause after 1-2 leading backticks on a new line must not consume them before the 3rd arrives.
    let mut splitter = SentenceSplitter::starting_early();
    let mut spoken = splitter.pieces(&added("a", "Run this:\n``"));
    spoken.extend(splitter.last_pieces());
    assert_eq!(aloud(&spoken), "Run this:");
    // Non-chunk lifecycle signals must be ignored by `pieces()`.
    assert!(splitter.pieces(&ReplyText::turn_complete()).is_empty());
    assert!(splitter.pieces(&ReplyText::turn_cancelled()).is_empty());
    let mut after = splitter.pieces(&added("a", "`sh\ncargo test\n```\nNow check the logs."));
    after.extend(splitter.finish_turn());
    assert_eq!(aloud(&after), "Now check the logs.");
}

#[test]
fn row_2165_finish_turn_retires_eof_and_unclosed_fences_for_next_unkeyed_turn() {
    let unkeyed = |text: &str| ReplyText::chunk(None, text.to_owned(), false);

    // Case 1: unkeyed turn ending in a closing fence without a trailing newline.
    let mut eof_closed = SentenceSplitter::starting_early();
    let mut turn1 = eof_closed.pieces(&unkeyed("First intro.\n```sh\ncargo test\n```"));
    turn1.extend(eof_closed.finish_turn());
    assert_eq!(aloud(&turn1), "First intro.");

    let mut turn2 = eof_closed.pieces(&unkeyed("- Second turn answer at 8:15."));
    turn2.extend(eof_closed.finish_turn());
    assert_eq!(aloud(&turn2), "Second turn answer at 8:15.");

    // Case 2: unkeyed turn ending in an unclosed code fence.
    let mut unclosed = SentenceSplitter::starting_early();
    let mut turn1 = unclosed.pieces(&unkeyed("Before code\n```sh\necho never spoken\n"));
    turn1.extend(unclosed.finish_turn());
    assert_eq!(aloud(&turn1), "Before code");

    let mut turn2 = unclosed.pieces(&unkeyed("Next unkeyed turn is spoken."));
    turn2.extend(unclosed.finish_turn());
    assert_eq!(aloud(&turn2), "Next unkeyed turn is spoken.");
}

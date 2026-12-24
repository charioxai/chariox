use super::{Piece, ReplyListeners, ReplyText, SentenceSplitter};

fn added(merge_key: &str, text: &str) -> ReplyText {
    ReplyText {
        merge_key: Some(merge_key.to_owned()),
        text: text.to_owned(),
        replaces: false,
    }
}

fn whole(merge_key: &str, text: &str) -> ReplyText {
    ReplyText {
        replaces: true,
        ..added(merge_key, text)
    }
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

fn said(splitter: &mut SentenceSplitter, text: &str) -> Vec<(String, bool)> {
    let pieces = splitter.pieces(&added("a", text));
    let last = splitter.last_pieces();
    (pieces.into_iter().chain(last))
        .map(|piece| (piece.text, piece.goes_on))
        .collect()
}

fn as_said(pieces: &[(&str, bool)]) -> Vec<(String, bool)> {
    (pieces.iter())
        .map(|(text, goes_on)| ((*text).to_owned(), *goes_on))
        .collect()
}

#[test]
fn row_1409_the_phones_own_voice_starts_with_a_few_words_and_its_pieces_grow() {
    assert_eq!(
        said(
            &mut SentenceSplitter::growing(),
            "The meeting with Anna is at three in the small room on the second floor of the old \
             house near the station. It ends at noon."
        ),
        as_said(&[
            ("The meeting with Anna is", true),
            ("at three in the small room on the second floor", true),
            ("of the old house near the station.", false),
            ("It ends at noon.", false),
        ])
    );
    assert_eq!(
        said(
            &mut SentenceSplitter::growing(),
            "The meeting with Anna is at ten in the room on top of the old house by the lake with the \
             pier. It is closed now on Monday in the evening."
        ),
        as_said(&[
            ("The meeting with Anna is", true),
            ("at ten in the room on top of the old house", true),
            ("by the lake with the pier.", false),
            ("It is closed now on Monday in the evening.", false),
        ]),
        "each piece is as long as there is time for, and a sentence that is ready in time stays whole"
    );
    assert_eq!(
        said(
            &mut SentenceSplitter::growing(),
            "I found your glasses, they were lying under the sofa."
        ),
        as_said(&[
            ("I found your glasses,", true),
            ("they were lying under the sofa.", false),
        ])
    );
    assert_eq!(
        said(
            &mut SentenceSplitter::growing(),
            "El paquete debería llegar mañana entre las diez y las doce."
        ),
        as_said(&[
            ("El paquete debería llegar mañana", true),
            ("entre las diez y las doce.", false),
        ])
    );
    assert_eq!(
        said(
            &mut SentenceSplitter::growing(),
            "Thank you, I put it on the list in the kitchen."
        ),
        as_said(&[
            ("Thank you, I put it on the list", true),
            ("in the kitchen.", false)
        ]),
        "a comma after a word or two ends nothing, nor does a small word this early"
    );
    assert_eq!(
        said(
            &mut SentenceSplitter::growing(),
            "\n\n\nWell, you have 1,500 new letters, and the oldest is from May"
        ),
        as_said(&[
            ("Well, you have 1,500 new letters,", true),
            ("and the oldest is from May", false),
        ]),
        "it starts with no word or two, and a comma inside a number ends nothing"
    );
    for whole in [
        "Milk is on your list.",
        "You are not at home.",
        "Nothing is planned today at all.",
        "Your bicycle insurance costs eleven.",
    ] {
        assert_eq!(
            said(&mut SentenceSplitter::growing(), whole),
            as_said(&[(whole, false)]),
            "nothing is cut where only a word or two would be left, or inside a group of words"
        );
    }
}

#[test]
fn row_1409_growing_pieces_come_while_the_answer_is_written_and_lose_no_word() {
    let answer = "I sent the draft to Peter and asked him to answer by Friday, because the \
                  printer closes early. Shall I tell you when he writes?";
    let mut splitter = SentenceSplitter::growing();
    let mut pieces = Vec::new();
    let mut first_after = None;
    for (at, letter) in answer.char_indices() {
        pieces.extend(splitter.pieces(&added("a", &letter.to_string())));
        if !pieces.is_empty() {
            first_after.get_or_insert(at);
        }
    }
    pieces.extend(splitter.last_pieces());
    let first = pieces[0].text.len();
    assert_eq!(pieces[0].text, "I sent the draft to Peter");
    assert!(
        first_after.is_some_and(|at| at < 40),
        "it does not wait for the full stop: {first_after:?}"
    );
    let mut before = first;
    for piece in &pieces[1..] {
        assert!(
            !piece.goes_on || piece.text.len() <= first + before + 12,
            "{piece:?} is ready too late"
        );
        before += piece.text.len();
    }
    let all: Vec<_> = pieces.iter().map(|piece| piece.text.as_str()).collect();
    assert_eq!(all.join(" "), answer);
}

#[test]
fn row_1409_only_a_piece_whose_sentence_goes_on_gets_a_comma_for_the_voice() {
    let piece = |text: &str, goes_on| Piece {
        text: text.to_owned(),
        goes_on,
    };
    for (piece, voice) in [
        (piece("I sent the draft", true), "I sent the draft,"),
        (
            piece("I found three flights,", true),
            "I found three flights,",
        ),
        (piece("Done", false), "Done"),
        (piece("Done.", false), "Done."),
    ] {
        assert_eq!(piece.for_a_voice(piece.text.clone()), voice);
    }
}

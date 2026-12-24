use super::{After, Piece, ReplyListeners, ReplyText, SentenceSplitter};

/// The same as text alone.
impl SentenceSplitter {
    fn push(&mut self, piece: &ReplyText) -> Vec<String> {
        texts(self.pieces(piece))
    }

    fn flush(&mut self) -> Vec<String> {
        texts(self.last_pieces())
    }
}

fn texts(pieces: Vec<Piece>) -> Vec<String> {
    pieces.into_iter().map(|piece| piece.text).collect()
}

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
        after: After::Nothing,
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

/// What the person hears and reads of `answer`: cut into pieces, and each piece prepared.
fn aloud(pieces: &[Piece]) -> String {
    let words = pieces.iter().map(|piece| piece.words(600));
    words
        .filter(|words| !words.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn heard(mut splitter: SentenceSplitter, answer: &str, letter_by_letter: bool) -> String {
    let mut pieces = Vec::new();
    if letter_by_letter {
        for letter in answer.chars() {
            pieces.extend(splitter.pieces(&added("a", &letter.to_string())));
        }
    } else {
        pieces.extend(splitter.pieces(&added("a", answer)));
    }
    pieces.extend(splitter.last_pieces());
    aloud(&pieces)
}

#[test]
fn row_1409_an_answer_in_pieces_keeps_every_word_of_it() {
    for (answer, words) in [
        ("The train to Berlin leaves at 7:45 from platform 4.", None),
        ("The meeting with Anna is at 3:30 in the small room.", None),
        ("Your alarm is set for tomorrow at 6:30 in the morning.", None),
        ("Dinner with Peter and Maria is at the Lindenhof (Main Street 5).", None),
        ("The doctor can see you tomorrow morning, at 9:30 or at 11:15, whatever suits you.", None),
        ("The meeting with Anna is at 3:30 in the small room on the second floor of the old house.", None),
        ("El tren a Berlín sale mañana desde el andén 4 a las 7:45, y el siguiente a las 8:15.", None),
        ("La reunión con Ana empieza mañana en la sala 2 (primer piso).", None),
        ("Der Zug nach Berlin fährt morgen früh, ab 7:45 Uhr von Gleis 4.", None),
        ("Heute fahren noch zwei Züge: um 7:45 Uhr und um 8:15 Uhr.", None),
        (
            "El plan está ahora en [la lista de cosas para el viaje](https://example.org/a) de tu mesa.",
            Some("El plan está ahora en la lista de cosas para el viaje de tu mesa."),
        ),
        (
            "Du findest den Plan heute in [der Liste, die ich gestern schrieb](https://example.org/a), ganz oben.",
            Some("Du findest den Plan heute in der Liste, die ich gestern schrieb, ganz oben."),
        ),
        ("Two trains go there today: at 7:45 and at 8:15.", None),
        (
            "You can find the plan in [the list of things for the trip](https://example.org/a) on your desk.",
            Some("You can find the plan in the list of things for the trip on your desk."),
        ),
        (
            "The big program on your desk stopped `because of a wrong number in the line` at noon today.",
            Some("The big program on your desk stopped at noon today."),
        ),
        (
            "You can find it in [the plan](https://example.org/a \"the plan for the trip\") on your desk.",
            Some("You can find it in the plan on your desk."),
        ),
        (
            "This is still open for today.\n- milk and bread from the shop",
            Some("This is still open for today. milk and bread from the shop"),
        ),
        (
            "**The meeting with *Anna* is, as always, at three in the small room.** Bring the letters.",
            Some("The meeting with Anna is, as always, at three in the small room. Bring the letters."),
        ),
        (
            "There are three things on your list today\n- milk and bread from the shop\n- a call with the bank",
            Some("There are three things on your list today. milk and bread from the shop. a call with the bank"),
        ),
        (
            "The program on your desk stopped here\nat Object.run (main.js:12)",
            Some("The program on your desk stopped here"),
        ),
    ] {
        for letter_by_letter in [false, true] {
            for splitter in [
                SentenceSplitter::default(),
                SentenceSplitter::starting_early(),
                SentenceSplitter::growing(),
            ] {
                assert_eq!(
                    heard(splitter, answer, letter_by_letter),
                    words.unwrap_or(answer),
                    "letter by letter: {letter_by_letter}"
                );
            }
        }
    }
}

#[test]
fn row_1409_code_in_the_rest_of_a_line_is_not_announced() {
    let piece = |after| Piece {
        text: "`cargo test --workspace --all-features --locked`".to_owned(),
        goes_on: false,
        after,
    };
    assert_eq!(piece(After::Words).words(600), "", "words came before it");
    assert_eq!(piece(After::Lines).words(600), "", "lines came before it");
    assert_eq!(
        piece(After::Nothing).words(600),
        "Done. I updated the code."
    );
    let full_stop = Piece {
        text: "`cargo test --workspace --all-features --locked`.".to_owned(),
        ..piece(After::Words)
    };
    assert_eq!(full_stop.words(600), "", "only its full stop is left");
}

#[test]
fn row_2158_a_code_block_that_opens_after_other_words_is_left_out() {
    let answer = "Run this on your computer: ```sh\ncargo build --release\n```\nThen tell me.";
    for splitter in [
        SentenceSplitter::default,
        SentenceSplitter::starting_early,
        SentenceSplitter::growing,
    ] {
        let mut splitter = splitter();
        let mut pieces = splitter.pieces(&added("a", answer));
        pieces.extend(splitter.last_pieces());
        let heard: Vec<_> = pieces.iter().map(|piece| piece.words(600)).collect();
        assert_eq!(heard.join(" "), "Run this on your computer: Then tell me.");
    }
}

#[test]
fn row_2165_code_is_left_out_and_the_words_after_it_are_said() {
    for (answer, words) in [
        (
            "Run this:\n```sh\ncd app\n\ncargo build --release\n```\nThen tell me what you see.",
            "Run this: Then tell me what you see.",
        ),
        (
            "Here is the file:\n```yaml\nname: a\nserver:\n  host: b\n```\nIs that right? Then I go on.",
            "Here is the file: Is that right? Then I go on.",
        ),
        (
            "Look at this\n~~~\nOne. Two! `Three? and four\n```\nfive\n~~~\n\nIt begins tomorrow at 7:45.",
            "Look at this It begins tomorrow at 7:45.",
        ),
        (
            "```js\nlet a = 1;\n\nlet b = 2;\n```\nThat is all of it.",
            "That is all of it.",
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
        ("```\na: 1\n\nb: 2\n```", "Done. I updated the code."),
        ("\n\n```\na: 1\n```\n", "Done. I updated the code."),
    ] {
        for letter_by_letter in [false, true] {
            for splitter in [
                SentenceSplitter::default(),
                SentenceSplitter::starting_early(),
                SentenceSplitter::growing(),
            ] {
                assert_eq!(
                    heard(splitter, answer, letter_by_letter),
                    words,
                    "letter by letter: {letter_by_letter}"
                );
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

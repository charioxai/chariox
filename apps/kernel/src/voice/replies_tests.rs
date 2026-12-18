use super::{ReplyListeners, ReplyText, SentenceSplitter};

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

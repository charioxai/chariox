use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::DuplexStream;

use super::*;
use crate::calls::CallFuture;

/// Hears one word for each half second of sound.
struct Words;

impl CallTranscriber for Words {
    fn early_decode(&self) -> bool {
        true
    }

    fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
        let words = vec!["word"; sound.len() / (SECOND_OF_SOUND / 2)].join(" ");
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            Ok(words)
        })
    }
}

struct Broken;

impl CallTranscriber for Broken {
    fn transcribe_16khz_pcm<'a>(&'a self, _sound: &'a [u8]) -> CallFuture<'a, String> {
        Box::pin(async { Err(crate::voice::refuse("test", "no words", false)) })
    }
}

/// A microphone that hands out sound at the speed of speech: (loudness, milliseconds) after each other.
fn microphone(parts: &[(i16, u64)]) -> (DuplexStream, Arc<AtomicBool>) {
    let (mut writer, reader) = tokio::io::duplex(VAD_FRAME_BYTES);
    let parts = parts.to_vec();
    let stopped = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&stopped);
    tokio::spawn(async move {
        for (level, ms) in parts {
            for _ in 0..ms / 20 {
                let frame: Vec<u8> = (0..VAD_FRAME_BYTES / 2)
                    .flat_map(|i| (if i % 2 == 0 { level } else { -level }).to_le_bytes())
                    .collect();
                if writer.write_all(&frame).await.is_err() {
                    seen.store(true, Ordering::SeqCst);
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        std::future::pending::<()>().await;
    });
    (reader, stopped)
}

const ROOM: i16 = 12;
const VOICE: i16 = 4000;

async fn hear(
    parts: &[(i16, u64)],
    transcriber: Arc<dyn CallTranscriber>,
) -> (LockTalk, Vec<LockTalk>, Duration) {
    let shown = Mutex::new(Vec::new());
    let (reader, _) = microphone(parts);
    let started = Instant::now();
    let last = listen(reader, transcriber, None, |talk| {
        shown.lock().unwrap().push(talk)
    })
    .await;
    (last, shown.into_inner().unwrap(), started.elapsed())
}

#[tokio::test(start_paused = true)]
async fn the_screen_says_listening_at_once_and_shows_the_words_as_they_come() {
    let (reader, stopped) = microphone(&[(ROOM, 500), (VOICE, 3000), (ROOM, 5000)]);
    let shown = Arc::new(Mutex::new(Vec::new()));
    let (seen, microphone_off) = (Arc::clone(&shown), Arc::new(AtomicBool::new(false)));
    let started = Instant::now();
    let last = listen(reader, Arc::new(Words), None, |talk| {
        seen.lock().unwrap().push((talk, started.elapsed()));
    })
    .await;
    let took = started.elapsed();
    tokio::time::sleep(Duration::from_millis(40)).await;
    microphone_off.store(stopped.load(Ordering::SeqCst), Ordering::SeqCst);

    let shown = shown.lock().unwrap();
    assert_eq!(
        shown[0],
        (talk(LockTalkState::Listening, ""), Duration::ZERO)
    );
    assert!(
        shown
            .iter()
            .any(|(talk, at)| talk.state == LockTalkState::Listening
                && !talk.words.is_empty()
                && *at < Duration::from_millis(3000)),
        "words show while the person still speaks: {shown:?}"
    );
    assert_eq!(shown.last().unwrap().0.state, LockTalkState::Understanding);
    assert_eq!(last.state, LockTalkState::Heard);
    assert!(last.words.split(' ').count() >= 6, "{last:?}");
    // The sentence ends at 3.5 s. The pause counts after 1.2 s, and the words are ready by then.
    assert!(
        took < Duration::from_millis(4800),
        "the words came late: {took:?}"
    );
    assert!(microphone_off.load(Ordering::SeqCst));
}

/// Says how the voice compares, `after` a time.
struct Compared(Option<VoiceMatch>, Duration);

impl CallerVoiceCheck for Compared {
    fn compare(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
        assert!(speech.len() >= SECOND_OF_SOUND, "the whole sentence");
        let (result, after) = (self.0, self.1);
        Box::pin(async move {
            tokio::time::sleep(after).await;
            result.ok_or_else(|| crate::voice::refuse("test", "no comparison", false))
        })
    }
}

#[tokio::test(start_paused = true)]
async fn only_the_owners_voice_gets_its_words_through() {
    for (voice, state) in [
        (Some(VoiceMatch::Fits), LockTalkState::Heard),
        (Some(VoiceMatch::NotSure), LockTalkState::AnotherVoice),
        (Some(VoiceMatch::AnotherVoice), LockTalkState::AnotherVoice),
        (None, LockTalkState::Failed),
    ] {
        let (reader, _) = microphone(&[(ROOM, 500), (VOICE, 2000), (ROOM, 5000)]);
        let check = Arc::new(Compared(voice, Duration::from_millis(200)));
        let last = listen(reader, Arc::new(Words), Some(check), |_| {}).await;
        assert_eq!(last.state, state);
        assert_eq!(last.words.is_empty(), state != LockTalkState::Heard);
    }
}

/// Keeps how much sound each comparison got.
struct Counted(Mutex<Vec<usize>>);

impl CallerVoiceCheck for Counted {
    fn compare(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
        self.0.lock().unwrap().push(speech.len());
        Box::pin(async {
            tokio::time::sleep(Duration::from_millis(400)).await;
            Ok(VoiceMatch::Fits)
        })
    }
}

#[tokio::test(start_paused = true)]
async fn the_voice_check_runs_while_the_phone_still_waits_for_the_end() {
    let check = Arc::new(Counted(Mutex::default()));
    let (reader, _) = microphone(&[(ROOM, 500), (VOICE, 2000), (ROOM, 5000)]);
    let started = Instant::now();
    let last = listen(reader, Arc::new(Words), Some(check.clone()), |_| {}).await;
    assert_eq!(last.state, LockTalkState::Heard);
    let after_the_voice = started.elapsed() - Duration::from_millis(2500);
    assert!(
        after_the_voice < Duration::from_millis(1400),
        "{after_the_voice:?}"
    );
    assert_eq!(check.0.lock().unwrap().len(), 1);

    // Who goes on after a pause is compared again, with everything that was said in the first five seconds.
    let check = Arc::new(Counted(Mutex::default()));
    let (reader, _) = microphone(&[
        (ROOM, 500),
        (VOICE, 1500),
        (ROOM, 300),
        (VOICE, 1500),
        (ROOM, 5000),
    ]);
    let last = listen(reader, Arc::new(Words), Some(check.clone()), |_| {}).await;
    assert_eq!(last.state, LockTalkState::Heard);
    let sizes = check.0.lock().unwrap().clone();
    assert_eq!(sizes.len(), 2);
    assert!(sizes[1] >= sizes[0] + 3 * SECOND_OF_SOUND / 2, "{sizes:?}");
}

/// Notes when each comparison began and how much it was given. Each takes a time; the first one can fail.
struct Slow {
    started: Instant,
    takes: Duration,
    fails_first: bool,
    asked: Mutex<Vec<(Duration, usize)>>,
}

impl CallerVoiceCheck for Slow {
    fn compare(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
        let mut asked = self.asked.lock().unwrap();
        let (takes, fails) = (self.takes, self.fails_first && asked.is_empty());
        asked.push((self.started.elapsed(), speech.len()));
        Box::pin(async move {
            tokio::time::sleep(takes).await;
            if fails {
                return Err(crate::voice::refuse("test", "no comparison", true));
            }
            Ok(VoiceMatch::Fits)
        })
    }
}

async fn slowly_compared(
    takes: u64,
    fails_first: bool,
    parts: &[(i16, u64)],
) -> (LockTalk, Vec<(Duration, usize)>, Duration) {
    let check = Arc::new(Slow {
        started: Instant::now(),
        takes: Duration::from_millis(takes),
        fails_first,
        asked: Mutex::default(),
    });
    let (reader, _) = microphone(parts);
    let last = listen(reader, Arc::new(Words), Some(check.clone()), |_| {}).await;
    let asked = check.asked.lock().unwrap().clone();
    (last, asked, check.started.elapsed())
}

/// The sound before the voice does not count; the detector needs a moment to begin.
fn five_seconds_and_the_start(bytes: usize) -> bool {
    (5 * SECOND_OF_SOUND + PRE_ROLL / 2..=5 * SECOND_OF_SOUND + PRE_ROLL).contains(&bytes)
}

#[tokio::test(start_paused = true)]
async fn row_1409_the_first_five_seconds_say_whose_voice_it_is_while_the_person_still_speaks() {
    let long = [
        (ROOM, 500),
        (VOICE, 9000),
        (ROOM, 400),
        (VOICE, 2000),
        (ROOM, 5000),
    ];
    let (last, asked, took) = slowly_compared(3000, false, &long).await;
    assert_eq!(last.state, LockTalkState::Heard);
    // Once, without a pause, and never again.
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(five_seconds_and_the_start(asked[0].1), "{asked:?}");
    assert!(asked[0].0 < Duration::from_millis(5700), "{asked:?}");
    // The person ends at 11.9 s and the pause counts after 1.2 s: nothing waits for the voice.
    assert!(took < Duration::from_millis(13_300), "{took:?}");
}

#[tokio::test(start_paused = true)]
async fn row_1409_a_voice_check_waits_for_the_one_before_it() {
    let pauses = [
        (ROOM, 500),
        (VOICE, 1000),
        (ROOM, 300),
        (VOICE, 700),
        (ROOM, 300),
        (VOICE, 700),
        (ROOM, 5000),
    ];
    let (last, asked, _) = slowly_compared(1500, false, &pauses).await;
    assert_eq!(last.state, LockTalkState::Heard);
    // The second pause passes while the first check works; the last one is compared as a whole.
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(
        asked[1].0 >= asked[0].0 + Duration::from_millis(1500),
        "{asked:?}"
    );
    assert!(asked[1].1 >= 3 * SECOND_OF_SOUND, "{asked:?}");
}

#[tokio::test(start_paused = true)]
async fn row_1409_a_voice_check_that_failed_while_the_person_spoke_is_made_again() {
    let long = [(ROOM, 500), (VOICE, 7000), (ROOM, 5000)];
    let (last, asked, _) = slowly_compared(300, true, &long).await;
    assert_eq!(last.state, LockTalkState::Heard);
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(
        asked
            .iter()
            .all(|(_, bytes)| five_seconds_and_the_start(*bytes)),
        "{asked:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn row_1409_pauses_do_not_count_as_the_voice_that_is_compared() {
    let hesitating = [
        (ROOM, 500),
        (VOICE, 1000),
        (ROOM, 1000),
        (VOICE, 1000),
        (ROOM, 1000),
        (VOICE, 5000),
        (ROOM, 5000),
    ];
    let (last, asked, _) = slowly_compared(200, false, &hesitating).await;
    assert_eq!(last.state, LockTalkState::Heard);
    // The two pauses are 2 s of sound; 0.4 s of them count as speech.
    let (_, bytes) = *asked.last().unwrap();
    assert!(
        five_seconds_and_the_start(bytes - 8 * SECOND_OF_SOUND / 5),
        "{asked:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn row_1409_silence_alone_is_no_reason_to_compare_the_voice_again() {
    // The first ends before 5 s of sound, the second before 5 s of speech.
    for voice in [4400, 4860] {
        let ends_just_before = [(ROOM, 500), (VOICE, voice), (ROOM, 5000)];
        let (last, asked, _) = slowly_compared(100, false, &ends_just_before).await;
        assert_eq!(last.state, LockTalkState::Heard);
        assert_eq!(asked.len(), 1, "{voice} ms: {asked:?}");
    }
}

/// Fails once, as soon as it has heard this much.
struct FailsOnce(usize, AtomicBool);

impl CallTranscriber for FailsOnce {
    fn early_decode(&self) -> bool {
        true
    }

    fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
        if sound.len() > self.0 && !self.1.swap(true, Ordering::SeqCst) {
            return Broken.transcribe_16khz_pcm(sound);
        }
        Words.transcribe_16khz_pcm(sound)
    }
}

#[tokio::test(start_paused = true)]
async fn words_that_fail_in_the_last_pause_are_worked_out_again() {
    let (last, _, _) = hear(
        &[(ROOM, 500), (VOICE, 2500), (ROOM, 5000)],
        Arc::new(FailsOnce(5 * SECOND_OF_SOUND / 2, AtomicBool::new(false))),
    )
    .await;
    assert_eq!(last.state, LockTalkState::Heard);
    assert!(last.words.split(' ').count() >= 5, "{}", last.words);
}

/// Hears the same words in whatever was said, once it is longer than a second.
struct Sentence(&'static str);

impl CallTranscriber for Sentence {
    fn early_decode(&self) -> bool {
        true
    }

    fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
        let words = if sound.len() < SECOND_OF_SOUND {
            ""
        } else {
            self.0
        };
        Box::pin(async move { Ok(words.to_owned()) })
    }
}

/// How long the phone waited after the last sound of a voice.
async fn waited(before: &[(i16, u64)], words: &'static str) -> Duration {
    let spoken: u64 = before.iter().map(|(_, ms)| ms).sum();
    let mut parts = before.to_vec();
    parts.push((ROOM, 5000));
    let (last, _, took) = hear(&parts, Arc::new(Sentence(words))).await;
    assert_eq!(
        (last.state, last.words.as_str()),
        (LockTalkState::Heard, words)
    );
    took.checked_sub(Duration::from_millis(spoken))
        .expect("the phone stopped listening while the person still spoke")
}

#[tokio::test(start_paused = true)]
async fn a_short_finished_request_ends_soon_and_everything_else_gets_time_to_breathe() {
    let soon = Duration::from_millis(480)..Duration::from_millis(600);
    let later = Duration::from_millis(1180)..Duration::from_millis(1400);
    let short = [(ROOM, 500), (VOICE, 1500)];
    let long = [(ROOM, 500), (VOICE, 4000)];
    let wait = waited(&short, "Add milk to my list.").await;
    assert!(soon.contains(&wait), "{wait:?}");
    for (said, words) in [
        (&short, "Add milk to my list and"),
        (&short, "Well."),
        (&long, "I was thinking about the milk."),
    ] {
        let wait = waited(said, words).await;
        assert!(later.contains(&wait), "{words}: {wait:?}");
    }
    // A breath of a second in an unfinished sentence, and in a long request also after a full stop.
    let breath = [(ROOM, 500), (VOICE, 1500), (ROOM, 1000), (VOICE, 1500)];
    let wait = waited(&breath, "Add milk to my list and").await;
    assert!(later.contains(&wait), "{wait:?}");
    let breath = [(ROOM, 500), (VOICE, 4000), (ROOM, 1000), (VOICE, 1500)];
    let wait = waited(&breath, "I was thinking about the milk.").await;
    assert!(later.contains(&wait), "{wait:?}");
}

#[tokio::test(start_paused = true)]
async fn the_log_has_the_times_and_never_the_words() {
    let log = crate::logging::capture::start();
    let (last, _, _) = hear(&[(ROOM, 500), (VOICE, 2000), (ROOM, 5000)], Arc::new(Words)).await;
    assert!(last.words.contains("word"));
    let lines = log.records().join("\n");
    assert!(
        lines.contains("end_noticed_ms") && lines.contains("words_ready_ms"),
        "{lines}"
    );
    assert!(!lines.contains(&last.words), "{lines}");
}

#[tokio::test(start_paused = true)]
async fn the_level_sign_answers_a_voice_within_100_ms_and_rests_in_silence() {
    let (reader, _) = microphone(&[(ROOM, 600), (VOICE, 1500), (ROOM, 5000)]);
    let shown = Mutex::new(Vec::new());
    let started = Instant::now();
    let last = listen(reader, Arc::new(Words), None, |talk| {
        shown.lock().unwrap().push((talk, started.elapsed()));
    })
    .await;
    let shown = shown.into_inner().unwrap();
    let voice_at = Duration::from_millis(600);
    assert!(
        shown
            .iter()
            .all(|(talk, at)| *at >= voice_at || talk.levels.is_empty()),
        "silence moves nothing"
    );
    let (first, at) = shown
        .iter()
        .find(|(talk, _)| !talk.levels.is_empty())
        .expect("the sign moves");
    assert!(*at <= voice_at + Duration::from_millis(100), "{at:?}");
    assert_eq!(first.levels.len(), BARS);
    assert!(first.levels[BARS - 1] > 0 && first.levels[..BARS - 1].iter().all(|level| *level == 0));
    assert!(last.levels.is_empty(), "the microphone is off");
}

#[tokio::test(start_paused = true)]
async fn a_press_in_a_pocket_turns_the_microphone_off_again() {
    let (last, _, took) = hear(&[(ROOM, 60_000)], Arc::new(Words)).await;
    assert_eq!(last.state, LockTalkState::NothingHeard);
    assert!(
        took <= NOBODY_SPEAKS + Duration::from_millis(40),
        "{took:?}"
    );

    // A knock is no sentence and does not keep it on.
    let (last, _, took) = hear(
        &[(ROOM, 1000), (VOICE, 120), (ROOM, 60_000)],
        Arc::new(Words),
    )
    .await;
    assert_eq!(last.state, LockTalkState::NothingHeard);
    assert!(
        took <= NOBODY_SPEAKS + Duration::from_millis(40),
        "{took:?}"
    );

    let (last, _, _) = hear(&[(0, 60_000)], Arc::new(Words)).await;
    assert_eq!(
        last.state,
        LockTalkState::NoMicrophone,
        "a muted microphone"
    );
}

#[tokio::test(start_paused = true)]
async fn a_loud_place_ends_at_the_longest_recording() {
    // Loud and quiet in turn, so that it never counts as steady noise and never as a pause.
    let loud: Vec<(i16, u64)> = (0..400).flat_map(|_| [(VOICE, 200), (900, 100)]).collect();
    let mut parts = vec![(ROOM, 500)];
    parts.extend(loud);
    let (last, _, took) = hear(&parts, Arc::new(Words)).await;
    assert_eq!(last.state, LockTalkState::Heard);
    assert!(
        took >= LONGEST && took < LONGEST + Duration::from_millis(400),
        "{took:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_recorder_that_ends_and_words_that_fail_are_said_plainly() {
    let ended = listen(tokio::io::empty(), Arc::new(Words), None, |_| {}).await;
    assert_eq!(ended.state, LockTalkState::NoMicrophone);
    let (last, _, _) = hear(
        &[(ROOM, 500), (VOICE, 2000), (ROOM, 5000)],
        Arc::new(Broken),
    )
    .await;
    assert_eq!(last, talk(LockTalkState::Failed, ""));
}

/// The detector takes it for a voice; it has no words.
const MUSIC: i16 = 3000;

/// Works like a phone: on one piece of sound after the other, for as long as measured there, and also when nobody waits
/// for it any more. Hears the loudness of each part, and like the real recogniser nothing in a piece that begins or ends
/// in the middle of speech.
#[derive(Default)]
struct Phone {
    works: Arc<tokio::sync::Mutex<()>>,
    /// How much sound each piece had, in milliseconds.
    pieces: Mutex<Vec<usize>>,
    fails: Option<usize>,
    /// These pieces come back without words, though somebody spoke in them.
    deaf: Vec<usize>,
    /// Without the speech library: the small recogniser works once, at the end.
    small: bool,
}

impl CallTranscriber for Phone {
    fn early_decode(&self) -> bool {
        !self.small
    }

    fn decodes_slowly(&self) -> bool {
        true
    }

    fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
        let ms = sound.len() * 1000 / SECOND_OF_SOUND;
        let mut pieces = self.pieces.lock().unwrap();
        let fails = self.fails == Some(pieces.len());
        pieces.push(ms);
        let mut said: Vec<i16> = Vec::new();
        for frame in sound.as_chunks::<VAD_FRAME_BYTES>().0 {
            let level = i16::from_le_bytes([frame[0], frame[1]]).abs();
            if level > 1000 && level != MUSIC && said.last() != Some(&level) {
                said.push(level);
            }
        }
        let moment = SECOND_OF_SOUND / 10;
        let abrupt = [&sound[..moment], &sound[sound.len() - moment..]]
            .iter()
            .any(|edge| {
                edge.as_chunks::<2>()
                    .0
                    .iter()
                    .any(|sample| i16::from_le_bytes(*sample).abs() > 1000)
            });
        if abrupt {
            said.clear();
        }
        if self.deaf.contains(&(pieces.len() - 1)) {
            said.clear();
        }
        let words = said.iter().map(i16::to_string).collect::<Vec<_>>();
        let works = Arc::clone(&self.works);
        let work = tokio::spawn(async move {
            let _one_at_a_time = works.lock().await;
            tokio::time::sleep(Duration::from_millis(280 + ms as u64 * 62 / 100)).await;
        });
        Box::pin(async move {
            work.await.unwrap();
            if fails {
                return Err(crate::voice::refuse("test", "no words", true));
            }
            Ok(words.join(" "))
        })
    }
}

/// What a phone understood, the pieces it worked on, and how long after the last sound of a voice it was done.
async fn on_a_phone(
    parts: &[(i16, u64)],
    fails: Option<usize>,
) -> (LockTalk, Vec<LockTalk>, Vec<usize>, Duration) {
    let spoken: u64 = parts.iter().map(|(_, ms)| ms).sum();
    let mut parts = parts.to_vec();
    parts.push((ROOM, 5000));
    let phone = Arc::new(Phone {
        fails,
        ..Phone::default()
    });
    let (last, shown, took) = hear(&parts, phone.clone()).await;
    let pieces = phone.pieces.lock().unwrap().clone();
    (last, shown, pieces, took - Duration::from_millis(spoken))
}

/// So many words without a breath, each 400 ms long and with its own loudness, and 60 ms between them.
fn spoken(first: i16, words: i16) -> Vec<(i16, u64)> {
    (first..first + words)
        .flat_map(|word| [(word, 400), (ROOM, 60)])
        .collect()
}

fn heard(words: std::ops::Range<i16>) -> String {
    words
        .map(|word| word.to_string())
        .collect::<Vec<_>>()
        .join(" ")
}

fn after_a_moment(parts: &[Vec<(i16, u64)>]) -> Vec<(i16, u64)> {
    [vec![(ROOM, 500)], parts.concat()].concat()
}

#[tokio::test(start_paused = true)]
async fn a_phone_works_out_a_short_question_once_and_starts_at_its_end() {
    let (last, _, pieces, wait) = on_a_phone(&after_a_moment(&[spoken(4000, 5)]), None).await;
    assert_eq!(
        (last.state, last.words),
        (LockTalkState::Heard, heard(4000..4005))
    );
    assert_eq!(pieces.len(), 1, "{pieces:?}");
    assert!(wait < Duration::from_millis(2400), "{wait:?}");
}

#[tokio::test(start_paused = true)]
async fn row_1409_a_phone_cuts_no_speech_that_ends_within_five_seconds() {
    let (last, _, pieces, _) = on_a_phone(&after_a_moment(&[spoken(4000, 9)]), None).await;
    assert_eq!(last.words, heard(4000..4009));
    assert_eq!(pieces.len(), 1, "{pieces:?}");
}

#[tokio::test(start_paused = true)]
async fn a_phone_works_out_only_what_followed_a_breath() {
    let breath = vec![(ROOM, 400)];
    let long = after_a_moment(&[
        spoken(4000, 6),
        breath.clone(),
        spoken(4006, 5),
        breath,
        spoken(4011, 5),
    ]);
    let (last, shown, pieces, wait) = on_a_phone(&long, None).await;
    assert_eq!(
        (last.state, last.words),
        (LockTalkState::Heard, heard(4000..4016))
    );
    for words in [heard(4000..4006), heard(4000..4011)] {
        assert!(
            shown
                .iter()
                .any(|talk| talk.state == LockTalkState::Listening && talk.words == words),
            "{words}: {shown:?}"
        );
    }
    assert_eq!(pieces.len(), 3, "{pieces:?}");
    assert!(pieces.iter().all(|ms| *ms < 3500), "{pieces:?}");
    assert!(wait < Duration::from_millis(2600), "{wait:?}");
}

#[tokio::test(start_paused = true)]
async fn a_phone_shows_new_words_every_nine_seconds_without_a_breath_and_takes_none_back() {
    let mut parts = after_a_moment(&[spoken(4000, 50)]);
    parts.push((ROOM, 5000));
    let (reader, _) = microphone(&parts);
    let shown = Mutex::new(Vec::new());
    let started = Instant::now();
    let last = listen(reader, Arc::new(Phone::default()), None, |talk| {
        shown.lock().unwrap().push((talk.words, started.elapsed()));
    })
    .await;
    // No word is cut in two, lost or said twice.
    assert_eq!(last.words, heard(4000..4050));
    let mut before = (String::new(), Duration::from_millis(500));
    let mut news = 0;
    for (words, at) in shown.into_inner().unwrap() {
        assert!(words.starts_with(&before.0), "{} became {words}", before.0);
        if words != before.0 {
            assert!(at - before.1 < Duration::from_secs(9), "{at:?}: {words}");
            before = (words, at);
            news += 1;
        }
    }
    assert!(news >= 4, "{news}");
    let end = Duration::from_millis(500 + 50 * 460);
    let wait = started.elapsed() - end;
    // 0.1 s of it for the silence at the cuts.
    assert!(wait < Duration::from_millis(4000), "{wait:?}");
}

#[tokio::test(start_paused = true)]
async fn a_phone_that_still_works_on_an_earlier_piece_loses_no_words() {
    let breath = vec![(ROOM, 300)];
    // The end comes while the piece before the breath, or before a cut, is still worked on.
    let quick = after_a_moment(&[spoken(4000, 6), breath.clone(), spoken(4006, 2)]);
    let cut = after_a_moment(&[spoken(4000, 12)]);
    for (parts, words) in [(&quick, 8), (&cut, 12)] {
        let (last, _, pieces, wait) = on_a_phone(parts, None).await;
        assert_eq!(last.words, heard(4000..4000 + words));
        assert_eq!(pieces.len(), 2, "{pieces:?}");
        assert!(wait < Duration::from_millis(4300), "{wait:?}");
    }
    // A piece without an answer is worked out again, together with what followed.
    let slow = after_a_moment(&[spoken(4000, 6), vec![(ROOM, 1000)], spoken(4006, 7)]);
    for (parts, words) in [(&quick, 8), (&cut, 12), (&slow, 13)] {
        for fails in [0, 1] {
            let (last, _, pieces, _) = on_a_phone(parts, Some(fails)).await;
            if last.state == LockTalkState::Failed {
                assert_eq!(
                    fails + 1,
                    pieces.len(),
                    "only the last piece may fail for good"
                );
                continue;
            }
            assert_eq!(last.words, heard(4000..4000 + words), "{fails}: {pieces:?}");
        }
    }
    // A short start is no reason to cut.
    let start = after_a_moment(&[spoken(4000, 2), vec![(ROOM, 400)], spoken(4002, 2)]);
    let (last, _, pieces, _) = on_a_phone(&start, None).await;
    assert_eq!(last.words, heard(4000..4004));
    assert!(*pieces.last().unwrap() > 2000, "{pieces:?}");
}

#[tokio::test(start_paused = true)]
async fn row_1409_a_piece_without_words_is_worked_out_again_with_more_sound() {
    // Cut while the person speaks on, and ended while the last piece is, or is not yet, worked on.
    for words in [12, 13, 14, 16, 24] {
        for deaf in 0..4 {
            let phone = Arc::new(Phone {
                deaf: vec![deaf],
                ..Phone::default()
            });
            let mut parts = after_a_moment(&[spoken(4000, words)]);
            parts.push((ROOM, 5000));
            let (last, _, _) = hear(&parts, phone.clone()).await;
            let pieces = phone.pieces.lock().unwrap().clone();
            assert_eq!(
                last.words,
                heard(4000..4000 + words),
                "{deaf} of {pieces:?}"
            );
            assert!(pieces.iter().all(|ms| *ms < 11_000), "{pieces:?}");
        }
    }
    // What was worked out again once is long; it is not taken again for an end without words.
    for words in 17..27 {
        let phone = Arc::new(Phone {
            deaf: vec![0, 2],
            ..Phone::default()
        });
        let mut parts = after_a_moment(&[spoken(4000, words)]);
        parts.push((ROOM, 5000));
        hear(&parts, phone.clone()).await;
        let pieces = phone.pieces.lock().unwrap().clone();
        assert!(pieces.iter().all(|ms| *ms < 11_600), "{pieces:?}");
    }
    // A word that is not understood is not worked on twice; the phone is done with it before the pause ends.
    let phone = Arc::new(Phone {
        deaf: vec![0],
        ..Phone::default()
    });
    let short = [(ROOM, 500), (4000, 340), (ROOM, 5000)];
    let (last, _, _) = hear(&short, phone.clone()).await;
    assert_eq!(last.state, LockTalkState::NothingHeard);
    assert_eq!(phone.pieces.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn row_1409_music_after_a_question_does_not_delay_its_words() {
    // Up to the longest recording.
    for seconds in 2..=26 {
        let mut parts = after_a_moment(&[spoken(4000, 6)]);
        parts.extend((0..seconds * 10 / 3).flat_map(|_| [(MUSIC, 200), (900, 100)]));
        let (last, _, pieces, wait) = on_a_phone(&parts, None).await;
        assert_eq!(last.words, heard(4000..4006), "{seconds} s: {pieces:?}");
        // Once more with the piece before it, in case somebody spoke; after longer music not even that.
        let limit = if seconds < 13 { 9200 } else { 5100 };
        assert!(
            wait < Duration::from_millis(limit),
            "{seconds} s: {wait:?} {pieces:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn row_1409_words_that_were_understood_stay_when_the_end_has_none() {
    // The last piece, and the same once more with the one before it.
    for (deaf, fails) in [(vec![1, 2], None), (vec![1], Some(2))] {
        let phone = Arc::new(Phone {
            deaf,
            fails,
            ..Phone::default()
        });
        let mut parts = after_a_moment(&[spoken(4000, 14)]);
        parts.push((ROOM, 5000));
        let (last, _, _) = hear(&parts, phone.clone()).await;
        let pieces = phone.pieces.lock().unwrap().clone();
        assert_eq!((last.state, pieces.len()), (LockTalkState::Heard, 3));
        assert!(last.words.starts_with(&heard(4000..4005)), "{}", last.words);
    }
}

#[tokio::test(start_paused = true)]
async fn a_phone_does_not_take_a_short_gap_for_a_breath() {
    // Long enough to be cut at a breath, too short to be cut without one.
    let gap = after_a_moment(&[spoken(4000, 4), vec![(ROOM, 140)], spoken(4004, 2)]);
    let (last, _, pieces, _) = on_a_phone(&gap, None).await;
    assert_eq!(last.words, heard(4000..4006));
    assert_eq!(pieces.len(), 1, "{pieces:?}");
}

#[tokio::test(start_paused = true)]
async fn a_phone_without_the_speech_library_works_once_at_the_end() {
    let mut parts = after_a_moment(&[spoken(4000, 6), vec![(ROOM, 400)], spoken(4006, 20)]);
    parts.push((ROOM, 5000));
    let phone = Arc::new(Phone {
        small: true,
        ..Phone::default()
    });
    let (last, _, _) = hear(&parts, phone.clone()).await;
    assert_eq!(last.words, heard(4000..4026));
    let pieces = phone.pieces.lock().unwrap().clone();
    assert_eq!(pieces.len(), 1, "{pieces:?}");
}

fn files(dir: &Path, into: &mut BTreeSet<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, into);
        }
        into.insert(path);
    }
}

#[tokio::test]
async fn stopping_ends_the_recorder_and_leaves_no_sound_behind() {
    use std::os::unix::fs::PermissionsExt as _;
    let temp = crate::test_temp_dir::TestTempDir::new("press-to-talk");
    let recorder = temp.path().join("pw-record");
    let (pid, arguments) = (temp.path().join("pid"), temp.path().join("arguments"));
    std::fs::write(
        &recorder,
        format!(
            "#!/bin/sh\necho \"$@\" > {}\necho $$ > {}\nexec cat /dev/urandom\n",
            arguments.display(),
            pid.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&recorder, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(&pid, "").unwrap();
    std::fs::write(&arguments, "").unwrap();
    let mut before = BTreeSet::new();
    files(temp.path(), &mut before);

    let sound = record(&recorder, temp.path()).unwrap();
    let listening = tokio::spawn(listen(sound, Arc::new(Words), None, |_| {}));
    let process = loop {
        tokio::time::sleep(Duration::from_millis(20)).await;
        if let Ok(process) = std::fs::read_to_string(&pid).unwrap().trim().parse::<u32>() {
            break process;
        }
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(Path::new(&format!("/proc/{process}")).exists());
    listening.abort();
    let _ = listening.await;
    for _ in 0..100 {
        if !Path::new(&format!("/proc/{process}")).exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        !Path::new(&format!("/proc/{process}")).exists(),
        "the recorder still runs"
    );
    // The recorder writes to its output only, and nothing here keeps what it said.
    assert!(std::fs::read_to_string(&arguments)
        .unwrap()
        .trim()
        .ends_with(" -"));
    let mut after = BTreeSet::new();
    files(temp.path(), &mut after);
    assert_eq!(before, after);
}

#[tokio::test]
async fn the_answer_is_said_piece_by_piece_and_the_player_is_waited_for() {
    use std::os::unix::fs::PermissionsExt as _;
    let temp = crate::test_support::TestTempDir::new("press-to-talk-speaker");
    let (player, heard) = (temp.path().join("pw-play"), temp.path().join("heard"));
    std::fs::write(
        &player,
        format!(
            "#!/bin/sh\nprintf '%s ' \"$@\" > '{0}.args'\ncat > '{0}.part'\nmv '{0}.part' '{0}'\n",
            heard.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&player, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut speaker = Speaker::start(&player, temp.path(), 22_050).unwrap();
    speaker.say(&[1, 2]).await.unwrap();
    speaker.say(&[3, 4]).await.unwrap();
    assert!(!heard.exists(), "it still waits for more");
    speaker.finish().await;
    assert_eq!(std::fs::read(&heard).unwrap(), [1, 2, 3, 4]);
    let args = std::fs::read_to_string(temp.path().join("heard.args")).unwrap();
    assert!(
        args.contains("--raw --rate 22050 --channels 1 --format s16"),
        "{args}"
    );
}

/// A player that takes no sound, or takes it and never ends.
async fn hangs(takes: &str, sound: usize) {
    use std::os::unix::fs::PermissionsExt as _;
    let temp = crate::test_support::TestTempDir::new("press-to-talk-hanging-player");
    let (player, number) = (temp.path().join("pw-play"), temp.path().join("number"));
    let script = format!(
        "#!/bin/sh\necho $$ > '{0}.n'; mv '{0}.n' '{0}'\n{takes} exec sleep 600\n",
        number.display()
    );
    std::fs::write(&player, script).unwrap();
    std::fs::set_permissions(&player, std::fs::Permissions::from_mode(0o755)).unwrap();
    // 400 000 bytes last 0.4 s here and do not fit into the pipe.
    let mut speaker = Speaker::start(&player, temp.path(), 500_000).unwrap();
    while !number.exists() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let process = std::fs::read_to_string(&number).unwrap().trim().to_owned();
    let started = std::time::Instant::now();
    let given = speaker.say(&vec![0; sound]).await;
    assert_eq!(given.is_ok(), sound == 2_000);
    speaker.finish().await;
    let waited = started.elapsed();
    assert!(
        waited > PLAYER_LATE && waited < PLAYER_LATE * 2,
        "{takes}{sound}: {waited:?}"
    );
    let runs = || {
        std::fs::read_to_string(format!("/proc/{process}/stat"))
            .is_ok_and(|stat| !stat.contains(") Z "))
    };
    for _ in 0..100 {
        if !runs() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!runs(), "the player still runs");
}

#[tokio::test]
async fn a_player_that_hangs_is_ended_and_nobody_waits_for_it() {
    tokio::join!(
        hangs("cat > /dev/null;", 2_000),
        hangs("", 2_000),
        hangs("", 400_000)
    );
}

#[tokio::test(start_paused = true)]
async fn row_2557_ends_after_foreground_speaker_stops_despite_background_talkers_and_cuts_their_words(
) {
    struct CaptureStt {
        seen_pcm: Mutex<Vec<Vec<u8>>>,
    }
    impl CallTranscriber for CaptureStt {
        fn early_decode(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            self.seen_pcm.lock().unwrap().push(sound.to_vec());
            Box::pin(async { Ok("What is the capital of Norway?".to_owned()) })
        }
    }

    // Background talkers fluctuating between -44 dBFS (amp 206) and -39 dBFS (amp 367),
    // 13 to 18 dB below the foreground owner at -27 dBFS (amp 1463).
    // 1.6 s background chatter before the owner starts -> 2.0 s owner -> 12.0 s background chatter.
    let mut parts: Vec<(i16, u64)> = Vec::new();
    for i in 0..8 {
        parts.push((if i % 2 == 0 { 220 } else { 340 }, 200));
    }
    parts.push((1463, 2_000));
    for i in 0..60 {
        parts.push((if i % 3 == 0 { 350 } else { 220 }, 200));
    }

    let stt = Arc::new(CaptureStt {
        seen_pcm: Mutex::new(Vec::new()),
    });
    let (last, _, elapsed) = hear(&parts, stt.clone()).await;
    assert_eq!(last.state, LockTalkState::Heard);

    // Owner finishes at t = 3.6 s; listening must end ~1.2 s later (well under 6 s total),
    // NOT run to the 30 s LONGEST cap.
    assert!(
        elapsed < Duration::from_secs(6),
        "listening must end after the foreground speaker stops, not hang to 30 s (elapsed={elapsed:?})"
    );

    // Leading and trailing background chatter must be trimmed from the PCM sent to STT:
    // 2.0 s owner + <= 0.4 s lead + <= 0.4 s tail <= 3.0 s total.
    let captured = stt.seen_pcm.lock().unwrap();
    let final_pcm = captured.last().expect("final STT pass must run");
    let captured_secs = final_pcm.len() as f64 / SECOND_OF_SOUND as f64;
    assert!(
        (1.9..=3.1).contains(&captured_secs),
        "STT audio must keep the 2.0 s foreground speaker while cutting leading/trailing background chatter (got {captured_secs:.2}s)"
    );
}

#[tokio::test(start_paused = true)]
async fn row_2557_discards_early_decoded_pre_owner_chatter_and_keeps_fading_tail_and_quiet_1m() {
    struct LabelByLevelStt {
        seen_pcm: Mutex<Vec<Vec<u8>>>,
    }
    impl CallTranscriber for LabelByLevelStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            self.seen_pcm.lock().unwrap().push(sound.to_vec());
            let has_bg_only = sound
                .as_chunks::<VAD_FRAME_BYTES>()
                .0
                .iter()
                .all(|f| pcm16_rms_dbfs(f) < -33.0);
            let text = if has_bg_only {
                "background chatter".to_owned()
            } else {
                "owner request".to_owned()
            };
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(40)).await;
                Ok(text)
            })
        }
    }

    // 1. Pre-owner chatter triggers early decode before the -27 dBFS owner begins; final words
    // must contain only the foreground speaker and exclude pre-owner chatter.
    let mut parts: Vec<(i16, u64)> = vec![(340, 1_400), (1463, 2_000), (340, 4_000)];
    let stt = Arc::new(LabelByLevelStt {
        seen_pcm: Mutex::new(Vec::new()),
    });
    let (last, _, elapsed) = hear(&parts, stt.clone()).await;
    assert_eq!(last.state, LockTalkState::Heard);
    assert_eq!(last.words, "owner request");
    assert!(elapsed < Duration::from_secs(6), "elapsed={elapsed:?}");

    // 2. Speaker who fades -8 dB at the end of a sentence + 0.8 s hesitation keeps all speech.
    parts = vec![
        (ROOM, 400),
        (1463, 1_200),
        (ROOM, 800),
        (1463, 600),
        (580, 1_000), // -35 dBFS (-8 dB below -27 dBFS)
        (ROOM, 3_000),
    ];
    let stt_fade = Arc::new(LabelByLevelStt {
        seen_pcm: Mutex::new(Vec::new()),
    });
    let (last_fade, _, elapsed_fade) = hear(&parts, stt_fade.clone()).await;
    assert_eq!(last_fade.state, LockTalkState::Heard);
    assert!(
        elapsed_fade >= Duration::from_millis(4_600),
        "fading tail + hesitation must not cut off early (elapsed={elapsed_fade:?})"
    );

    // 3. Quiet 1 m speaker (-45 dBFS, amp 184) in quiet room still works identically.
    let stt_quiet = Arc::new(LabelByLevelStt {
        seen_pcm: Mutex::new(Vec::new()),
    });
    let (last_quiet, _, _) = hear(&[(ROOM, 500), (184, 2_000), (ROOM, 3_000)], stt_quiet).await;
    assert_eq!(last_quiet.state, LockTalkState::Heard);
}

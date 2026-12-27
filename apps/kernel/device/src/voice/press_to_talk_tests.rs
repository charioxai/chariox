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

fn stream_pcm(pcm: Vec<u8>) -> DuplexStream {
    let (mut writer, reader) = tokio::io::duplex(VAD_FRAME_BYTES * 4);
    tokio::spawn(async move {
        for frame in pcm.chunks(VAD_FRAME_BYTES) {
            if writer.write_all(frame).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        std::future::pending::<()>().await;
    });
    reader
}

struct Rng64(u64);

impl Rng64 {
    fn next_unit(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        ((x >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0
    }
}

/// Generates realistic Mic1 room background: DC offset + 50 Hz mains hum at `dc_hum_db`
/// combined with 1/f pink voice-band room noise at `voice_noise_db`.
fn mic1_room_samples(n_samples: usize, dc_hum_db: f64, voice_noise_db: f64, seed: u64) -> Vec<f64> {
    let mut rng = Rng64(seed.max(1));
    let (mut b0, mut b1) = (0.0_f64, 0.0_f64);
    let mut pink = Vec::with_capacity(n_samples);
    for _ in 0..n_samples {
        let w = rng.next_unit();
        b0 = 0.99 * b0 + w * 0.05;
        b1 = 0.85 * b1 + w * 0.15;
        pink.push(b0 + b1 + w * 0.1);
    }
    let pink_rms = (pink.iter().map(|v| v * v).sum::<f64>() / n_samples.max(1) as f64).sqrt();
    let pink_scale = (10.0_f64.powf(voice_noise_db / 20.0) * 32_768.0) / pink_rms.max(1e-9);
    let hum_amp = 10.0_f64.powf(dc_hum_db / 20.0) * 32_768.0;
    let sr = 16_000.0_f64;
    pink.into_iter()
        .enumerate()
        .map(|(i, p)| {
            let hum =
                hum_amp * (0.7 + 0.7 * (2.0 * std::f64::consts::PI * 50.0 * i as f64 / sr).sin());
            hum + p * pink_scale
        })
        .collect()
}

/// Generates a modulated voice-band speech cadence (multi-syllable formants 350/900/1800 Hz
/// with realistic syllable envelopes and brief inter-word gaps) scaled to `peak_frame_db` RMS.
fn modulated_speech_samples(duration_ms: usize, peak_frame_db: f64, syllable_hz: f64) -> Vec<f64> {
    let n = duration_ms * 16;
    let sr = 16_000.0_f64;
    let raw: Vec<f64> = (0..n)
        .map(|i| {
            let t = i as f64 / sr;
            // Brief ~180 ms inter-word gap every 0.85 s, syllable modulation at syllable_hz.
            let word_phase = t % 0.85;
            let word_env = if word_phase > 0.67 { 0.08 } else { 1.0 };
            let syl = 0.55 + 0.45 * (2.0 * std::f64::consts::PI * syllable_hz * t).sin();
            let carrier = 0.55 * (2.0 * std::f64::consts::PI * 350.0 * t).sin()
                + 0.30 * (2.0 * std::f64::consts::PI * 920.0 * t).sin()
                + 0.15 * (2.0 * std::f64::consts::PI * 1850.0 * t).sin();
            word_env * syl * carrier
        })
        .collect();
    let max_rms = raw
        .as_chunks::<320>()
        .0
        .iter()
        .map(|ch| (ch.iter().map(|s| s * s).sum::<f64>() / 320.0).sqrt())
        .fold(0.0_f64, f64::max);
    let gain = (10.0_f64.powf(peak_frame_db / 20.0) * 32_768.0) / max_rms.max(1e-9);
    raw.into_iter().map(|s| s * gain).collect()
}

fn samples_to_pcm16(samples: &[f64]) -> Vec<u8> {
    let mut pcm = Vec::with_capacity(samples.len() * 2);
    for &v in samples {
        let s = v.round().clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        pcm.extend_from_slice(&s.to_le_bytes());
    }
    pcm
}

fn scale_peak_20ms(samples: &[f64], target_db: f64) -> Vec<f64> {
    let max_rms = samples
        .as_chunks::<320>()
        .0
        .iter()
        .map(|ch| (ch.iter().map(|s| s * s).sum::<f64>() / 320.0).sqrt())
        .fold(0.0_f64, f64::max);
    if max_rms <= 0.0 {
        return samples.to_vec();
    }
    let gain = (10.0_f64.powf(target_db / 20.0) * 32_768.0) / max_rms;
    samples.iter().map(|s| s * gain).collect()
}

fn synth_non_speech(kind: &str, seed: u64) -> Vec<f64> {
    const SR: usize = 16_000;
    const N: usize = SR * 2;
    let mut rng = Rng64(seed.max(1));
    let mut x = vec![0.0_f64; N];
    let pi2 = 2.0 * std::f64::consts::PI;
    match kind {
        "footsteps" => {
            for t0 in [0.3, 0.75, 1.2, 1.6] {
                let s0 = (t0 * SR as f64) as usize;
                for k in 0..(0.09 * SR as f64) as usize {
                    let env = (-(k as f64) / (0.025 * SR as f64)).exp();
                    x[s0 + k] +=
                        env * ((pi2 * 95.0 * k as f64 / SR as f64).sin() + 0.5 * rng.next_unit());
                }
            }
        }
        "door_thud" => {
            let s0 = SR / 2;
            for k in 0..(0.28 * SR as f64) as usize {
                let env = (-(k as f64) / (0.06 * SR as f64)).exp();
                x[s0 + k] += env
                    * ((pi2 * 65.0 * k as f64 / SR as f64).sin()
                        + 0.6 * (pi2 * 140.0 * k as f64 / SR as f64).sin()
                        + 0.4 * rng.next_unit());
            }
        }
        "chair_scrape" => {
            let s0 = (0.4 * SR as f64) as usize;
            let len = (0.55 * SR as f64) as usize;
            let mut lp = 0.0;
            for k in 0..len {
                let env = (std::f64::consts::PI * k as f64 / len as f64).sin();
                let f = 280.0 + 180.0 * (k as f64 / len as f64);
                lp = 0.8 * lp + 0.2 * rng.next_unit();
                x[s0 + k] += env * (0.7 * (pi2 * f * k as f64 / SR as f64).sin() + 0.8 * lp);
            }
        }
        "cough_burst" => {
            for t0 in [0.4, 0.75] {
                let s0 = (t0 * SR as f64) as usize;
                let len = (0.18 * SR as f64) as usize;
                let mut lp = 0.0;
                for k in 0..len {
                    let env = (std::f64::consts::PI * k as f64 / len as f64)
                        .sin()
                        .powf(0.7);
                    lp = 0.7 * lp + 0.3 * rng.next_unit();
                    x[s0 + k] += env * (lp + 0.4 * (pi2 * 260.0 * k as f64 / SR as f64).sin());
                }
            }
        }
        "fan_hum" => {
            let mut lp = 0.0;
            let start = (0.2 * SR as f64) as usize;
            let end = (1.8 * SR as f64) as usize;
            for (k, slot) in x.iter_mut().enumerate().take(end).skip(start) {
                lp = 0.92 * lp + 0.08 * rng.next_unit();
                *slot = 0.5 * (pi2 * 120.0 * k as f64 / SR as f64).sin()
                    + 0.3 * (pi2 * 240.0 * k as f64 / SR as f64).sin()
                    + 0.7 * lp;
            }
        }
        "cup_clink" => {
            let s0 = (0.6 * SR as f64) as usize;
            for k in 0..(0.22 * SR as f64) as usize {
                let env = (-(k as f64) / (0.045 * SR as f64)).exp();
                x[s0 + k] = env
                    * ((pi2 * 2200.0 * k as f64 / SR as f64).sin()
                        + 0.7 * (pi2 * 3900.0 * k as f64 / SR as f64).sin());
            }
        }
        "distant_traffic" => {
            let (mut lp, mut lp2) = (0.0, 0.0);
            for (k, slot) in x.iter_mut().enumerate() {
                let env = 0.3 + 0.7 * (std::f64::consts::PI * k as f64 / N as f64).sin();
                lp = 0.96 * lp + 0.04 * rng.next_unit();
                lp2 = 0.96 * lp2 + 0.04 * lp;
                *slot = env * lp2;
            }
        }
        "paper_rustle" => {
            let mut prev = 0.0;
            let start = (0.4 * SR as f64) as usize;
            let end = (1.1 * SR as f64) as usize;
            for (k, slot) in x.iter_mut().enumerate().take(end).skip(start) {
                let w = rng.next_unit();
                let hp = w - 0.85 * prev;
                prev = w;
                *slot = (0.5 + 0.5 * (pi2 * 14.0 * k as f64 / SR as f64).sin()) * hp;
            }
        }
        "keyboard_taps" => {
            for i in 0..10 {
                let s0 = ((0.25 + i as f64 * 0.14) * SR as f64) as usize;
                for k in 0..(0.025 * SR as f64) as usize {
                    x[s0 + k] += (-(k as f64) / (0.006 * SR as f64)).exp() * rng.next_unit();
                }
            }
        }
        "table_bump" => {
            for (t0, sc) in [(0.5, 1.0), (0.65, 0.4)] {
                let s0 = (t0 * SR as f64) as usize;
                for k in 0..(0.12 * SR as f64) as usize {
                    x[s0 + k] += sc
                        * (-(k as f64) / (0.03 * SR as f64)).exp()
                        * ((pi2 * 80.0 * k as f64 / SR as f64).sin() + 0.3 * rng.next_unit());
                }
            }
        }
        "hvac_swell" => {
            let mut lp = 0.0;
            for (k, slot) in x.iter_mut().enumerate() {
                lp = 0.95 * lp + 0.05 * rng.next_unit();
                *slot = (0.4 + 0.6 * (k as f64 / N as f64)) * lp;
            }
        }
        "water_drip" => {
            for t0 in [0.4, 0.95, 1.5] {
                let s0 = (t0 * SR as f64) as usize;
                let len = (0.045 * SR as f64) as usize;
                for k in 0..len {
                    let f = 800.0 + 1000.0 * (k as f64 / len as f64);
                    x[s0 + k] += (-(k as f64) / (0.012 * SR as f64)).exp()
                        * (pi2 * f * k as f64 / SR as f64).sin();
                }
            }
        }
        "zipper_pull" => {
            let s0 = (0.6 * SR as f64) as usize;
            let len = (0.28 * SR as f64) as usize;
            for k in 0..len {
                let env = (std::f64::consts::PI * k as f64 / len as f64).sin();
                x[s0 + k] = env * (((k % 23) as f64 / 23.0) * 2.0 - 1.0 + 0.3 * rng.next_unit());
            }
        }
        "soft_sigh_breath" => {
            let (mut lp, mut prev) = (0.0, 0.0);
            let s0 = (0.45 * SR as f64) as usize;
            let len = (0.8 * SR as f64) as usize;
            for k in 0..len {
                let w = rng.next_unit();
                lp = 0.6 * lp + 0.4 * w;
                let bp = lp - 0.8 * prev;
                prev = lp;
                x[s0 + k] = (std::f64::consts::PI * k as f64 / len as f64).sin() * bp;
            }
        }
        "keys_jingle" => {
            let s0 = (0.5 * SR as f64) as usize;
            for k in 0..(0.4 * SR as f64) as usize {
                let env = (-(k as f64) / (0.12 * SR as f64)).exp()
                    * (0.5 + 0.5 * (pi2 * 22.0 * k as f64 / SR as f64).sin());
                x[s0 + k] = env
                    * ((pi2 * 3100.0 * k as f64 / SR as f64).sin()
                        + 0.8 * (pi2 * 4700.0 * k as f64 / SR as f64).sin()
                        + 0.6 * (pi2 * 6200.0 * k as f64 / SR as f64).sin());
            }
        }
        "pen_clicks" => {
            for t0 in [0.35, 0.7, 1.1, 1.45] {
                let s0 = (t0 * SR as f64) as usize;
                for k in 0..(0.015 * SR as f64) as usize {
                    x[s0 + k] += (-(k as f64) / (0.003 * SR as f64)).exp()
                        * (rng.next_unit() + (pi2 * 2600.0 * k as f64 / SR as f64).sin());
                }
            }
        }
        "fridge_hum" => {
            let start = (0.15 * SR as f64) as usize;
            let end = (1.85 * SR as f64) as usize;
            for (k, slot) in x.iter_mut().enumerate().take(end).skip(start) {
                *slot = (pi2 * 50.0 * k as f64 / SR as f64).sin()
                    + 0.6 * (pi2 * 100.0 * k as f64 / SR as f64).sin()
                    + 0.3 * (pi2 * 150.0 * k as f64 / SR as f64).sin();
            }
        }
        "soft_clap" => {
            let s0 = (0.7 * SR as f64) as usize;
            for k in 0..(0.08 * SR as f64) as usize {
                x[s0 + k] = (-(k as f64) / (0.018 * SR as f64)).exp() * rng.next_unit();
            }
        }
        "distant_siren" => {
            let s0 = (0.3 * SR as f64) as usize;
            let len = (1.3 * SR as f64) as usize;
            for k in 0..len {
                let t = k as f64 / len as f64;
                let f = 550.0 + 180.0 * (std::f64::consts::PI * t).sin();
                x[s0 + k] =
                    (std::f64::consts::PI * t).sin() * (pi2 * f * k as f64 / SR as f64).sin();
            }
        }
        _ => {
            // mug_on_desk
            let s0 = (0.6 * SR as f64) as usize;
            for k in 0..(0.14 * SR as f64) as usize {
                x[s0 + k] = (-(k as f64) / (0.03 * SR as f64)).exp()
                    * ((pi2 * 110.0 * k as f64 / SR as f64).sin()
                        + 0.6 * (pi2 * 1650.0 * k as f64 / SR as f64).sin()
                        + 0.3 * rng.next_unit());
            }
        }
    }
    x
}

/// Records calls and verifies no blind gain lift is ever applied to quiet non-speech PCM
/// before handing it to speech recognition (returning empty as real unlifted Whisper does).
#[derive(Default)]
struct NoLiftNonSpeechRecorder {
    calls: Mutex<Vec<f32>>,
}

impl CallTranscriber for NoLiftNonSpeechRecorder {
    fn early_decode(&self) -> bool {
        false
    }

    fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
        let max_frame_db = sound
            .as_chunks::<VAD_FRAME_BYTES>()
            .0
            .iter()
            .map(|frame| chariox_kernel_base::dictation::streaming::pcm16_rms_dbfs(frame))
            .fold(
                chariox_kernel_base::dictation::streaming::SILENCE_DBFS,
                f32::max,
            );
        self.calls.lock().unwrap().push(max_frame_db);
        Box::pin(async move { Ok(String::new()) })
    }
}

#[tokio::test(start_paused = true)]
async fn c1_startup_zeros_over_mic1_dc_rumble_hears_1m_speech_and_ends_promptly() {
    // 60 ms startup digital zeros -> 1.0 s Mic1 room (-62.3 dBFS DC+50 Hz, -71 dBFS voice)
    // -> 2.5 s 1 m speech (-52 dBFS voice) -> 4.0 s room.
    let mut samples = vec![0.0_f64; 3 * 320];
    let mut room = mic1_room_samples(16_000 + 40_000 + 64_000, -62.3, -71.0, 0xC101);
    let speech = modulated_speech_samples(2_500, -52.0, 4.2);
    for (i, &s) in speech.iter().enumerate() {
        room[16_000 + i] += s;
    }
    samples.extend(room);
    let started = Instant::now();
    let result = listen(
        stream_pcm(samples_to_pcm16(&samples)),
        Arc::new(Words),
        None,
        |_| {},
    )
    .await;
    let elapsed = started.elapsed();
    assert_eq!(
        result.state,
        LockTalkState::Heard,
        "1 m speech over Mic1 room must be heard: {result:?}"
    );
    assert!(
        elapsed < Duration::from_secs(6),
        "C1 must end promptly after speech (~4.8 s), not hang to 30 s: {elapsed:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn c2_startup_adc_ramp_over_mic1_room_does_not_false_trigger_or_hang() {
    // 80 ms ADC ramp (-90, -84, -78, -70 dBFS) -> 3.0 s Mic1 room (-62.3 dBFS DC+50 Hz, -71 dBFS voice)
    // -> 2.5 s 1 m speech (-50 dBFS) -> 4.0 s room.
    let mut samples = Vec::new();
    for db in [-90.0_f64, -84.0, -78.0, -70.0] {
        let amp = 10.0_f64.powf(db / 20.0) * 32_768.0 * std::f64::consts::SQRT_2;
        for k in 0..320 {
            samples.push(amp * (2.0 * std::f64::consts::PI * 1000.0 * k as f64 / 16_000.0).sin());
        }
    }
    let mut room = mic1_room_samples(48_000 + 40_000 + 64_000, -62.3, -71.0, 0xC202);
    let speech = modulated_speech_samples(2_500, -50.0, 4.0);
    for (i, &s) in speech.iter().enumerate() {
        room[48_000 + i] += s;
    }
    samples.extend(room);
    let started = Instant::now();
    let result = listen(
        stream_pcm(samples_to_pcm16(&samples)),
        Arc::new(Words),
        None,
        |_| {},
    )
    .await;
    let elapsed = started.elapsed();
    assert_eq!(
        result.state,
        LockTalkState::Heard,
        "C2 speech must be heard: {result:?}"
    );
    assert!(
        elapsed < Duration::from_secs(8),
        "C2 must end promptly after speech (~6.8 s), not false-trigger on ramp and hang 30 s: {elapsed:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn c3_moving_room_floor_after_speech_recovers_instead_of_hanging_30s() {
    // 1.5 s quiet room (-71 voice / -62.3 DC) -> 2.5 s 1 m speech (-46 dBFS)
    // -> 10.0 s room jumped +7 dB (-64 voice / -56 DC, straddling continue_threshold).
    let mut samples = vec![0.0_f64; 3 * 320];
    let mut before = mic1_room_samples(24_000 + 40_000, -62.3, -71.0, 0xC301);
    let speech = modulated_speech_samples(2_500, -46.0, 4.5);
    for (i, &s) in speech.iter().enumerate() {
        before[24_000 + i] += s;
    }
    let after = mic1_room_samples(160_000, -56.0, -64.0, 0xC302);
    samples.extend(before);
    samples.extend(after);
    let started = Instant::now();
    let result = listen(
        stream_pcm(samples_to_pcm16(&samples)),
        Arc::new(Words),
        None,
        |_| {},
    )
    .await;
    let elapsed = started.elapsed();
    assert_eq!(
        result.state,
        LockTalkState::Heard,
        "C3 speech must be heard: {result:?}"
    );
    assert!(
        elapsed < Duration::from_secs(9),
        "C3 rising room floor must recover and end speech within ~7.5 s, not hang 30 s: {elapsed:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn start_chime_at_t0_sheds_quickly_and_hears_quiet_1m_speech() {
    let mut samples = vec![0.0_f64; 3 * 320];
    // 100 ms start chime at -35 dBFS.
    let chime_amp = 10.0_f64.powf(-35.0 / 20.0) * 32_768.0 * std::f64::consts::SQRT_2;
    for k in 0..1_600 {
        samples.push(chime_amp * (2.0 * std::f64::consts::PI * 880.0 * k as f64 / 16_000.0).sin());
    }
    let mut room = mic1_room_samples(8_000 + 40_000 + 64_000, -62.3, -71.0, 0xC401);
    let speech = modulated_speech_samples(2_500, -55.0, 3.8);
    for (i, &s) in speech.iter().enumerate() {
        room[8_000 + i] += s;
    }
    samples.extend(room);
    let started = Instant::now();
    let result = listen(
        stream_pcm(samples_to_pcm16(&samples)),
        Arc::new(Words),
        None,
        |_| {},
    )
    .await;
    let elapsed = started.elapsed();
    assert_eq!(
        result.state,
        LockTalkState::Heard,
        "quiet 1 m speech after start chime must be heard: {result:?}"
    );
    assert!(
        elapsed < Duration::from_secs(6),
        "must end promptly after speech: {elapsed:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn in_hand_and_1m_english_and_finnish_cadences_complete_promptly() {
    // In-hand (-33 dBFS) and 1 m (-46, -52, -55 dBFS) across English (~4.2 Hz) and Finnish (~5.2 Hz) cadences.
    for (idx, (level_db, syllable_hz)) in [
        (-33.0, 4.2),
        (-33.0, 5.2),
        (-46.0, 4.2),
        (-46.0, 5.2),
        (-52.0, 4.2),
        (-55.0, 5.2),
    ]
    .into_iter()
    .enumerate()
    {
        let mut samples = vec![0.0_f64; 3 * 320];
        let mut room =
            mic1_room_samples(16_000 + 40_000 + 64_000, -62.3, -71.0, 0xE100 + idx as u64);
        let speech = modulated_speech_samples(2_500, level_db, syllable_hz);
        for (i, &s) in speech.iter().enumerate() {
            room[16_000 + i] += s;
        }
        samples.extend(room);
        let started = Instant::now();
        let result = listen(
            stream_pcm(samples_to_pcm16(&samples)),
            Arc::new(Words),
            None,
            |_| {},
        )
        .await;
        let elapsed = started.elapsed();
        assert_eq!(
            result.state,
            LockTalkState::Heard,
            "level {level_db} dBFS (syllable {syllable_hz} Hz) must be heard: {result:?}"
        );
        assert!(
            elapsed < Duration::from_secs(6),
            "level {level_db} dBFS hung instead of ending promptly: {elapsed:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn twenty_non_speech_room_noises_produce_zero_heard_words() {
    // Low-frequency / impulsive noises must be rejected directly by the high-pass phone-mic VAD
    // (0 transcriber calls); sustained mid-band noises must never be blindly lifted and must end
    // promptly with 0 heard words.
    let specs = [
        ("footsteps", -52.0, true),
        ("door_thud", -50.0, true),
        ("chair_scrape", -52.0, false),
        ("cough_burst", -50.0, false),
        ("fan_hum", -55.0, false),
        ("cup_clink", -52.0, true),
        ("distant_traffic", -54.0, true),
        ("paper_rustle", -55.0, false),
        ("keyboard_taps", -53.0, true),
        ("table_bump", -51.0, true),
        ("hvac_swell", -56.0, true),
        ("water_drip", -54.0, true),
        ("zipper_pull", -52.0, false),
        ("soft_sigh_breath", -55.0, false),
        ("keys_jingle", -51.0, true),
        ("pen_clicks", -53.0, true),
        ("fridge_hum", -57.0, true),
        ("soft_clap", -50.0, true),
        ("distant_siren", -56.0, false),
        ("mug_on_desk", -53.0, true),
    ];
    for (idx, (kind, target_db, must_reject_in_vad)) in specs.into_iter().enumerate() {
        let bg = mic1_room_samples(16_000 * 7, -62.3, -71.0, 0x9000 + idx as u64 * 37);
        let fg = scale_peak_20ms(&synth_non_speech(kind, 0xA000 + idx as u64 * 53), target_db);
        let mut samples = vec![0.0_f64; 3 * 320];
        for (i, &b) in bg.iter().enumerate() {
            let f = if (16_000..48_000).contains(&i) {
                fg[i - 16_000]
            } else {
                0.0
            };
            samples.push(b + f);
        }
        let recorder = Arc::new(NoLiftNonSpeechRecorder::default());
        let started = Instant::now();
        let result = listen(
            stream_pcm(samples_to_pcm16(&samples)),
            Arc::clone(&recorder) as Arc<dyn CallTranscriber>,
            None,
            |_| {},
        )
        .await;
        let elapsed = started.elapsed();
        assert_eq!(
            result.state,
            LockTalkState::NothingHeard,
            "non-speech noise {kind} at {target_db} dBFS must produce 0 words: {result:?}"
        );
        assert!(
            elapsed < Duration::from_secs(8),
            "non-speech noise {kind} must never hang: {elapsed:?}"
        );
        let calls = recorder.calls.lock().unwrap().clone();
        if must_reject_in_vad {
            assert!(
                calls.is_empty(),
                "low-freq/impulsive noise {kind} at {target_db} dBFS should never open transcription: {calls:?}"
            );
        } else {
            for max_db in calls {
                assert!(
                    max_db < -45.0,
                    "noise {kind} at {target_db} dBFS must reach transcriber unlifted, got {max_db:.1} dBFS"
                );
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn ultra_quiet_bedroom_and_adc_ramp_into_louder_room_both_hear_speech() {
    struct Words;
    impl CallTranscriber for Words {
        fn transcribe_16khz_pcm<'a>(&'a self, _pcm: &'a [u8]) -> CallFuture<'a, String> {
            Box::pin(async { Ok("What time is it?".to_owned()) })
        }
    }

    // 1. Ultra-quiet bedroom (-78 dBFS pink noise -> <= -82 dBFS post-HPF) + short 700 ms -50 dBFS speech.
    let mut bedroom = vec![0.0_f64; 3 * 320];
    bedroom.extend(mic1_room_samples(16_000, -70.0, -78.0, 0xB302));
    bedroom.extend(modulated_speech_samples(700, -50.0, 4.0));
    bedroom.extend(mic1_room_samples(16_000 * 3, -70.0, -78.0, 0xB304));
    let result = listen(
        stream_pcm(samples_to_pcm16(&bedroom)),
        Arc::new(Words),
        None,
        |_| {},
    )
    .await;
    assert_eq!(
        result.state,
        LockTalkState::Heard,
        "short -50 dBFS command in -78 dBFS bedroom must be heard: {result:?}"
    );

    // 2. Startup zeros + 5-frame ADC ramp into a -45 dBFS room; person speaks at t = 4.0 s
    // (must NOT prematurely close the mic at 3.24 s on false room-noise onset).
    let mut loud_room = vec![0.0_f64; 3 * 320];
    for db in [-90.0_f64, -84.0, -78.0, -70.0, -60.0] {
        let amp = 10.0_f64.powf(db / 20.0) * 32_768.0 * std::f64::consts::SQRT_2;
        for k in 0..320 {
            loud_room.push(amp * (2.0 * std::f64::consts::PI * 1000.0 * k as f64 / 16_000.0).sin());
        }
    }
    loud_room.extend(mic1_room_samples(16_000 * 4, -41.0, -45.0, 0xD201));
    loud_room.extend(modulated_speech_samples(1_500, -30.0, 4.0));
    loud_room.extend(mic1_room_samples(16_000 * 3, -41.0, -45.0, 0xD203));
    let result = listen(
        stream_pcm(samples_to_pcm16(&loud_room)),
        Arc::new(Words),
        None,
        |_| {},
    )
    .await;
    assert_eq!(
        result.state,
        LockTalkState::Heard,
        "ADC ramp into -45 dBFS room must keep mic open for speech starting at 4 s: {result:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn row_2557_listen_with_owner_filter_drops_loud_stranger_segment_and_keeps_owner() {
    struct LoudIsStranger;

    impl CallerVoiceCheck for LoudIsStranger {
        fn compare(
            &self,
            speech: Vec<u8>,
        ) -> crate::calls::agent_loop::CallFuture<'static, VoiceMatch> {
            Box::pin(async move {
                let peak = speech
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|s| i16::from_le_bytes(*s).unsigned_abs())
                    .max()
                    .unwrap_or(0);
                // Stranger segment uses peak 6000 (-14.7 dBFS), owner uses peak 4000 (-18.3 dBFS, within -6 dB).
                if peak >= 5000 {
                    Ok(VoiceMatch::AnotherVoice)
                } else {
                    Ok(VoiceMatch::Fits)
                }
            })
        }
    }

    // Owner speaks 1.6 s (peak 4000), 0.7 s pause (< 1.2 s end-of-sentence), stranger speaks 1.6 s (peak 6000),
    // then 2.0 s silence ends listening.
    let parts = [
        (ROOM, 400),
        (4000, 1600),
        (ROOM, 700),
        (6000, 1600),
        (ROOM, 2000),
    ];
    let (reader, _) = microphone(&parts);
    let last = listen_with_owner_filter(
        reader,
        Arc::new(Phone::default()),
        None,
        Some(Arc::new(LoudIsStranger)),
        |_| {},
    )
    .await;
    assert_eq!(last.state, LockTalkState::Heard);
    assert!(
        last.words.contains("4000"),
        "owner segment must be kept: {:?}",
        last.words
    );
    assert!(
        !last.words.contains("6000"),
        "loud stranger segment must be dropped: {:?}",
        last.words
    );
}

#[tokio::test(start_paused = true)]
async fn row_2557_locked_listen_with_only_stranger_shows_another_voice_and_sends_nothing() {
    struct AlwaysStranger;

    impl CallerVoiceCheck for AlwaysStranger {
        fn compare(
            &self,
            _speech: Vec<u8>,
        ) -> crate::calls::agent_loop::CallFuture<'static, VoiceMatch> {
            Box::pin(async { Ok(VoiceMatch::AnotherVoice) })
        }
    }

    // Locked phone (double press / Hey phone) with only a stranger speaking: must drop the
    // stranger audio, send nothing to the assistant (not Heard), and surface AnotherVoice so the
    // lock panel visibly displays "That did not sound like you. Try again, or unlock."
    let parts = [(ROOM, 400), (6000, 1800), (ROOM, 2000)];
    let (reader, _) = microphone(&parts);
    let last = listen_with_owner_filter(
        reader,
        Arc::new(Phone::default()),
        None,
        Some(Arc::new(AlwaysStranger)),
        |_| {},
    )
    .await;
    assert_eq!(
        last.state,
        LockTalkState::AnotherVoice,
        "locked stranger-only must show explicit AnotherVoice message instead of silent close or NothingHeard"
    );
    assert!(
        last.words.is_empty(),
        "stranger words must never be returned as heard text"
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

#[tokio::test(start_paused = true)]
async fn row2441_listening_waits_for_first_piece_and_recovers_on_stall_or_eof() {
    // 1. Delayed first piece (250 ms): Listening MUST NOT appear before piece #1 arrives,
    //    and room silence (> 1 s) MUST NOT trigger a false no-audio failure.
    let (mut writer, reader) = tokio::io::duplex(VAD_FRAME_BYTES);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        for (level, ms) in [(ROOM, 1500u64), (VOICE, 2000), (ROOM, 5000)] {
            for _ in 0..ms / 20 {
                let frame: Vec<u8> = (0..VAD_FRAME_BYTES / 2)
                    .flat_map(|i| (if i % 2 == 0 { level } else { -level }).to_le_bytes())
                    .collect();
                if writer.write_all(&frame).await.is_err() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        std::future::pending::<()>().await;
    });
    let shown = Mutex::new(Vec::new());
    let started = Instant::now();
    let last = listen(reader, Arc::new(Words), None, |talk| {
        shown.lock().unwrap().push((talk, started.elapsed()));
    })
    .await;
    let shown = shown.into_inner().unwrap();
    let first_listening = shown
        .iter()
        .find(|(talk, _)| talk.state == LockTalkState::Listening)
        .expect("Listening must appear once pieces arrive");
    assert!(
        first_listening.1 >= Duration::from_millis(250),
        "Listening appeared before first audio piece arrived: {:?}",
        first_listening.1
    );
    assert_eq!(last.state, LockTalkState::Heard);

    // 2. No piece at all (stalled recorder, 0 bytes): must never show Listening, must time out
    //    at 1 s (not 6 s), and report NoMicrophone.
    let (_hold, stalled) = tokio::io::duplex(VAD_FRAME_BYTES);
    let shown = Mutex::new(Vec::new());
    let started = Instant::now();
    let last = listen(stalled, Arc::new(Words), None, |talk| {
        shown.lock().unwrap().push((talk, started.elapsed()));
    })
    .await;
    let took = started.elapsed();
    let shown = shown.into_inner().unwrap();
    assert!(
        !shown
            .iter()
            .any(|(talk, _)| talk.state == LockTalkState::Listening),
        "Listening must never show when zero audio pieces arrive: {shown:?}"
    );
    assert_eq!(last.state, LockTalkState::NoMicrophone);
    assert!(
        took <= Duration::from_millis(1100),
        "stalled start must time out at 1 s, took {took:?}"
    );

    // 3. Stream stops (stalls without EOF) after 2 s of speech: must not wait 30 s, must keep
    //    and transcribe everything heard up to the stall.
    let (reader, _) = microphone(&[(ROOM, 300), (VOICE, 2000)]);
    let started = Instant::now();
    let last = listen(reader, Arc::new(Words), None, |_| {}).await;
    let took = started.elapsed();
    assert_eq!(last.state, LockTalkState::Heard);
    assert!(last.words.split(' ').count() >= 4, "{last:?}");
    assert!(
        took < Duration::from_millis(3800),
        "mid-sentence stall must finish promptly and keep words, took {took:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn row2441_all_five_cases_with_auto_retry_and_clean_reset() {
    use std::sync::atomic::AtomicUsize;

    // Case 1: No piece at all (stalled twice) -> tries twice (~2 s), never shows Listening, ends in NoMicrophone.
    let attempts = AtomicUsize::new(0);
    let mut holders = Vec::new();
    let shown = Mutex::new(Vec::new());
    let started = Instant::now();
    let last = listen_with_retry(
        || {
            attempts.fetch_add(1, Ordering::SeqCst);
            let (writer, reader) = tokio::io::duplex(VAD_FRAME_BYTES);
            holders.push(writer);
            Ok(reader)
        },
        Arc::new(Words),
        None,
        |talk| shown.lock().unwrap().push((talk, started.elapsed())),
    )
    .await;
    let took = started.elapsed();
    let shown = shown.into_inner().unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert!(
        !shown
            .iter()
            .any(|(t, _)| t.state == LockTalkState::Listening),
        "Listening must never appear on stalled attempts: {shown:?}"
    );
    assert_eq!(last.state, LockTalkState::NoMicrophone);
    assert!(
        took >= FIRST_PIECE_WAIT * 2 && took <= FIRST_PIECE_WAIT * 2 + Duration::from_millis(200),
        "expected 2 x 1 s retries, took {took:?}"
    );

    // Case 2: Stream ended at once (EOF twice) -> tries twice, never shows Listening, ends in NoMicrophone.
    let eof_attempts = AtomicUsize::new(0);
    let shown = Mutex::new(Vec::new());
    let last = listen_with_retry(
        || {
            eof_attempts.fetch_add(1, Ordering::SeqCst);
            Ok(tokio::io::empty())
        },
        Arc::new(Words),
        None,
        |talk| shown.lock().unwrap().push(talk),
    )
    .await;
    assert_eq!(eof_attempts.load(Ordering::SeqCst), 2);
    assert!(
        !shown
            .into_inner()
            .unwrap()
            .iter()
            .any(|t| t.state == LockTalkState::Listening),
        "Listening must never appear on immediate EOF"
    );
    assert_eq!(last.state, LockTalkState::NoMicrophone);

    // Case 3: Stream ends with EOF after 2 s of speech -> keeps and transcribes everything heard.
    let (mut writer, reader) = tokio::io::duplex(VAD_FRAME_BYTES);
    tokio::spawn(async move {
        for (level, ms) in [(ROOM, 300u64), (VOICE, 2000)] {
            for _ in 0..ms / 20 {
                let frame: Vec<u8> = (0..VAD_FRAME_BYTES / 2)
                    .flat_map(|i| (if i % 2 == 0 { level } else { -level }).to_le_bytes())
                    .collect();
                if writer.write_all(&frame).await.is_err() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        // Drop writer -> mid-sentence EOF.
    });
    let last = listen_with_retry(
        {
            let mut one = Some(reader);
            move || {
                one.take()
                    .ok_or_else(|| std::io::ErrorKind::BrokenPipe.into())
            }
        },
        Arc::new(Words),
        None,
        |_| {},
    )
    .await;
    assert_eq!(last.state, LockTalkState::Heard);
    assert!(last.words.split(' ').count() >= 4, "{last:?}");

    // Case 4: Comes back on the second attempt (first attempt stalls 1 s, second delivers speech).
    let retry_attempts = AtomicUsize::new(0);
    let mut stalled_writer = None;
    let shown = Mutex::new(Vec::new());
    let started = Instant::now();
    let last = listen_with_retry(
        || {
            let n = retry_attempts.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                let (writer, reader) = tokio::io::duplex(VAD_FRAME_BYTES);
                stalled_writer = Some(writer);
                Ok(reader)
            } else {
                let (reader, _) = microphone(&[(ROOM, 200), (VOICE, 2000), (ROOM, 5000)]);
                Ok(reader)
            }
        },
        Arc::new(Words),
        None,
        |talk| shown.lock().unwrap().push((talk, started.elapsed())),
    )
    .await;
    let shown = shown.into_inner().unwrap();
    assert_eq!(retry_attempts.load(Ordering::SeqCst), 2);
    let first_listening = shown
        .iter()
        .find(|(t, _)| t.state == LockTalkState::Listening)
        .expect("Listening must appear once second attempt delivers audio");
    assert!(
        first_listening.1 >= FIRST_PIECE_WAIT,
        "Listening must not appear during stalled first attempt: {:?}",
        first_listening.1
    );
    assert_eq!(last.state, LockTalkState::Heard);
    assert!(last.words.split(' ').count() >= 4, "{last:?}");

    // Case 5: Two presses in a row -> press 1 fails with NoMicrophone, press 2 starts fresh and succeeds.
    let press1 = listen_with_retry(|| Ok(tokio::io::empty()), Arc::new(Words), None, |_| {}).await;
    assert_eq!(press1.state, LockTalkState::NoMicrophone);
    let press2 = listen_with_retry(
        || Ok(microphone(&[(ROOM, 200), (VOICE, 2000), (ROOM, 5000)]).0),
        Arc::new(Words),
        None,
        |_| {},
    )
    .await;
    assert_eq!(press2.state, LockTalkState::Heard);
    assert!(press2.words.split(' ').count() >= 4, "{press2:?}");
}

#[tokio::test]
async fn row2441_hung_pw_record_process_is_killed_before_second_attempt() {
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::atomic::AtomicUsize;

    let temp = crate::test_temp_dir::TestTempDir::new("press-to-talk-retry-kill");
    let hung_script = temp.path().join("pw-record-hung");
    let pid_file = temp.path().join("hung.pid");
    std::fs::write(
        &hung_script,
        format!(
            "#!/bin/sh\necho $$ > '{}'\nexec sleep 60\n",
            pid_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&hung_script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let attempts = AtomicUsize::new(0);
    let shown = Mutex::new(Vec::new());
    let last = listen_with_retry(
        || {
            let n = attempts.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                record(&hung_script, temp.path())
            } else {
                // Attempt 2: verify hung attempt-1 process was killed before proceeding.
                if let Ok(pid_str) = std::fs::read_to_string(&pid_file) {
                    if let Ok(pid) = pid_str.trim().parse::<u32>() {
                        for _ in 0..50 {
                            let alive = std::fs::read_to_string(format!("/proc/{pid}/stat"))
                                .is_ok_and(|s| !s.contains(") Z "));
                            if !alive {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    }
                }
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
        },
        Arc::new(Words),
        None,
        |talk| shown.lock().unwrap().push(talk),
    )
    .await;
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(last.state, LockTalkState::NoMicrophone);
    assert!(
        !shown
            .into_inner()
            .unwrap()
            .iter()
            .any(|t| t.state == LockTalkState::Listening),
        "Listening must never show when hung pw-record delivers no bytes"
    );
    let hung_pid: u32 = std::fs::read_to_string(&pid_file)
        .expect("hung pw-record must have started")
        .trim()
        .parse()
        .unwrap();
    let still_alive = std::fs::read_to_string(format!("/proc/{hung_pid}/stat"))
        .is_ok_and(|s| !s.contains(") Z "));
    assert!(
        !still_alive,
        "hung attempt-1 pw-record (pid {hung_pid}) must be killed before attempt 2"
    );
}

#[test]
fn spelling_pause_recognises_spelled_endings_and_not_ordinary_sentences() {
    for spelled in [
        "M",
        "R.",
        "I",
        "A",
        "Riikka, R I I",
        "Call Riikka, R",
        "Call Riikka, R.",
        "Call Riikka, I",
        "Call Riikka I",
        "double K",
        "doble K",
        "M, double I, double K",
        "M, double I, double K, A",
        "M, double",
        "M. Double I double",
        "M-I-I",
        "M-I-I-K-K-A",
        "M-I-I-KKA",
        "M as in Mike",
        "R for Romeo",
        "Is there a contact spelled R I",
        "Is there a contact spelled em",
        "Is there a contact spelled M? I key",
        "Is there a contact spelled M? I I Key Key",
        "Call Riikka, R I I KK",
        "M I I KK",
        "Is there a contact spelled A NN",
        "Is Riikka in my contacts? Um",
        "Is there a contact spell, Dam?",
    ] {
        assert!(looks_like_spelling(spelled), "expected spelling: {spelled}");
    }
    for ordinary in [
        "",
        "Add milk to my list.",
        "Turn on the kitchen light.",
        "Where am I?",
        "What did I?",
        "Can I?",
        "Do I?",
        "Did I?",
        "Am I?",
        "Should I?",
        "How are you?",
        "Where are you?",
        "Who are you?",
        "There you are.",
        "Good to see you.",
        "¿Qué es ese?",
        "Can I go with you?",
        "I agree with you.",
        "That's why.",
        "It's you.",
        "Habla con ese.",
        "Ven con el.",
        "Can I see?",
        "What did I see?",
        "I need a key.",
        "Make me a tea.",
        "Join a queue.",
        "How do you spell that?",
        "How do you spell it?",
        "Book a double room.",
        "Make it a double.",
        "Send an email to Bruno Alvarez.",
        "Check my e-mail.",
        "Buy a t-shirt.",
        "Get an x-ray.",
        "Well.",
        "4000 4001 4002 4003",
        "¿Qué hora es?",
        "I am",
        "I am on my way.",
        "Call me at 5",
        "Call me at 5.",
        "OK",
        "That's OK.",
        "USA",
        "I am in the USA.",
        "TV",
        "Turn on the TV.",
        "Buy a TV.",
        "Open the calendar for tomorrow.",
        "Set an alarm for seven.",
        "What is the weather like today?",
        "Play some quiet music.",
        "Read my last message.",
        "Remind me to buy bread.",
        "Take a photo.",
        "Añade pan a mi lista.",
        "Pon música tranquila.",
        "¿Cuál es el tiempo mañana?",
        "Abre mis notas.",
        "Llámame a las 5.",
        "Enciende la TV.",
        "Todo está OK.",
        "Estoy en camino.",
        "Envía un mensaje a Bruno.",
        "¿Dónde estoy?",
    ] {
        assert!(
            !looks_like_spelling(ordinary),
            "expected ordinary sentence: {ordinary}"
        );
    }
}

/// Counts distinct voiced bursts separated by at least 100 ms of quiet.
fn count_voiced_bursts(sound: &[u8]) -> usize {
    let mut bursts = 0usize;
    let mut in_voice = false;
    let mut quiet = 0usize;
    for frame in sound.as_chunks::<VAD_FRAME_BYTES>().0 {
        let peak = frame
            .as_chunks::<2>()
            .0
            .iter()
            .map(|s| i16::from_le_bytes(*s).abs())
            .max()
            .unwrap_or(0);
        if peak > 1000 {
            if !in_voice {
                bursts += 1;
                in_voice = true;
            }
            quiet = 0;
        } else if in_voice {
            quiet += 1;
            if quiet >= 5 {
                in_voice = false;
            }
        }
    }
    bursts
}

/// Returns a scripted transcript based on how many voiced bursts have been heard so far.
struct BurstScript {
    stages: Vec<&'static str>,
    delay: Duration,
}

impl CallTranscriber for BurstScript {
    fn early_decode(&self) -> bool {
        true
    }

    fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
        let bursts = count_voiced_bursts(sound);
        let text = if bursts == 0 {
            ""
        } else {
            let idx = (bursts - 1).min(self.stages.len() - 1);
            self.stages[idx]
        };
        let delay = self.delay;
        Box::pin(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            Ok(text.to_owned())
        })
    }
}

#[tokio::test(start_paused = true)]
async fn spelling_pauses_up_to_1800ms_stay_one_utterance_and_end_at_2s() {
    let stages = vec![
        "Call Riikka, R",
        "Call Riikka, R I",
        "Call Riikka, R I I",
        "Call Riikka, R I I double K",
        "Call Riikka, R I I double K A",
    ];
    for pause_ms in [500u64, 800, 1200, 1800] {
        let parts = [
            (ROOM, 500),
            (VOICE, 1200),
            (ROOM, pause_ms),
            (VOICE, 300),
            (ROOM, pause_ms),
            (VOICE, 300),
            (ROOM, pause_ms),
            (VOICE, 400),
            (ROOM, pause_ms),
            (VOICE, 300),
            (ROOM, 5000),
        ];
        let spoken_end = 500 + 1200 + 4 * pause_ms + 300 + 300 + 400 + 300;
        let (last, _, took) = hear(
            &parts,
            Arc::new(BurstScript {
                stages: stages.clone(),
                delay: Duration::from_millis(50),
            }),
        )
        .await;
        assert_eq!(last.state, LockTalkState::Heard, "pause={pause_ms}ms");
        assert_eq!(
            last.words, "Call Riikka, R I I double K A",
            "pause={pause_ms}ms cut off spelling early"
        );
        let trailing = took
            .checked_sub(Duration::from_millis(spoken_end))
            .expect("ended before last letter finished");
        assert!(
            (Duration::from_millis(1980)..Duration::from_millis(2250)).contains(&trailing),
            "pause={pause_ms}ms expected ~2.0 s trailing wait, got {trailing:?}"
        );
    }

    // A short phrase ending in a single letter with ASR period ("Call Riikka, R.") must NOT
    // trigger PAUSE_AFTER_SHORT_SENTENCE (0.5 s) and must survive a 1.8 s pause.
    let short_spelled = [
        (ROOM, 500),
        (VOICE, 1200),
        (ROOM, 1800),
        (VOICE, 300),
        (ROOM, 5000),
    ];
    let (last, _, _) = hear(
        &short_spelled,
        Arc::new(BurstScript {
            stages: vec!["Call Riikka, R.", "Call Riikka, R I"],
            delay: Duration::from_millis(50),
        }),
    )
    .await;
    assert_eq!(last.state, LockTalkState::Heard);
    assert_eq!(last.words, "Call Riikka, R I");

    // Trailing "double K" and standalone single letter both wait 2.0 s.
    for (first, second) in [
        ("R", "R I"),
        ("double K", "double K A"),
        ("Call Riikka, double", "Call Riikka, double K"),
    ] {
        let parts = [
            (ROOM, 500),
            (VOICE, 500),
            (ROOM, 1800),
            (VOICE, 300),
            (ROOM, 5000),
        ];
        let (last, _, _) = hear(
            &parts,
            Arc::new(BurstScript {
                stages: vec![first, second],
                delay: Duration::from_millis(50),
            }),
        )
        .await;
        assert_eq!(last.state, LockTalkState::Heard, "{first}");
        assert_eq!(last.words, second, "{first} cut off at 1.8 s pause");
    }
}

#[tokio::test(start_paused = true)]
async fn spelling_does_not_end_while_last_words_are_still_being_recognised() {
    // Decode takes 1400 ms (> 1.2 s PAUSE). User pauses 1600 ms after "Call Riikka, R" then says "I".
    let parts = [
        (ROOM, 500),
        (VOICE, 1000),
        (ROOM, 1600),
        (VOICE, 300),
        (ROOM, 5000),
    ];
    let (last, _, _) = hear(
        &parts,
        Arc::new(BurstScript {
            stages: vec!["Call Riikka, R", "Call Riikka, R I"],
            delay: Duration::from_millis(1400),
        }),
    )
    .await;
    assert_eq!(last.state, LockTalkState::Heard);
    assert_eq!(
        last.words, "Call Riikka, R I",
        "ended while last words were still being recognised"
    );

    // An ordinary sentence whose pause-triggered decode finishes at ~1560 ms ends immediately once
    // recognised (does NOT wait out the full 2.0 s spelling window). Keep PRE_ROLL (400 ms) + VOICE
    // under 1 s so `in_between` does not start a second mid-speech decode.
    let ordinary = [(ROOM, 500), (VOICE, 500), (ROOM, 5000)];
    let (last, _, took) = hear(
        &ordinary,
        Arc::new(BurstScript {
            stages: vec!["Turn on the kitchen light."],
            delay: Duration::from_millis(1400),
        }),
    )
    .await;
    assert_eq!(last.state, LockTalkState::Heard);
    assert_eq!(last.words, "Turn on the kitchen light.");
    let trailing = took - Duration::from_millis(1000);
    assert!(
        trailing < Duration::from_millis(1750),
        "ordinary sentence waited past decode completion: {trailing:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn second_press_and_ordinary_sentences_stay_just_as_fast() {
    // Second press / EOF ends at once even when the last words look like spelling.
    let (mut writer, reader) = tokio::io::duplex(VAD_FRAME_BYTES);
    tokio::spawn(async move {
        for (level, ms) in [(ROOM, 300u64), (VOICE, 1000), (ROOM, 200)] {
            for _ in 0..ms / 20 {
                let frame: Vec<u8> = (0..VAD_FRAME_BYTES / 2)
                    .flat_map(|i| (if i % 2 == 0 { level } else { -level }).to_le_bytes())
                    .collect();
                if writer.write_all(&frame).await.is_err() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        // Drop writer to simulate immediate stop on second press.
    });
    let started = Instant::now();
    let last = listen(
        reader,
        Arc::new(BurstScript {
            stages: vec!["Call Riikka, R"],
            delay: Duration::from_millis(50),
        }),
        None,
        |_| {},
    )
    .await;
    let took = started.elapsed();
    assert_eq!(last.state, LockTalkState::Heard);
    assert_eq!(last.words, "Call Riikka, R");
    assert!(
        took < Duration::from_millis(1700),
        "second press waited instead of ending at once: {took:?}"
    );

    // Ordinary sentences stay within <= 0.1 s of baseline (500 ms short, 1200 ms normal).
    let soon = Duration::from_millis(480)..Duration::from_millis(600);
    let normal = Duration::from_millis(1180)..Duration::from_millis(1300);
    let short = [(ROOM, 500), (VOICE, 1500)];
    let long = [(ROOM, 500), (VOICE, 3500)];
    for sentence in [
        "Add milk to my list.",
        "Where am I?",
        "Book a double room.",
        "Make it a double.",
    ] {
        let wait = waited(&short, sentence).await;
        assert!(soon.contains(&wait), "{sentence}: {wait:?}");
    }
    let wait = waited(&long, "Send an email to Bruno Alvarez about tomorrow.").await;
    assert!(normal.contains(&wait), "long ordinary sentence: {wait:?}");
}

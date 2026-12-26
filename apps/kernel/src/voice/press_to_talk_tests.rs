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
async fn row_2513_hey_phone_hears_quiet_minus_54_dbfs_request_without_false_triggering_on_room_noise(
) {
    // -65.2 dBFS room (level 18), -54.05 dBFS quiet 1 m speech (level 65), then -65.2 dBFS silence.
    let (reader, _) = microphone(&[(18, 400), (65, 1_200), (18, 2_500)]);
    let last = listen_with_noise_floor(reader, Arc::new(Words), None, Some(-65.0), |_| {}).await;
    assert_eq!(
        last.state,
        LockTalkState::Heard,
        "quiet -54 dBFS post-wake speech in a -65 dBFS room must be heard, not dropped as NothingHeard: {last:?}"
    );
    assert!(!last.words.is_empty());

    // Pure -62.3 dBFS room noise past NOBODY_SPEAKS (6 s) must still return NothingHeard (zero false triggers).
    let (room_reader, _) = microphone(&[(25, 6_500)]);
    let room_last =
        listen_with_noise_floor(room_reader, Arc::new(Words), None, Some(-62.3), |_| {}).await;
    assert_eq!(
        room_last.state,
        LockTalkState::NothingHeard,
        "steady -62.3 dBFS room noise must not false-trigger post-wake dictation: {room_last:?}"
    );

    // Phone calls and double press (unseeded for_phone_call) must keep the untouched -48.0 dBFS floor.
    let call_detector = BargeInDetector::for_phone_call();
    assert_eq!(call_detector.onset_threshold_dbfs(), -48.0);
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

#[tokio::test]
async fn row2432_voice_check_completes_on_phone_before_sound_leaves_for_remote_stt() {
    struct OrderingVoiceCheck {
        result: VoiceMatch,
        events: Arc<Mutex<Vec<&'static str>>>,
    }

    impl CallerVoiceCheck for OrderingVoiceCheck {
        fn compare(&self, _pcm_16khz: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
            let result = self.result;
            let events = Arc::clone(&self.events);
            Box::pin(async move {
                events.lock().unwrap().push("voice_check_start");
                tokio::time::sleep(Duration::from_millis(80)).await;
                events.lock().unwrap().push("voice_check_done");
                Ok(result)
            })
        }
    }

    struct RemoteOrderingTranscriber {
        events: Arc<Mutex<Vec<&'static str>>>,
    }

    impl CallTranscriber for RemoteOrderingTranscriber {
        fn early_decode(&self) -> bool {
            true
        }

        fn leaves_phone(&self) -> bool {
            true
        }

        fn transcribe_16khz_pcm<'a>(&'a self, _sound: &'a [u8]) -> CallFuture<'a, String> {
            let events = Arc::clone(&self.events);
            Box::pin(async move {
                events.lock().unwrap().push("remote_stt_start");
                Ok("turn on the porch light".to_owned())
            })
        }
    }

    // 1. Another person's voice on a PIN-locked phone: voice check rejects on-phone, ZERO sound leaves.
    let other_events = Arc::new(Mutex::new(Vec::new()));
    let (mic_other, _) = microphone(&[(3_000, 1_400), (0, 2_000)]);
    let heard_other = listen(
        mic_other,
        Arc::new(RemoteOrderingTranscriber {
            events: Arc::clone(&other_events),
        }),
        Some(Arc::new(OrderingVoiceCheck {
            result: VoiceMatch::AnotherVoice,
            events: Arc::clone(&other_events),
        })),
        |_| {},
    )
    .await;
    assert_eq!(heard_other.state, LockTalkState::AnotherVoice);
    let seen_other = other_events.lock().unwrap().clone();
    assert!(
        !seen_other.contains(&"remote_stt_start"),
        "sound must not leave the phone when voice check fails: {seen_other:?}"
    );

    // 2. Owner's voice on a PIN-locked phone: voice check finishes BEFORE remote STT starts.
    let owner_events = Arc::new(Mutex::new(Vec::new()));
    let (mic_owner, _) = microphone(&[(3_000, 1_400), (0, 2_000)]);
    let heard_owner = listen(
        mic_owner,
        Arc::new(RemoteOrderingTranscriber {
            events: Arc::clone(&owner_events),
        }),
        Some(Arc::new(OrderingVoiceCheck {
            result: VoiceMatch::Fits,
            events: Arc::clone(&owner_events),
        })),
        |_| {},
    )
    .await;
    assert_eq!(heard_owner.state, LockTalkState::Heard);
    assert_eq!(heard_owner.words, "turn on the porch light");
    let seen_owner = owner_events.lock().unwrap().clone();
    let check_done = seen_owner
        .iter()
        .rposition(|e| *e == "voice_check_done")
        .expect("voice check must complete");
    let first_remote = seen_owner
        .iter()
        .position(|e| *e == "remote_stt_start")
        .expect("remote STT must run after owner voice fits");
    assert!(
        check_done < first_remote,
        "voice check must complete before any sound leaves for remote STT: {seen_owner:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn row2432_offline_locked_answer_speaks_short_localized_fallback_within_budget() {
    struct ScriptedFeed {
        items: VecDeque<(Duration, Option<String>)>,
    }

    impl SpokenSentenceFeed for ScriptedFeed {
        fn next_sentence(
            &mut self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Option<crate::voice::replies::Piece>> + Send + '_>,
        > {
            let next = self.items.pop_front();
            Box::pin(async move {
                match next {
                    Some((delay, item)) => {
                        if !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        item.map(crate::voice::replies::Piece::whole)
                    }
                    None => None,
                }
            })
        }
    }

    // 1. Offline / stalled agent (no sentence arrives within budget): must emit localized spoken
    // fallback right at the deadline instead of hanging silently.
    let mut stalled = ScriptedFeed {
        items: VecDeque::from([(Duration::from_secs(60), Some("Too late.".into()))]),
    };
    let mut spoken_en = Vec::new();
    let started = Instant::now();
    let (answer_en, used_fallback_en) = collect_spoken_answer(
        &mut stalled,
        Some((OFFLINE_FIRST_SENTENCE_WAIT, offline_spoken_reply("en"))),
        600,
        |sentence, _| spoken_en.push(sentence),
    )
    .await;
    assert!(used_fallback_en);
    assert_eq!(answer_en, "No connection right now.");
    assert_eq!(spoken_en, vec!["No connection right now."]);
    assert_eq!(started.elapsed(), OFFLINE_FIRST_SENTENCE_WAIT);

    // 2. Spanish phone/voice language emits Spanish short phrase.
    let mut empty = ScriptedFeed {
        items: VecDeque::new(),
    };
    let mut spoken_es = Vec::new();
    let (answer_es, used_fallback_es) = collect_spoken_answer(
        &mut empty,
        Some((OFFLINE_FIRST_SENTENCE_WAIT, offline_spoken_reply("es_ES"))),
        600,
        |sentence, _| spoken_es.push(sentence),
    )
    .await;
    assert!(used_fallback_es);
    assert_eq!(answer_es, "Ahora mismo no hay conexión.");
    assert_eq!(spoken_es, vec!["Ahora mismo no hay conexión."]);

    // 3. Normal online agent answering streams all sentences untouched.
    let mut online = ScriptedFeed {
        items: VecDeque::from([
            (Duration::from_secs(1), Some("First sentence.".into())),
            (Duration::from_secs(2), Some("Second sentence.".into())),
        ]),
    };
    let mut spoken_online = Vec::new();
    let (answer_online, used_fallback_online) =
        collect_spoken_answer(&mut online, None, 600, |sentence, _| {
            spoken_online.push(sentence)
        })
        .await;
    assert!(!used_fallback_online);
    assert_eq!(answer_online, "First sentence. Second sentence.");
    assert_eq!(spoken_online, vec!["First sentence.", "Second sentence."]);

    // 4. Online answer taking longer than 30 s (e.g. 31 s with tool calls) must NOT be cut off
    // or replaced with "No connection right now." — the real answer is spoken and shown.
    let mut slow_online = ScriptedFeed {
        items: VecDeque::from([
            (
                Duration::from_secs(31),
                Some("Your flight departs at 18:45.".into()),
            ),
            (Duration::from_secs(1), Some("Gate B12 is open now.".into())),
        ]),
    };
    let mut spoken_slow = Vec::new();
    let (answer_slow, used_fallback_slow) =
        collect_spoken_answer(&mut slow_online, None, 600, |sentence, _| {
            spoken_slow.push(sentence)
        })
        .await;
    assert!(!used_fallback_slow);
    assert_eq!(
        answer_slow,
        "Your flight departs at 18:45. Gate B12 is open now."
    );
    assert_eq!(
        spoken_slow,
        vec!["Your flight departs at 18:45.", "Gate B12 is open now."]
    );

    // 5. Local ask_spoken error while online never speaks "No connection right now."; offline does.
    assert_eq!(ask_error_spoken_line(false, "en"), None);
    assert_eq!(ask_error_spoken_line(false, "es"), None);
    assert_eq!(
        ask_error_spoken_line(true, "en"),
        Some("No connection right now.")
    );
    assert_eq!(
        ask_error_spoken_line(true, "es_ES"),
        Some("Ahora mismo no hay conexión.")
    );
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

#[tokio::test(start_paused = true)]
async fn row_2557_326033dd_matrix_and_guards() {
    struct NoEarlyWords;
    impl CallTranscriber for NoEarlyWords {
        fn early_decode(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let mut fg = 0usize;
            let mut bg = 0usize;
            for frame in sound.as_chunks::<VAD_FRAME_BYTES>().0 {
                let db = crate::dictation::streaming::pcm16_rms_dbfs(frame);
                if db >= -31.0 {
                    fg += 1;
                } else if db >= -46.0 {
                    bg += 1;
                }
            }
            // 45 frames = 900 ms: strictly above the intentional 400 ms lead + 300 ms tail
            // consonant padding (35 frames = 700 ms) so trimmed utterances report owner-only
            // while untrimmed background chatter (hundreds of frames) flags bg_chatter.
            let out = match (fg >= 10, bg >= 45) {
                (true, true) => "owner_sentence bg_chatter".to_owned(),
                (true, false) => "owner_sentence".to_owned(),
                (false, true) => "bg_chatter".to_owned(),
                (false, false) => "quiet_owner".to_owned(),
            };
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                Ok(out)
            })
        }
    }

    fn db_to_level(db: f32) -> i16 {
        (32768.0 * 10.0_f32.powf(db / 20.0))
            .round()
            .clamp(1.0, 32767.0) as i16
    }

    fn varying_tail(levels_db: &[f32], step_ms: u64, total_ms: u64) -> Vec<(i16, u64)> {
        let mut out = Vec::new();
        let mut ms = 0u64;
        let mut idx = 0usize;
        while ms < total_ms {
            let chunk = step_ms.min(total_ms - ms);
            out.push((db_to_level(levels_db[idx % levels_db.len()]), chunk));
            ms += chunk;
            idx += 1;
        }
        out
    }

    async fn run_case(
        name: &str,
        parts: &[(i16, u64)],
        speech_end_ms: u64,
        floor: Option<f32>,
    ) -> (Duration, LockTalk) {
        let (reader, _) = microphone(parts);
        let started = Instant::now();
        let last =
            listen_with_noise_floor(reader, Arc::new(NoEarlyWords), None, floor, |_| {}).await;
        let took = started.elapsed();
        let tail_ms = took.as_millis() as i64 - speech_end_ms as i64 - 50;
        let capped = took >= Duration::from_secs(29);
        println!(
            "R2557_CASE | {name:<54} | floor={:<6} | took={:>6}ms | tail={:>+6}ms | cap={} | state={:?} | words={}",
            floor.map_or("DP".to_owned(), |f| format!("{f:.1}")),
            took.as_millis(),
            tail_ms,
            capped,
            last.state,
            last.words
        );
        (took, last)
    }

    let spk_27 = db_to_level(-27.0);
    let spk_50 = db_to_level(-50.0);
    let spk_54 = db_to_level(-54.0);
    let quiet_66 = db_to_level(-66.0);
    let quiet_65 = db_to_level(-65.0);

    // 1) Deciding case (Req 4 room range -61..-53 dB & -56.8..-53.8 dB & -58.3 dB without voices)
    let room_61_53 = varying_tail(&[-61.0, -58.3, -55.5, -53.0, -55.5, -58.3], 200, 32_000);
    let mut seq_r4 = vec![(db_to_level(-58.3), 400), (spk_27, 1_800)];
    seq_r4.extend_from_slice(&room_61_53);

    let (t_hp65, _) = run_case("req4_room_-61..-53_HP_fl-65", &seq_r4, 2_200, Some(-65.0)).await;
    let (t_hp62, _) = run_case("req4_room_-61..-53_HP_fl-62", &seq_r4, 2_200, Some(-62.0)).await;
    let (t_hp58, _) = run_case("req4_room_-61..-53_HP_fl-58", &seq_r4, 2_200, Some(-58.0)).await;
    let (t_dp, _) = run_case("req4_room_-61..-53_DP_none", &seq_r4, 2_200, None).await;

    let room_568_538 = varying_tail(&[-56.8, -55.3, -53.8, -55.3], 200, 32_000);
    let mut seq_172 = vec![(db_to_level(-55.3), 400), (spk_27, 1_800)];
    seq_172.extend_from_slice(&room_568_538);
    let (t_172, _) = run_case(
        "req4_room_-56.8..-53.8_HP_fl-62",
        &seq_172,
        2_200,
        Some(-62.0),
    )
    .await;

    // 2) (a) Quiet room
    let seq_quiet = vec![(quiet_66, 400), (spk_27, 1_800), (quiet_66, 6_000)];
    let (t_a, l_a) = run_case("a_quiet_-66_HP_fl-66", &seq_quiet, 2_200, Some(-66.0)).await;

    // 3) (b) Steady noise -50 / -45 / -40 dB
    for db in [-50.0_f32, -45.0, -40.0] {
        let mut seq = vec![(db_to_level(db), 400), (spk_27, 1_800)];
        // Add +/-2.5 dB realistic mic ripple so steady fan/AC is not artificially flat to 0.0 dB
        seq.extend(varying_tail(&[db - 1.5, db, db + 1.5, db], 100, 32_000));
        let _ = run_case(
            &format!("b_steady_{db:.0}_HP_fl-62"),
            &seq,
            2_200,
            Some(-62.0),
        )
        .await;
    }

    // 4) (c) Background talkers 6..15 dB quieter (-42, -39, -33 dB behind -27 dB)
    let mut bg_42 = vec![(db_to_level(-42.0), 600), (spk_27, 1_800)];
    bg_42.extend(varying_tail(&[-42.0, -48.0, -40.0, -46.0], 160, 32_000));
    let (t_c15, l_c15) = run_case(
        "c_bgtalker_-42_(-15dB)_HP_fl-62",
        &bg_42,
        2_400,
        Some(-62.0),
    )
    .await;

    let mut bg_39 = vec![(db_to_level(-39.0), 600), (spk_27, 1_800)];
    bg_39.extend(varying_tail(&[-39.0, -46.0, -38.0, -45.0], 160, 32_000));
    let (t_c12, l_c12) = run_case(
        "c_bgtalker_-39_(-12dB)_HP_fl-62",
        &bg_39,
        2_400,
        Some(-62.0),
    )
    .await;

    let mut bg_33 = vec![(db_to_level(-33.0), 600), (spk_27, 1_800)];
    bg_33.extend(varying_tail(&[-33.0, -44.0, -33.0, -44.0], 160, 32_000));
    let _ = run_case("c_bgtalker_-33_(-6dB)_HP_fl-62", &bg_33, 2_400, Some(-62.0)).await;

    // 5) (d) Floor handed over too LOW (-68 in -55 room) and too HIGH (-42 in -65 room)
    let mut seq_low = vec![(db_to_level(-55.0), 400), (spk_27, 1_800)];
    seq_low.extend(varying_tail(&[-57.0, -55.0, -53.0, -55.0], 200, 32_000));
    let (t_dlow, _) = run_case(
        "d_floor_too_low_-68_in_-55_HP",
        &seq_low,
        2_200,
        Some(-68.0),
    )
    .await;
    let (t_dhigh, l_dhigh) = run_case(
        "d_floor_too_high_-42_in_-65_HP",
        &seq_quiet,
        2_200,
        Some(-42.0),
    )
    .await;

    // 6) Quiet 1 m speakers (-50 and -54 dB)
    let seq_q50_quiet = vec![(quiet_65, 400), (spk_50, 1_800), (quiet_65, 6_000)];
    let (t_q50, l_q50) = run_case(
        "guard_quiet_1m_-50_in_-65_HP",
        &seq_q50_quiet,
        2_200,
        Some(-65.0),
    )
    .await;
    let seq_q54_quiet = vec![(quiet_65, 400), (spk_54, 1_800), (quiet_65, 6_000)];
    let (t_q54, l_q54) = run_case(
        "guard_quiet_1m_-54_in_-65_HP",
        &seq_q54_quiet,
        2_200,
        Some(-65.0),
    )
    .await;
    let mut seq_q50_var = vec![(db_to_level(-58.3), 400), (spk_50, 1_800)];
    seq_q50_var.extend_from_slice(&room_61_53);
    let _ = run_case(
        "guard_quiet_-50_in_-61..-53_HP_fl-65",
        &seq_q50_var,
        2_200,
        Some(-65.0),
    )
    .await;

    // 7) Mid-sentence hesitations: 0.8 s and 1.0 s (HP + DP)
    let seq_h08 = vec![
        (quiet_66, 400),
        (spk_27, 1_000),
        (quiet_66, 800),
        (spk_27, 1_000),
        (quiet_66, 6_000),
    ];
    let (t_h08_hp, _) = run_case(
        "guard_hesitation_0.8s_HP_fl-62",
        &seq_h08,
        3_200,
        Some(-62.0),
    )
    .await;
    let (t_h08_dp, _) = run_case("guard_hesitation_0.8s_DP_none", &seq_h08, 3_200, None).await;

    let seq_h10 = vec![
        (quiet_66, 400),
        (spk_27, 1_000),
        (quiet_66, 1_000),
        (spk_27, 1_000),
        (quiet_66, 6_000),
    ];
    let (t_h10_hp, _) = run_case(
        "guard_hesitation_1.0s_HP_fl-62",
        &seq_h10,
        3_400,
        Some(-62.0),
    )
    .await;
    let (t_h10_dp, _) = run_case("guard_hesitation_1.0s_DP_none", &seq_h10, 3_400, None).await;

    // Assertions that MUST fail on unmodified 326033dd and PASS after the repair:
    assert!(
        t_hp65 < Duration::from_secs(5),
        "req4 HP floor -65 hung: {t_hp65:?}"
    );
    assert!(
        t_hp62 < Duration::from_secs(5),
        "req4 HP floor -62 hung: {t_hp62:?}"
    );
    assert!(
        t_hp58 < Duration::from_secs(5),
        "req4 HP floor -58 hung: {t_hp58:?}"
    );
    assert!(
        t_172 < Duration::from_secs(5),
        "req4 -56.8..-53.8 HP hung: {t_172:?}"
    );
    assert!(t_dp < Duration::from_secs(5), "req4 DP hung: {t_dp:?}");
    assert!(t_a < Duration::from_secs(5) && l_a.state == LockTalkState::Heard);
    assert!(
        t_c15 < Duration::from_secs(6) && l_c15.words == "owner_sentence",
        "bg -42 leaked: {t_c15:?} {:?}",
        l_c15.words
    );
    assert!(
        t_c12 < Duration::from_secs(6) && l_c12.words == "owner_sentence",
        "bg -39 leaked: {t_c12:?} {:?}",
        l_c12.words
    );
    assert!(
        t_dlow < Duration::from_secs(5),
        "floor too low hung: {t_dlow:?}"
    );
    assert!(t_dhigh < Duration::from_secs(5) && l_dhigh.state == LockTalkState::Heard);
    assert!(t_q50 < Duration::from_secs(5) && l_q50.state == LockTalkState::Heard);
    assert!(t_q54 < Duration::from_secs(5) && l_q54.state == LockTalkState::Heard);
    assert!(
        t_h08_hp >= Duration::from_millis(4_300) && t_h08_hp < Duration::from_secs(6),
        "0.8s HP cut: {t_h08_hp:?}"
    );
    assert!(
        t_h08_dp >= Duration::from_millis(4_300) && t_h08_dp < Duration::from_secs(6),
        "0.8s DP cut: {t_h08_dp:?}"
    );
    assert!(
        t_h10_hp >= Duration::from_millis(4_500) && t_h10_hp < Duration::from_secs(6),
        "1.0s HP cut: {t_h10_hp:?}"
    );
    assert!(
        t_h10_dp >= Duration::from_millis(4_500) && t_h10_dp < Duration::from_secs(6),
        "1.0s DP cut: {t_h10_dp:?}"
    );
}

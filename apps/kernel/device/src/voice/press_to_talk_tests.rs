// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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
    assert!(!speaker.has_spoken());
    speaker.say(&[1, 2]).await.unwrap();
    assert!(speaker.has_spoken());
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

#[tokio::test]
async fn row_3205_prestarted_speaker_stops_immediately_when_dropped_unused_or_mid_playout() {
    use std::os::unix::fs::PermissionsExt as _;
    let temp = crate::test_support::TestTempDir::new("press-to-talk-prestarted-drop");
    let (player, pid_file) = (temp.path().join("pw-play"), temp.path().join("pid"));
    std::fs::write(
        &player,
        format!(
            "#!/bin/sh\necho $$ > '{0}.tmp'; mv '{0}.tmp' '{0}'\nexec sleep 600\n",
            pid_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&player, std::fs::Permissions::from_mode(0o755)).unwrap();

    // 1. Pre-started speaker dropped unused (e.g. cancelled listen or fallback rate switch) ends at once.
    let speaker = Speaker::start(&player, temp.path(), 24_000).unwrap();
    assert!(!speaker.has_spoken());
    while !pid_file.exists() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let pid = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .to_owned();
    let dropped_at = std::time::Instant::now();
    drop(speaker);
    let runs = |p: &str| {
        std::fs::read_to_string(format!("/proc/{p}/stat")).is_ok_and(|stat| !stat.contains(") Z "))
    };
    while runs(&pid) && dropped_at.elapsed() < Duration::from_secs(2) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        !runs(&pid),
        "pre-started speaker must exit immediately on drop"
    );
    assert!(dropped_at.elapsed() < Duration::from_millis(500));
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

async fn listen_manual<S: tokio::io::AsyncRead + Unpin>(
    recorder: S,
    transcriber: Arc<dyn CallTranscriber>,
    owner: Option<Arc<dyn CallerVoiceCheck>>,
    show: impl Fn(LockTalk),
) -> LockTalk {
    listen_with_mode(
        recorder,
        transcriber,
        owner,
        None,
        None,
        ListenMode::ManualStop,
        None,
        show,
    )
    .await
}

async fn listen_manual_with_owner_filter<S: tokio::io::AsyncRead + Unpin>(
    recorder: S,
    transcriber: Arc<dyn CallTranscriber>,
    owner: Option<Arc<dyn CallerVoiceCheck>>,
    owner_filter: Option<Arc<dyn CallerVoiceCheck>>,
    show: impl Fn(LockTalk),
) -> LockTalk {
    listen_with_mode(
        recorder,
        transcriber,
        owner,
        owner_filter,
        None,
        ListenMode::ManualStop,
        None,
        show,
    )
    .await
}

/// Finite microphone stream that delivers `(level, ms)` segments at real-time 20 ms ticks and
/// then closes with EOF (simulating a human pressing Power or tapping Done speaking).
fn finite_microphone(parts: &[(i16, u64)], initial_delay: Duration) -> DuplexStream {
    let (mut writer, reader) = tokio::io::duplex(VAD_FRAME_BYTES * 8);
    let parts = parts.to_vec();
    tokio::spawn(async move {
        if !initial_delay.is_zero() {
            tokio::time::sleep(initial_delay).await;
        }
        for (level, ms) in parts {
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
        drop(writer);
    });
    reader
}

/// Distinguishes two sentences by amplitude (`4000` = S1, `5200` = S2) or spelling (`4200` = Sp1, `5400` = Sp2).
struct TwoSentenceTranscriber {
    s1: &'static str,
    s2: &'static str,
}

impl CallTranscriber for TwoSentenceTranscriber {
    fn early_decode(&self) -> bool {
        true
    }

    fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
        let mut s1_frames = 0usize;
        let mut s2_frames = 0usize;
        for frame in sound.as_chunks::<VAD_FRAME_BYTES>().0 {
            let peak = frame
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b).unsigned_abs())
                .max()
                .unwrap_or(0);
            if (3200..4600).contains(&peak) {
                s1_frames += 1;
            } else if peak >= 4600 {
                s2_frames += 1;
            }
        }
        let mut parts = Vec::new();
        if s1_frames >= 15 {
            parts.push(self.s1);
        }
        if s2_frames >= 15 {
            parts.push(self.s2);
        }
        let out = parts.join(" ");
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            Ok(out)
        })
    }
}

#[tokio::test(start_paused = true)]
async fn row_3150_double_press_never_cuts_on_short_sentence_pauses_or_room_noise() {
    // Double press (manual stop): short finished first sentence (< 3 s, ends with ".") + 3.0 s
    // natural pause + second sentence, in both calm (-68 dBFS) and room noise (~-42 dBFS, peak ~260).
    // Only the human closing the stream ends it — no pause and no noise may cut off Sentence 2.
    let transcriber = Arc::new(TwoSentenceTranscriber {
        s1: "Check my calendar today.",
        s2: "And message Alex about dinner tonight.",
    });
    for (env_name, bg) in [("calm", ROOM), ("room_noise", 260_i16)] {
        let reader = finite_microphone(
            &[(bg, 400), (4000, 1600), (bg, 3000), (5200, 2200), (bg, 800)],
            Duration::ZERO,
        );
        let log = crate::logging::capture::start();
        let last = listen_manual(reader, Arc::clone(&transcriber) as _, None, |_| {}).await;
        assert_eq!(
            last.state,
            LockTalkState::Heard,
            "double press ({env_name}) must hear both sentences: {last:?}"
        );
        assert!(
            last.words.contains("Check my calendar today.")
                && last.words.contains("And message Alex about dinner tonight."),
            "double press ({env_name}) must not cut off after short first sentence or 3 s pause: {:?}",
            last.words
        );
        let lines = log.records().join("\n");
        assert!(
            lines.contains("end_reason"),
            "double press ({env_name}) must log structured end_reason: {lines}"
        );
        assert!(
            !lines.contains("calendar") && !lines.contains("dinner"),
            "log must never contain spoken words: {lines}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn row_3150_double_press_exceeds_30s_limit_and_keeps_live_words() {
    // 36 s of speech + pauses (> old LONGEST = 30 s) must NOT cut off at 30 s, must keep showing
    // live words while speaking, and must keep all words including speech spoken after 30 s.
    let transcriber = Arc::new(TwoSentenceTranscriber {
        s1: "First part before thirty seconds.",
        s2: "Final sentence spoken after thirty seconds.",
    });
    let mut parts = vec![(ROOM, 400)];
    for _ in 0..5 {
        parts.push((4000, 5000));
        parts.push((ROOM, 1200));
    }
    // Past 31 s now: speak S2 then stop manually at 36 s.
    parts.push((5200, 3000));
    parts.push((ROOM, 400));
    let reader = finite_microphone(&parts, Duration::ZERO);
    let shown = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&shown);
    let started = Instant::now();
    let last = listen_manual(reader, transcriber, None, move |t| {
        seen.lock().unwrap().push((t, started.elapsed()));
    })
    .await;
    assert_eq!(last.state, LockTalkState::Heard);
    assert!(
        started.elapsed() >= Duration::from_secs(34),
        "double press must not cut off at 30 s (ended at {:?})",
        started.elapsed()
    );
    assert!(
        last.words
            .contains("Final sentence spoken after thirty seconds."),
        "speech after 30 s must be captured: {:?}",
        last.words
    );
    let shown = shown.lock().unwrap();
    assert!(
        shown
            .iter()
            .any(|(t, _)| t.state == LockTalkState::Listening && !t.words.is_empty()),
        "understood words must stay visible while speaking"
    );
}

#[tokio::test(start_paused = true)]
async fn row_3150_slow_microphone_waits_for_first_audio_before_showing_listening_and_loses_nothing()
{
    // Slow microphone wake (1.5 s and 2.5 s before first PCM chunk): must NOT claim Listening
    // before audio arrives, and once audio arrives must capture 100% of spoken words without loss.
    let transcriber = Arc::new(TwoSentenceTranscriber {
        s1: "Check my calendar today.",
        s2: "And message Alex about dinner tonight.",
    });
    for delay_ms in [1500_u64, 2500_u64] {
        let reader = finite_microphone(
            &[(ROOM, 400), (4000, 1600), (ROOM, 400)],
            Duration::from_millis(delay_ms),
        );
        let shown = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&shown);
        let started = Instant::now();
        let last = listen_manual(reader, Arc::clone(&transcriber) as _, None, move |t| {
            seen.lock().unwrap().push((t, started.elapsed()));
        })
        .await;
        assert_eq!(last.state, LockTalkState::Heard);
        assert!(
            last.words.contains("Check my calendar today."),
            "slow mic ({delay_ms}ms) must lose no words: {:?}",
            last.words
        );
        let shown = shown.lock().unwrap();
        let first_listening = shown
            .iter()
            .find(|(t, _)| t.state == LockTalkState::Listening)
            .expect("Listening must appear once audio arrives");
        assert!(
            first_listening.1 >= Duration::from_millis(delay_ms - 50),
            "page must not claim Listening before mic audio arrives ({delay_ms}ms, claimed at {:?})",
            first_listening.1
        );
    }
}

#[tokio::test(start_paused = true)]
async fn row_3150_steady_room_noise_is_not_speech_for_double_press_and_hey_phone() {
    // Steady room noise (~-42 dBFS with gentle ambient hum/variation) after speech stops must NOT
    // count as speech and keep either double-press (2 min long_silence) or "Hey phone" (2.5 s)
    // stuck open forever. Also: steady room noise alone (no speech ever) sends nothing.
    let transcriber = Arc::new(TwoSentenceTranscriber {
        s1: "Check my calendar today.",
        s2: "Unused.",
    });
    // Room noise with low-frequency hum + broadband energy around -42 dBFS (peak ~320)
    let room_noise_pcm = |duration_ms: usize, seed: u64| -> Vec<u8> {
        let samples = mic1_room_samples(duration_ms * 16, -44.0, -42.0, seed);
        samples_to_pcm16(&samples)
    };
    let speech_plus_noise = |speech_ms: usize, after_ms: usize, seed: u64| -> DuplexStream {
        let pre = room_noise_pcm(500, seed);
        let mut s_samples = modulated_speech_samples(speech_ms, -22.0, 3.8);
        let bg_s = mic1_room_samples(s_samples.len(), -44.0, -42.0, seed + 1);
        for (a, b) in s_samples.iter_mut().zip(bg_s.iter()) {
            *a = (*a + *b).clamp(-32_767.0, 32_767.0);
        }
        let speech = samples_to_pcm16(&s_samples);
        let tail = room_noise_pcm(after_ms, seed + 2);
        let (mut writer, reader) = tokio::io::duplex(VAD_FRAME_BYTES * 8);
        tokio::spawn(async move {
            for buf in [pre, speech, tail] {
                for frame in buf.as_chunks::<VAD_FRAME_BYTES>().0 {
                    if writer.write_all(frame).await.is_err() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
            std::future::pending::<()>().await;
        });
        reader
    };

    // 1. Double press: speech followed by 130 s of steady room noise -> must close around 120 s
    //    with end_reason=long_silence (not cut early at 0.5 s, not stuck forever in noise) and keep words.
    let log = crate::logging::capture::start();
    let started = Instant::now();
    let last_dp = listen_manual(
        speech_plus_noise(1600, 130_000, 701),
        Arc::clone(&transcriber) as _,
        None,
        |_| {},
    )
    .await;
    let dp_elapsed = started.elapsed();
    assert!(
        dp_elapsed >= Duration::from_secs(115) && dp_elapsed <= Duration::from_secs(128),
        "double press in steady room noise must close at 2 min long_silence (took {dp_elapsed:?})"
    );
    assert_eq!(last_dp.state, LockTalkState::Heard);
    assert!(log.records().join("\n").contains("long_silence"));

    // 2. "Hey phone": speech followed by steady room noise -> must auto-end around main's 1.2 s (not hang).
    let started_hp = Instant::now();
    let last_hp = listen_with_owner_filter_and_noise_floor(
        speech_plus_noise(1600, 20_000, 709),
        transcriber,
        None,
        None,
        Some(-42.0),
        |_| {},
    )
    .await;
    let hp_elapsed = started_hp.elapsed();
    assert_eq!(last_hp.state, LockTalkState::Heard);
    assert!(
        hp_elapsed >= Duration::from_millis(2200) && hp_elapsed <= Duration::from_millis(4500),
        "Hey phone in steady room noise must end promptly after speech (took {hp_elapsed:?})"
    );
}

#[tokio::test(start_paused = true)]
async fn row_3150_double_press_long_silence_keeps_words_and_logs_end_reason_never_words() {
    // Speech followed by 125 s of silence (manual stop never pressed): must NOT cut off during
    // normal pauses (< 115 s), then close at the 2-minute long-silence constant while KEEPING
    // the spoken words and logging end_reason=long_silence (never words).
    let transcriber = Arc::new(TwoSentenceTranscriber {
        s1: "Keep these spoken words.",
        s2: "Unused.",
    });
    let (reader, _) = microphone(&[(ROOM, 400), (4000, 1600), (ROOM, 130_000)]);
    let log = crate::logging::capture::start();
    let started = Instant::now();
    let last = listen_manual(reader, transcriber, None, |_| {}).await;
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_secs(115),
        "double press must wait for long-silence timeout instead of cutting early ({elapsed:?})"
    );
    assert_eq!(last.state, LockTalkState::Heard);
    assert!(
        last.words.contains("Keep these spoken words."),
        "long silence must keep words spoken earlier: {:?}",
        last.words
    );
    let lines = log.records().join("\n");
    assert!(
        lines.contains("long_silence"),
        "long silence must log end_reason=long_silence: {lines}"
    );
    assert!(
        !lines.contains("Keep these spoken words"),
        "log must never contain spoken words: {lines}"
    );
}

#[tokio::test(start_paused = true)]
async fn row_3150_long_locked_dictation_filters_stranger_speech_after_rolling_drain() {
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
                if peak >= 5000 {
                    Ok(VoiceMatch::AnotherVoice)
                } else {
                    Ok(VoiceMatch::Fits)
                }
            })
        }
    }

    // Owner speaks > 16 s across breaths so rolling PCM drain triggers (>= 15 s), followed by
    // a different person speaking at peak 6000 after the drain. Stranger words must still be
    // dropped and never sent under the owner's authority.
    let mut parts = vec![(ROOM, 400)];
    for _ in 0..4 {
        parts.push((4000, 3600));
        parts.push((ROOM, 1400));
    }
    // Past 20 s (after rolling PCM drain): stranger speaks at peak 6000, then manual stop (EOF).
    parts.push((6000, 2000));
    parts.push((ROOM, 400));
    let reader = finite_microphone(&parts, Duration::ZERO);
    let checker: Arc<dyn CallerVoiceCheck> = Arc::new(LoudIsStranger);
    let last = listen_manual_with_owner_filter(
        reader,
        Arc::new(Phone::default()),
        Some(Arc::clone(&checker)),
        Some(checker),
        |_| {},
    )
    .await;
    assert_eq!(last.state, LockTalkState::Heard);
    assert!(
        last.words.contains("4000"),
        "owner speech before drain must be kept: {:?}",
        last.words
    );
    assert!(
        !last.words.contains("6000"),
        "stranger speech after rolling PCM drain must be dropped: {:?}",
        last.words
    );
}

#[tokio::test(start_paused = true)]
async fn row_3150_failed_second_pass_on_drained_chunk_retries_and_never_drops_owner_words() {
    struct LoudIsStranger {
        stranger_rejected: Arc<AtomicBool>,
    }

    impl CallerVoiceCheck for LoudIsStranger {
        fn compare(
            &self,
            speech: Vec<u8>,
        ) -> crate::calls::agent_loop::CallFuture<'static, VoiceMatch> {
            let rejected = Arc::clone(&self.stranger_rejected);
            Box::pin(async move {
                let peak = speech
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|s| i16::from_le_bytes(*s).unsigned_abs())
                    .max()
                    .unwrap_or(0);
                if peak >= 5000 {
                    rejected.store(true, Ordering::SeqCst);
                    Ok(VoiceMatch::AnotherVoice)
                } else {
                    Ok(VoiceMatch::Fits)
                }
            })
        }
    }

    /// Distinguishes owner part 1 (peak 4000), stranger (peak 6000), and owner part 2 (peak 4400).
    /// Fails the first `fail_filtered_calls` clean re-transcriptions of the drained chunk (after
    /// `owner_segment_filter` has rejected the stranger segment and stripped peak 6000).
    struct FlakySecondPassStt {
        stranger_rejected: Arc<AtomicBool>,
        filtered_attempts: Mutex<usize>,
        fail_filtered_calls: usize,
    }

    impl CallTranscriber for FlakySecondPassStt {
        fn early_decode(&self) -> bool {
            true
        }

        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let (mut c1, mut cs, mut c2) = (0usize, 0usize, 0usize);
            for frame in sound.as_chunks::<VAD_FRAME_BYTES>().0 {
                let peak = frame
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i16::from_le_bytes(*b).unsigned_abs())
                    .max()
                    .unwrap_or(0);
                if peak >= 5500 {
                    cs += 1;
                } else if (4200..5500).contains(&peak) {
                    c2 += 1;
                } else if (3500..4200).contains(&peak) {
                    c1 += 1;
                }
            }
            let is_clean_second_pass =
                self.stranger_rejected.load(Ordering::SeqCst) && c1 >= 10 && cs == 0;
            let fail = if is_clean_second_pass {
                let mut n = self.filtered_attempts.lock().unwrap();
                *n += 1;
                *n <= self.fail_filtered_calls
            } else {
                false
            };
            let mut parts = Vec::new();
            if c1 >= 10 {
                parts.push("owner_first");
            }
            if cs >= 10 {
                parts.push("stranger_bad");
            }
            if c2 >= 10 {
                parts.push("owner_second");
            }
            let out = parts.join(" ");
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                if fail {
                    return Err(crate::voice::refuse(
                        "stt_transient",
                        "second pass failed",
                        true,
                    ));
                }
                Ok(out)
            })
        }
    }

    // First 6 s are pure owner speech (peak 4000) so the 5 s owner voice check settles as Fits,
    // followed by stranger speech (peak 6000, 2 s) and more owner speech (peak 4000, 7.6 s) +
    // pause so the > 15 s rolling PCM drain runs on a mixed owner+stranger chunk. After the drain,
    // owner speaks part 2 (peak 4400, 2 s) and ends manually (EOF).
    let make_parts = || {
        vec![
            (ROOM, 400),
            (4000, 6000),
            (ROOM, 400),
            (6000, 2000),
            (ROOM, 400),
            (4000, 7600),
            (ROOM, 1400),
            (4400, 2000),
            (ROOM, 400),
        ]
    };

    // Case 1: second pass fails ONCE on the drained mixed chunk, then succeeds on retry ->
    // ALL owner words (first + second) arrive in order, ZERO stranger words.
    let rejected_once = Arc::new(AtomicBool::new(false));
    let checker_once: Arc<dyn CallerVoiceCheck> = Arc::new(LoudIsStranger {
        stranger_rejected: Arc::clone(&rejected_once),
    });
    let stt_once = Arc::new(FlakySecondPassStt {
        stranger_rejected: rejected_once,
        filtered_attempts: Mutex::new(0),
        fail_filtered_calls: 1,
    });
    let last_recovered = listen_manual_with_owner_filter(
        finite_microphone(&make_parts(), Duration::ZERO),
        Arc::clone(&stt_once) as _,
        Some(Arc::clone(&checker_once)),
        Some(checker_once),
        |_| {},
    )
    .await;
    assert_eq!(
        last_recovered.state,
        LockTalkState::Heard,
        "transient second-pass failure must retry and succeed: {last_recovered:?}"
    );
    assert!(
        last_recovered.words.contains("owner_first")
            && last_recovered.words.contains("owner_second"),
        "all owner words must arrive after retry: {:?}",
        last_recovered.words
    );
    assert!(
        last_recovered.words.find("owner_first") < last_recovered.words.find("owner_second"),
        "owner words must stay in chronological order: {:?}",
        last_recovered.words
    );
    assert!(
        !last_recovered.words.contains("stranger_bad"),
        "stranger words must never be sent: {:?}",
        last_recovered.words
    );
    assert!(
        *stt_once.filtered_attempts.lock().unwrap() >= 2,
        "filtered chunk must have been retried after initial failure"
    );

    // Case 2: second pass ALWAYS fails on a later filtered chunk -> previously understood owner
    // words are never thrown away (ROW3150_FINISH_SHAPE.md), and zero stranger words leak.
    let rejected_always = Arc::new(AtomicBool::new(false));
    let checker_always: Arc<dyn CallerVoiceCheck> = Arc::new(LoudIsStranger {
        stranger_rejected: Arc::clone(&rejected_always),
    });
    let stt_always = Arc::new(FlakySecondPassStt {
        stranger_rejected: rejected_always,
        filtered_attempts: Mutex::new(0),
        fail_filtered_calls: usize::MAX,
    });
    let last_failed = listen_manual_with_owner_filter(
        finite_microphone(&make_parts(), Duration::ZERO),
        Arc::clone(&stt_always) as _,
        Some(Arc::clone(&checker_always)),
        Some(checker_always),
        |_| {},
    )
    .await;
    assert_eq!(
        last_failed.state,
        LockTalkState::Heard,
        "understood owner words must not be thrown away when a later chunk fails: {last_failed:?}"
    );
    assert!(
        last_failed.words.contains("owner_first") && last_failed.words.contains("owner_second"),
        "understood owner words must be preserved: {:?}",
        last_failed.words
    );
    assert!(
        !last_failed.words.contains("stranger_bad"),
        "stranger words must never leak on failure: {:?}",
        last_failed.words
    );
}

/// Gap 1 (Event 979671): in ManualStop, a short first word (< 12 speech frames, e.g. "Hi"/"OK")
/// followed by a breath must NEVER be dropped by pre-roll draining or cleared to "", and pressing
/// Power right after a short single word must still transcribe and return it.
#[tokio::test(start_paused = true)]
async fn row_3150_manual_stop_keeps_short_first_word_across_breath_and_early_power() {
    struct TaggedByAmplitude;

    impl CallTranscriber for TaggedByAmplitude {
        fn early_decode(&self) -> bool {
            true
        }

        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let mut has_hi = false;
            let mut has_rest = false;
            for frame in sound.chunks(VAD_FRAME_BYTES) {
                if frame.len() < 2 {
                    continue;
                }
                let peak = frame
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i16::from_le_bytes(*b).unsigned_abs())
                    .max()
                    .unwrap_or(0);
                if (2500..=3500).contains(&peak) {
                    has_hi = true;
                } else if peak >= 4500 {
                    has_rest = true;
                }
            }
            let out = match (has_hi, has_rest) {
                (true, true) => "Hi please check my mail",
                (true, false) => "Hi",
                (false, true) => "please check my mail",
                (false, false) => "",
            }
            .to_owned();
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok(out)
            })
        }
    }

    // Case A: short 160 ms first word ("Hi", 8 frames < 12), 1.5 s breath, then rest of sentence.
    let shown = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&shown);
    let last = listen_manual(
        finite_microphone(
            &[
                (ROOM, 400),
                (3000, 160),
                (ROOM, 1500),
                (5000, 1600),
                (ROOM, 300),
            ],
            Duration::ZERO,
        ),
        Arc::new(TaggedByAmplitude),
        None,
        move |t| seen.lock().unwrap().push(t),
    )
    .await;
    assert_eq!(last.state, LockTalkState::Heard, "{last:?}");
    assert!(
        last.words.contains("Hi") && last.words.contains("please check my mail"),
        "short first word before a breath must never be dropped in ManualStop: {:?}",
        last.words
    );
    {
        let shown = shown.lock().unwrap();
        let saw_hi_then_cleared = shown.windows(2).any(|w| {
            !w[0].words.is_empty()
                && w[1].state == LockTalkState::Listening
                && w[1].words.is_empty()
        });
        assert!(
            !saw_hi_then_cleared,
            "already-shown words must never be cleared to empty during a breath: {shown:?}"
        );
    }

    // Case B: short 160 ms single word ("Hi") followed immediately by Power press (EOF).
    let single = listen_manual(
        finite_microphone(&[(ROOM, 300), (3000, 160), (ROOM, 200)], Duration::ZERO),
        Arc::new(TaggedByAmplitude),
        None,
        |_| {},
    )
    .await;
    assert_eq!(
        single.state,
        LockTalkState::Heard,
        "short single word ended by Power must be transcribed, not dropped as NothingHeard: {single:?}"
    );
    assert_eq!(single.words, "Hi");
}

/// Gap 2 (Event 979671): rolling PCM drain at >= 15 s in ManualStop must NEVER clear or shrink
/// already-shown tail words on the screen.
#[tokio::test(start_paused = true)]
async fn row_3150_manual_stop_rolling_drain_never_erases_shown_words() {
    struct ChunkWords;

    impl CallTranscriber for ChunkWords {
        fn early_decode(&self) -> bool {
            true
        }

        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let mut tags = Vec::new();
            for (lo, hi, word) in [
                (2600u16, 3200u16, "alpha"),
                (3600u16, 4200u16, "beta"),
                (4600u16, 5200u16, "gamma"),
                (5600u16, 6200u16, "delta"),
            ] {
                let present = sound.chunks(VAD_FRAME_BYTES).any(|frame| {
                    frame
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|b| i16::from_le_bytes(*b).unsigned_abs())
                        .max()
                        .is_some_and(|p| (lo..=hi).contains(&p))
                });
                if present {
                    tags.push(word);
                }
            }
            let text = tags.join(" ");
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok(text)
            })
        }
    }

    // 18+ seconds with breaths so `piece` advances past 4 s and `heard.len()` crosses the 15 s
    // rolling-drain threshold while newer words ("gamma") are already decoded and shown beyond `kept`.
    let parts = [
        (ROOM, 200),
        (2900, 3500), // alpha
        (ROOM, 600),
        (3900, 4500), // beta
        (ROOM, 600),
        (4900, 6500), // gamma -> decoded into `words` while `kept` is still "alpha beta"
        (ROOM, 600),
        (5900, 2000), // delta
        (ROOM, 300),
    ];
    let shown = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&shown);
    let last = listen_manual(
        finite_microphone(&parts, Duration::ZERO),
        Arc::new(ChunkWords),
        None,
        move |t| seen.lock().unwrap().push(t),
    )
    .await;
    assert_eq!(last.state, LockTalkState::Heard, "{last:?}");
    for expected in ["alpha", "beta", "gamma", "delta"] {
        assert!(
            last.words.contains(expected),
            "missing {expected} from final words: {:?}",
            last.words
        );
    }
    let shown = shown.lock().unwrap();
    let mut prev_words = String::new();
    for frame in shown.iter().filter(|t| t.state == LockTalkState::Listening) {
        assert!(
            frame.words.len() >= prev_words.len(),
            "already-shown words vanished or shrank across rolling drain: prev={prev_words:?} next={:?}",
            frame.words
        );
        prev_words = frame.words.clone();
    }
}

/// Gap 3 (Event 979671): in ManualStop, dropping from loud speech to soft speech mid-sentence or at
/// the end right before Power must NEVER lose mid-sentence or trailing soft words.
#[tokio::test(start_paused = true)]
async fn row_3150_manual_stop_preserves_mid_sentence_and_trailing_soft_speech() {
    struct LoudAndSoft;

    impl CallTranscriber for LoudAndSoft {
        fn early_decode(&self) -> bool {
            true
        }

        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let mut has_loud = false;
            let mut has_mid_soft = false;
            let mut has_loud2 = false;
            let mut has_tail_soft = false;
            for frame in sound.chunks(VAD_FRAME_BYTES) {
                let peak = frame
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i16::from_le_bytes(*b).unsigned_abs())
                    .max()
                    .unwrap_or(0);
                if (15000..=20000).contains(&peak) {
                    has_loud = true;
                } else if (280..=380).contains(&peak) {
                    has_mid_soft = true;
                } else if (11000..=14000).contains(&peak) {
                    has_loud2 = true;
                } else if (140..=200).contains(&peak) {
                    has_tail_soft = true;
                }
            }
            let mut out = Vec::new();
            if has_loud {
                out.push("first_loud");
            }
            if has_mid_soft {
                out.push("mid_soft");
            }
            if has_loud2 {
                out.push("second_loud");
            }
            if has_tail_soft {
                out.push("tail_soft");
            }
            let text = out.join(" ");
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok(text)
            })
        }
    }

    // Loud speech (18000, ~-5 dBFS) -> soft mid-sentence speech (330, ~-40 dBFS, well above
    // room noise 12 / -69 dBFS, but below foreground-tracking's raised continue threshold!) ->
    // long breath (2.5 s) -> loud2 (12500) -> breath (2.5 s) -> trailing soft speech (170,
    // ~-46 dBFS, still +23 dB above room noise) right before Power press!
    let parts = [
        (ROOM, 300),
        (18000, 1500), // first_loud
        (330, 1500),   // mid_soft (drops below foreground-tracking continue threshold!)
        (ROOM, 2500),  // breath -> !detector.is_speaking()
        (12500, 1500), // second_loud
        (ROOM, 2500),  // breath -> !detector.is_speaking()
        (170, 1200), // tail_soft right before Power press (below onset threshold while !is_speaking!)
        (ROOM, 120),
    ];
    let last = listen_manual(
        finite_microphone(&parts, Duration::ZERO),
        Arc::new(LoudAndSoft),
        None,
        |_| {},
    )
    .await;
    assert_eq!(last.state, LockTalkState::Heard, "{last:?}");
    for expected in ["first_loud", "mid_soft", "second_loud", "tail_soft"] {
        assert!(
            last.words.contains(expected),
            "missing {expected} in ManualStop soft speech test: {:?}",
            last.words
        );
    }
}

// -----------------------------------------------------------------------------
// Event 988870 (agy4 1-5) phone-realistic RED tests against 2202e5e9c582
// -----------------------------------------------------------------------------

fn level_for_word(id: u16) -> i16 {
    2000_i16 + (id as i16) * 20
}

fn decode_numbered_words(pcm: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur_id: Option<u16> = None;
    let mut cur_frames: usize = 0;
    let flush = |id: Option<u16>, frames: usize, out: &mut Vec<String>| {
        if let Some(id) = id {
            if frames >= 4 {
                out.push(format!("w{id:03}"));
            }
        }
    };
    for frame in pcm.chunks(VAD_FRAME_BYTES) {
        let peak = frame
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b).unsigned_abs())
            .max()
            .unwrap_or(0);
        let id = if (2010..=28_000).contains(&peak) {
            Some((peak - 2000 + 10) / 20)
        } else {
            None
        };
        if id == cur_id {
            cur_frames += 1;
        } else {
            flush(cur_id, cur_frames, &mut out);
            cur_id = id;
            cur_frames = usize::from(id.is_some());
        }
    }
    flush(cur_id, cur_frames, &mut out);
    out
}

/// Phone-speed transcriber: 14 s of audio takes 7.5 s of work (`decodes_slowly = true`).
struct PhoneSpeedNumbered {
    slow: bool,
    ms_per_14s: f64,
}

impl CallTranscriber for PhoneSpeedNumbered {
    fn early_decode(&self) -> bool {
        true
    }

    fn decodes_slowly(&self) -> bool {
        self.slow
    }

    fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
        let text = decode_numbered_words(sound).join(" ");
        let secs = sound.len() as f64 / SECOND_OF_SOUND as f64;
        let delay = Duration::from_secs_f64((secs / 14.0) * (self.ms_per_14s / 1000.0));
        Box::pin(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            Ok(text)
        })
    }
}

/// Phone-speed owner voice check: 14 s of audio takes 7.5 s of work.
struct PhoneSpeedOwnerVoice {
    ms_per_14s: f64,
}

impl CallerVoiceCheck for PhoneSpeedOwnerVoice {
    fn compare(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
        let secs = speech.len() as f64 / SECOND_OF_SOUND as f64;
        let delay = Duration::from_secs_f64((secs / 14.0) * (self.ms_per_14s / 1000.0));
        Box::pin(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            Ok(VoiceMatch::Fits)
        })
    }
}

#[cfg(unix)]
fn real_64kb_pipe_microphone(
    parts: &[(i16, u64)],
) -> (
    tokio::net::unix::pipe::Receiver,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    use std::os::fd::AsRawFd as _;
    let (tx, rx) = tokio::net::unix::pipe::pipe().expect("os pipe");
    #[cfg(target_os = "linux")]
    unsafe {
        let _ = libc::fcntl(tx.as_raw_fd(), libc::F_SETPIPE_SZ, 65_536_i32);
    }
    let dropped = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let dropped_writer = Arc::clone(&dropped);
    let parts = parts.to_vec();
    tokio::spawn(async move {
        if tx.writable().await.is_err() {
            return;
        }
        for (level, ms) in parts {
            for _ in 0..(ms / 20) {
                let frame: Vec<u8> = (0..VAD_FRAME_BYTES / 2)
                    .flat_map(|i| (if i % 2 == 0 { level } else { -level }).to_le_bytes())
                    .collect();
                match tx.try_write(&frame) {
                    Ok(n) if n == frame.len() => {}
                    Ok(_) => {
                        dropped_writer.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        dropped_writer.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(_) => return,
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        drop(tx);
    });
    (rx, dropped)
}

/// RED test A (agy4 1): Real 64 KB OS pipe at real-time speed + phone-speed STT & owner voice
/// check (14 s = 7.5 s work) for 60 s and 3 minutes, both locked (with voice check & owner filter)
/// and open (without). Zero sound blocks may be dropped; zero numbered words missing or duplicated.
#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn agy4_a_phone_speed_real_64kb_pipe_60s_and_3min_locked_and_open() {
    let mut summary = Vec::new();
    for (duration_secs, locked) in [(60_usize, false), (60, true), (180, false), (180, true)] {
        let mut parts = vec![(ROOM, 200_u64)];
        let mut expected = Vec::new();
        let mut elapsed_ms = 200_u64;
        let mut id = 1_u16;
        while elapsed_ms + 1_200 <= (duration_secs as u64) * 1000 {
            parts.push((level_for_word(id), 700));
            expected.push(format!("w{id:03}"));
            elapsed_ms += 700;
            // Realistic mix of normal gaps (200 ms) and breath pauses (600 ms every 5 words, 1500 ms every 15 words).
            let pause = if id.is_multiple_of(15) {
                1500
            } else if id.is_multiple_of(5) {
                600
            } else {
                200
            };
            parts.push((ROOM, pause));
            elapsed_ms += pause;
            id += 1;
        }
        parts.push((ROOM, 200));

        let (reader, dropped) = real_64kb_pipe_microphone(&parts);
        let transcriber: Arc<dyn CallTranscriber> = Arc::new(PhoneSpeedNumbered {
            slow: true,
            ms_per_14s: 7_500.0,
        });
        let voice: Option<Arc<dyn CallerVoiceCheck>> = locked.then(|| {
            Arc::new(PhoneSpeedOwnerVoice {
                ms_per_14s: 7_500.0,
            }) as Arc<dyn CallerVoiceCheck>
        });
        let last = listen_with_mode(
            reader,
            transcriber,
            voice.clone(),
            voice,
            None,
            ListenMode::ManualStop,
            None,
            |_| {},
        )
        .await;
        let dropped_blocks = dropped.load(Ordering::SeqCst);
        let got: Vec<String> = last.words.split_whitespace().map(str::to_owned).collect();
        let missing = expected.iter().filter(|w| !got.contains(*w)).count();
        let mut seen = BTreeSet::new();
        let dups = got.iter().filter(|w| !seen.insert((*w).clone())).count();
        let line = format!(
            "A ({duration_secs}s locked={locked}): state={:?} dropped_blocks={dropped_blocks} expected={} got={} missing={missing} dups={dups}",
            last.state,
            expected.len(),
            got.len()
        );
        eprintln!("{line}");
        if dropped_blocks != 0 || last.state != LockTalkState::Heard || got != expected {
            summary.push(line);
        }
    }
    assert!(
        summary.is_empty(),
        "Test A failures:\n{}",
        summary.join("\n")
    );
}

/// RED test B (agy4 2): Breath pauses of 0.3, 0.6, 1.0, 1.5, and 3.0 s placed at 20 ms steps
/// against the word end; every word must appear exactly once (never missing, never duplicated).
#[tokio::test(start_paused = true)]
async fn agy4_b_breath_pauses_at_20ms_steps_every_word_exactly_once() {
    let expected = vec![
        "w001".to_owned(),
        "w002".to_owned(),
        "w003".to_owned(),
        "w004".to_owned(),
    ];
    let mut b_total = 0usize;
    let mut b_fails = Vec::new();
    for slow in [false, true] {
        for breath_ms in [300_u64, 600, 1000, 1500, 3000] {
            for step_ms in (0_u64..=240).step_by(20) {
                b_total += 1;
                let parts = [
                    (ROOM, 200 + step_ms),
                    (level_for_word(1), 2200 + step_ms),
                    (ROOM, breath_ms),
                    (level_for_word(2), 2200),
                    (ROOM, breath_ms),
                    (level_for_word(3), 2200),
                    (ROOM, breath_ms),
                    (level_for_word(4), 1800),
                    (ROOM, 200),
                ];
                let transcriber: Arc<dyn CallTranscriber> = Arc::new(PhoneSpeedNumbered {
                    slow,
                    ms_per_14s: if slow { 7_500.0 } else { 200.0 },
                });
                let last = listen_manual(
                    finite_microphone(&parts, Duration::ZERO),
                    transcriber,
                    None,
                    |_| {},
                )
                .await;
                let got: Vec<String> = last.words.split_whitespace().map(str::to_owned).collect();
                if got != expected {
                    b_fails.push(format!(
                        "slow={slow} breath={breath_ms}ms step={step_ms}ms got={got:?}"
                    ));
                }
            }
        }
    }
    eprintln!(
        "B summary: failed {}/{b_total}; first 5: {:?}",
        b_fails.len(),
        &b_fails[..b_fails.len().min(5)]
    );
    assert!(
        b_fails.is_empty(),
        "Test B failed {}/{b_total}: {:?}",
        b_fails.len(),
        &b_fails[..b_fails.len().min(5)]
    );
}

/// RED test C (agy4 3): Recogniser answers empty OR shorter for one piece after 14 s; already-shown
/// words must stay on screen and that piece's sound must be kept until written out.
#[tokio::test(start_paused = true)]
async fn agy4_c_empty_or_shorter_decode_after_14s_keeps_shown_words_and_audio() {
    #[derive(Clone, Copy)]
    enum FaultMode {
        EmptyAfter14s,
        ShorterAfter14s,
    }

    struct FlakyAfter14s {
        mode: FaultMode,
        fault_fired: AtomicBool,
    }

    impl CallTranscriber for FlakyAfter14s {
        fn early_decode(&self) -> bool {
            true
        }

        fn decodes_slowly(&self) -> bool {
            true
        }

        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let words = decode_numbered_words(sound);
            let out = if words.iter().any(|w| w == "w008" || w == "w009")
                && !self.fault_fired.swap(true, Ordering::SeqCst)
            {
                match self.mode {
                    FaultMode::EmptyAfter14s => String::new(),
                    FaultMode::ShorterAfter14s => {
                        if words.len() > 1 {
                            words[..1].join(" ")
                        } else {
                            String::new()
                        }
                    }
                }
            } else {
                words.join(" ")
            };
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(80)).await;
                Ok(out)
            })
        }
    }

    let mut parts = vec![(ROOM, 200_u64)];
    let mut expected = Vec::new();
    for id in 1_u16..=12 {
        parts.push((level_for_word(id), 1300));
        expected.push(format!("w{id:03}"));
        parts.push((ROOM, 400));
    }

    let mut c_fails = Vec::new();
    for (label, mode) in [
        ("empty_after_14s", FaultMode::EmptyAfter14s),
        ("shorter_after_14s", FaultMode::ShorterAfter14s),
    ] {
        let shown = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&shown);
        let flaky = Arc::new(FlakyAfter14s {
            mode,
            fault_fired: AtomicBool::new(false),
        });
        let last = listen_manual(
            finite_microphone(&parts, Duration::ZERO),
            flaky.clone(),
            None,
            move |t| seen.lock().unwrap().push(t),
        )
        .await;
        let fired = flaky.fault_fired.load(Ordering::SeqCst);
        let frames = shown.lock().unwrap();
        let mut prev = String::new();
        let mut shrink_msg = None;
        for f in frames
            .iter()
            .filter(|t| t.state == LockTalkState::Listening)
        {
            if f.words.len() < prev.len() && shrink_msg.is_none() {
                shrink_msg = Some(format!("shrank {:?} -> {:?}", prev, f.words));
            }
            prev = f.words.clone();
        }
        let got: Vec<String> = last.words.split_whitespace().map(str::to_owned).collect();
        let line = format!(
            "C ({label}): fired={fired} shrink={shrink_msg:?} final_exact={} got={got:?}",
            got == expected
        );
        eprintln!("{line}");
        if !fired || shrink_msg.is_some() || got != expected {
            c_fails.push(line);
        }
    }
    assert!(
        c_fails.is_empty(),
        "Test C failures:\n{}",
        c_fails.join("\n")
    );
}

/// RED test D (agy4 4): Steady noise at -40, -36, and -30 dBFS + one single click, then silence
/// must end after 2 minutes with nothing sent; speech in between must restart the 2 minutes.
#[tokio::test(start_paused = true)]
async fn agy4_d_steady_noise_minus40_36_30_and_click_ends_at_2min_speech_resets() {
    fn steady_noise_with_click_stream(
        noise_db: f64,
        total_secs: usize,
        with_speech_at_90s: bool,
    ) -> DuplexStream {
        let (mut writer, reader) = tokio::io::duplex(VAD_FRAME_BYTES * 8);
        tokio::spawn(async move {
            let mut rng: u64 = 0xD4D4_0001 ^ (noise_db.to_bits());
            let mut next_u = || -> f64 {
                rng = rng
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let u = ((rng >> 11) as f64) / ((1_u64 << 53) as f64);
                u * 2.0 - 1.0
            };
            // White/broadband steady noise scaled to target dBFS (RMS = amp / sqrt(3)).
            let noise_peak = 10.0_f64.powf(noise_db / 20.0) * 32_768.0 * 3.0_f64.sqrt();
            let click_peak = 10.0_f64.powf(-15.0 / 20.0) * 32_768.0;
            let speech_peak = 10.0_f64.powf(-18.0 / 20.0) * 32_768.0;
            let total_frames = total_secs * 50;
            for f in 0..total_frames {
                let mut buf = Vec::with_capacity(VAD_FRAME_BYTES);
                // One single 40 ms click at t = 5.00 s (frames 250..252).
                let is_click = (250..252).contains(&f);
                // Optional 2 s real speech at t = 90.00..92.00 s (frames 4500..4600).
                let is_speech = with_speech_at_90s && (4500..4600).contains(&f);
                for k in 0..(VAD_FRAME_BYTES / 2) {
                    let mut s = next_u() * noise_peak;
                    if is_click {
                        let t = (f * 320 + k) as f64 / 16_000.0;
                        s += click_peak * (2.0 * std::f64::consts::PI * 1000.0 * t).sin();
                    }
                    if is_speech {
                        let t = (f * 320 + k) as f64 / 16_000.0;
                        let env = 0.7 + 0.3 * (2.0 * std::f64::consts::PI * 4.0 * t).sin();
                        s += speech_peak * env * (2.0 * std::f64::consts::PI * 650.0 * t).sin();
                    }
                    let sample = s.clamp(-32_767.0, 32_767.0) as i16;
                    buf.extend_from_slice(&sample.to_le_bytes());
                }
                if writer.write_all(&buf).await.is_err() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        reader
    }

    /// Realistic transcriber for D: only returns words when the 650 Hz speech signal is actually present.
    struct OnlySpeech650Hz;
    impl CallTranscriber for OnlySpeech650Hz {
        fn early_decode(&self) -> bool {
            true
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let mut hits = 0usize;
            for frame in sound.chunks(VAD_FRAME_BYTES) {
                let samples: Vec<f64> = frame
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| f64::from(i16::from_le_bytes(*b)) / 32_768.0)
                    .collect();
                let n = samples.len();
                if n < 160 {
                    continue;
                }
                let w = 2.0 * std::f64::consts::PI * 650.0 / 16_000.0;
                let (mut re, mut im) = (0.0, 0.0);
                for (i, &x) in samples.iter().enumerate() {
                    re += x * (w * i as f64).cos();
                    im += x * (w * i as f64).sin();
                }
                let p650 = (re * re + im * im) / ((n * n) as f64);
                if p650 > 0.002 {
                    hits += 1;
                }
            }
            let text = if hits >= 20 {
                "w001 w002".to_owned()
            } else {
                String::new()
            };
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok(text)
            })
        }
    }

    let mut d_fails = Vec::new();
    // D1: Steady noise at -40, -36, -30 dBFS + one single click at t=5 s -> ends at ~120 s, NothingHeard.
    for noise_db in [-40.0_f64, -36.0, -30.0] {
        let started = Instant::now();
        let last = listen_manual(
            steady_noise_with_click_stream(noise_db, 180, false),
            Arc::new(OnlySpeech650Hz),
            None,
            |_| {},
        )
        .await;
        let elapsed = started.elapsed();
        let ok = last.state == LockTalkState::NothingHeard
            && elapsed >= Duration::from_secs(118)
            && elapsed <= Duration::from_secs(130);
        let line = format!(
            "D1 ({noise_db} dBFS + click): state={:?} elapsed={elapsed:?} words={:?}",
            last.state, last.words
        );
        eprintln!("{line}");
        if !ok {
            d_fails.push(line);
        }
    }

    // D2: Steady -40 dBFS noise, real speech at 90..92 s, then noise -> 2 min restarts from 92 s (~212 s), keeps words.
    let started = Instant::now();
    let last = listen_manual(
        steady_noise_with_click_stream(-40.0, 260, true),
        Arc::new(OnlySpeech650Hz),
        None,
        |_| {},
    )
    .await;
    let elapsed = started.elapsed();
    let d2_ok = last.state == LockTalkState::Heard
        && last.words.contains("w001 w002")
        && elapsed >= Duration::from_secs(208)
        && elapsed <= Duration::from_secs(222);
    let line = format!(
        "D2 (-40 dBFS + speech@90s): state={:?} elapsed={elapsed:?} words={:?}",
        last.state, last.words
    );
    eprintln!("{line}");
    if !d2_ok {
        d_fails.push(line);
    }

    // D3 & D4 (Event 993664):
    // - D3: speaking softly (-32 dBFS) in a quiet room (-68 dBFS) for > 2 min with 25-30 s pauses
    // - D4: speaking normally (-16 dBFS) over -30 dBFS steady noise for > 2 min with 25-30 s pauses
    // Neither may end early, and every spoken word must be present in order.
    fn long_speech_with_pauses_stream(
        noise_db: f64,
        speech_db: f64,
        bursts: &[(usize, usize, u16)],
        total_secs: usize,
    ) -> DuplexStream {
        let (mut writer, reader) = tokio::io::duplex(VAD_FRAME_BYTES * 8);
        let bursts = bursts.to_vec();
        tokio::spawn(async move {
            let mut rng: u64 = 0xD3D4_0001 ^ (noise_db.to_bits()) ^ (speech_db.to_bits());
            let mut next_u = || -> f64 {
                rng = rng
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let u = ((rng >> 11) as f64) / ((1_u64 << 53) as f64);
                u * 2.0 - 1.0
            };
            let noise_peak = 10.0_f64.powf(noise_db / 20.0) * 32_768.0 * 3.0_f64.sqrt();
            let speech_peak = 10.0_f64.powf(speech_db / 20.0) * 32_768.0 * 2.0_f64.sqrt();
            let total_frames = total_secs * 50;
            for f in 0..total_frames {
                let mut buf = Vec::with_capacity(VAD_FRAME_BYTES);
                let active_id = bursts
                    .iter()
                    .find(|&&(s_sec, e_sec, _)| f >= s_sec * 50 && f < e_sec * 50)
                    .map(|&(_, _, id)| id);
                for k in 0..(VAD_FRAME_BYTES / 2) {
                    let mut s = next_u() * noise_peak;
                    if let Some(id) = active_id {
                        let t = (f * 320 + k) as f64 / 16_000.0;
                        let freq = 500.0 + 60.0 * f64::from(id);
                        let env = 0.75 + 0.25 * (2.0 * std::f64::consts::PI * 4.0 * t).sin();
                        s += speech_peak * env * (2.0 * std::f64::consts::PI * freq * t).sin();
                    }
                    let sample = s.clamp(-32_767.0, 32_767.0) as i16;
                    buf.extend_from_slice(&sample.to_le_bytes());
                }
                if writer.write_all(&buf).await.is_err() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        reader
    }

    struct FreqCodedSpeech;
    impl CallTranscriber for FreqCodedSpeech {
        fn early_decode(&self) -> bool {
            true
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let mut out = Vec::new();
            let mut current: Option<u16> = None;
            let mut run = 0usize;
            for frame in sound.chunks(VAD_FRAME_BYTES) {
                let samples: Vec<f64> = frame
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| f64::from(i16::from_le_bytes(*b)) / 32_768.0)
                    .collect();
                let n = samples.len();
                if n < 160 {
                    continue;
                }
                let mut best_id = None;
                let mut best_p = 0.00004_f64;
                for id in 1_u16..=6 {
                    let freq = 500.0 + 60.0 * f64::from(id);
                    let w = 2.0 * std::f64::consts::PI * freq / 16_000.0;
                    let (mut re, mut im) = (0.0, 0.0);
                    for (i, &x) in samples.iter().enumerate() {
                        re += x * (w * i as f64).cos();
                        im += x * (w * i as f64).sin();
                    }
                    let p = (re * re + im * im) / ((n * n) as f64);
                    if p > best_p {
                        best_p = p;
                        best_id = Some(id);
                    }
                }
                if best_id == current && best_id.is_some() {
                    run += 1;
                } else {
                    if let Some(id) = current {
                        if run >= 20 {
                            let tok = format!("w{id:03}");
                            if out.last() != Some(&tok) {
                                out.push(tok);
                            }
                        }
                    }
                    current = best_id;
                    run = usize::from(best_id.is_some());
                }
            }
            if let Some(id) = current {
                if run >= 20 {
                    let tok = format!("w{id:03}");
                    if out.last() != Some(&tok) {
                        out.push(tok);
                    }
                }
            }
            let text = out.join(" ");
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok(text)
            })
        }
    }

    let bursts = [
        (5_usize, 7_usize, 1_u16),
        (32, 34, 2),
        (60, 62, 3),
        (90, 92, 4),
        (118, 120, 5),
        (142, 144, 6),
    ];
    let expected_long = vec!["w001", "w002", "w003", "w004", "w005", "w006"];
    for (label, noise_db, speech_db) in [
        (
            "D3 (soft -32 dBFS in -68 dBFS quiet, >2 min)",
            -68.0_f64,
            -32.0_f64,
        ),
        (
            "D4 (normal -16 dBFS over -30 dBFS noise, >2 min)",
            -30.0_f64,
            -16.0_f64,
        ),
    ] {
        let started = Instant::now();
        let last = listen_manual(
            long_speech_with_pauses_stream(noise_db, speech_db, &bursts, 148),
            Arc::new(FreqCodedSpeech),
            None,
            |_| {},
        )
        .await;
        let elapsed = started.elapsed();
        let got: Vec<&str> = last.words.split_whitespace().collect();
        let ok = last.state == LockTalkState::Heard
            && elapsed >= Duration::from_secs(146)
            && got == expected_long;
        let line = format!(
            "{label}: state={:?} elapsed={elapsed:?} got={got:?}",
            last.state
        );
        eprintln!("{line}");
        if !ok {
            d_fails.push(line);
        }
    }
    assert!(
        d_fails.is_empty(),
        "Test D failures:\n{}",
        d_fails.join("\n")
    );
}

/// Regression test for agy4 5: soft last words in "Hey phone" (AutoEnd) must NOT be cut off
/// earlier than `main` after a loud start.
#[tokio::test(start_paused = true)]
async fn agy4_5_hey_phone_soft_last_words_not_cut_worse_than_main() {
    // Loud start (-20 dBFS, 2.0 s) -> 0.4 s gap -> soft last words (1.5 s at -32, -34, -36 dBFS,
    // still +29..+33 dB above -65 dBFS quiet room!) -> 4.0 s quiet room.
    for soft_db in [-32.0_f64, -34.0, -36.0] {
        let mut samples = vec![0.0_f64; 3 * 320];
        let mut room = mic1_room_samples(16_000 * 9, -62.0, -68.0, 0xA405);
        let loud = modulated_speech_samples(2_000, -20.0, 4.2);
        let soft = modulated_speech_samples(1_500, soft_db, 4.2);
        for (i, &s) in loud.iter().enumerate() {
            room[8_000 + i] += s;
        }
        // Soft tail starts at 2.9 s (sample 46_400) and ends at 4.4 s (sample 70_400).
        for (i, &s) in soft.iter().enumerate() {
            room[46_400 + i] += s;
        }
        samples.extend(room);
        let pcm = samples_to_pcm16(&samples);

        let mut det = BargeInDetector::for_phone_mic().ending_after(PAUSE);
        let mut ended_at = None;
        for (idx, frame) in pcm.chunks(VAD_FRAME_BYTES).enumerate() {
            for ev in det.feed_pcm_events(frame) {
                if ev == BargeInEvent::SpeechEnded {
                    ended_at = Some(idx * 20);
                }
            }
        }
        // True tail ends at 4400 ms; with 1200 ms PAUSE, SpeechEnded must be >= 5500 ms.
        assert!(
            ended_at.is_some_and(|ms| ms >= 5500),
            "agy4 5 (soft_db={soft_db}): soft last words were cut off early at {ended_at:?}ms (expected >= 5500ms)"
        );
    }
}

// -----------------------------------------------------------------------------
// Event 1004589 / 1004571 / 1001852 RED tests (proved RED on 7b997a6ea4db)
// -----------------------------------------------------------------------------

/// RED 1 (agy4 #1): Cut before preview end with differing punctuation/case must NEVER double words
/// on screen or in the final sent prompt.
#[tokio::test(start_paused = true)]
async fn r3150_red1_cut_before_preview_end_with_different_punctuation_never_doubles_words() {
    struct PunctuationShiftStt;
    impl CallTranscriber for PunctuationShiftStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let words = decode_numbered_words(sound);
            let has_first = words.iter().any(|w| w == "w001");
            let has_second = words.iter().any(|w| w == "w002");
            let text = match (has_first, has_second) {
                (true, true) => "Hello world, how are you".to_owned(),
                (true, false) => "Hello world.".to_owned(),
                (false, true) => "how are you".to_owned(),
                (false, false) => String::new(),
            };
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok(text)
            })
        }
    }

    // Continuous 5.3 s speech with NO breath >= 240 ms:
    // w001 (200..3800 ms) -> 100 ms dip (3800..3900 ms) -> w002 (3900..5200 ms).
    // At t = 4.0 s, live_preview sees w001 + w002 ("Hello world, how are you", preview_end = 4.0 s).
    // At t = 5.0 s, quietest() in LOOK_BACK (3.8..5.0 s) cuts at 3.85 s < preview_end (4.0 s) ->
    // CommitJob([0..3.85 s]) returns "Hello world." (period instead of comma).
    let parts = [
        (ROOM, 200_u64),
        (level_for_word(1), 3_600),
        (ROOM, 100),
        (level_for_word(2), 1_300),
        (ROOM, 100),
    ];
    let shown = Arc::new(Mutex::new(Vec::<LockTalk>::new()));
    let seen = Arc::clone(&shown);
    let last = listen_manual(
        finite_microphone(&parts, Duration::ZERO),
        Arc::new(PunctuationShiftStt),
        None,
        move |t| seen.lock().unwrap().push(t),
    )
    .await;

    let frames = shown.lock().unwrap();
    for f in frames
        .iter()
        .filter(|t| t.state == LockTalkState::Listening)
    {
        assert!(
            f.words.matches("Hello world").count() <= 1,
            "doubled phrase on screen: {:?}",
            f.words
        );
    }
    assert_eq!(last.state, LockTalkState::Heard, "{last:?}");
    assert_eq!(
        last.words.matches("Hello world").count(),
        1,
        "final prompt doubled or lost 'Hello world': {:?}",
        last.words
    );
    assert_eq!(
        last.words.matches("how are you").count(),
        1,
        "final prompt doubled or lost 'how are you': {:?}",
        last.words
    );
}

/// RED 2 (agy4 #2): A piece that returns shorter, empty, or failed followed by silence must NOT
/// cause a 20 ms retry storm during silence, must keep its audio, and must recover once at turn end
/// (or report Failed cleanly without spamming STT).
#[tokio::test(start_paused = true)]
async fn r3150_red2_shorter_empty_or_failed_piece_then_silence_no_retry_storm_and_recovers_at_end()
{
    use std::sync::atomic::AtomicUsize;

    #[derive(Clone, Copy)]
    enum Fault {
        Shorter,
        Empty,
        PersistentFailWithShown,
        PersistentFailNoWords,
    }

    struct FlakyBreathStt {
        fault: Fault,
        started: Instant,
        long_calls: AtomicUsize,
    }

    impl CallTranscriber for FlakyBreathStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let ms = sound.len() * 1000 / SECOND_OF_SOUND;
            let words = decode_numbered_words(sound);
            let full = "one two three four five".to_owned();
            // Live preview at 1 s and 2 s shows the full 5 words (sound <= 2.3 s).
            // Once the breath commit (>= 2.5 s) arrives, fault during the silence window
            // (< 4.5 s elapsed); at turn end (>= 4.5 s elapsed), recover on the single end retry!
            let (out, err) = if words.is_empty() {
                (String::new(), false)
            } else if matches!(self.fault, Fault::PersistentFailNoWords) {
                if ms >= 2_500 {
                    self.long_calls.fetch_add(1, Ordering::SeqCst);
                }
                (String::new(), true)
            } else if ms >= 2_500 {
                self.long_calls.fetch_add(1, Ordering::SeqCst);
                let in_mid_turn_silence = self.started.elapsed() < Duration::from_millis(4_500);
                match self.fault {
                    Fault::Shorter if in_mid_turn_silence => ("one two".to_owned(), false),
                    Fault::Empty if in_mid_turn_silence => (String::new(), false),
                    Fault::PersistentFailWithShown => (String::new(), true),
                    _ => (full, false),
                }
            } else {
                (full, false)
            };
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                if err {
                    return Err(crate::voice::refuse("stt_fail", "boom", true));
                }
                Ok(out)
            })
        }
    }

    // 2.4 s speech followed by 2.5 s of silence (125 frames!), then manual end (EOF).
    let parts = [(ROOM, 200_u64), (level_for_word(1), 2_400), (ROOM, 2_500)];

    for (label, fault) in [
        ("shorter", Fault::Shorter),
        ("empty", Fault::Empty),
        ("persistent_fail_with_shown", Fault::PersistentFailWithShown),
        ("persistent_fail_no_words", Fault::PersistentFailNoWords),
    ] {
        let stt = Arc::new(FlakyBreathStt {
            fault,
            started: Instant::now(),
            long_calls: AtomicUsize::new(0),
        });
        let last = listen_manual(
            finite_microphone(&parts, Duration::ZERO),
            Arc::clone(&stt) as _,
            None,
            |_| {},
        )
        .await;
        let calls = stt.long_calls.load(Ordering::SeqCst);
        eprintln!(
            "RED2 ({label}): state={:?} calls={calls} words={:?}",
            last.state, last.words
        );
        assert!(
            calls <= 2,
            "RED2 ({label}): retry storm during silence — expected <= 2 commit calls (1 mid-turn + 1 end retry), got {calls}"
        );
        match fault {
            Fault::Shorter | Fault::Empty | Fault::PersistentFailWithShown => {
                assert_eq!(last.state, LockTalkState::Heard, "RED2 ({label}): {last:?}");
                assert_eq!(
                    last.words, "one two three four five",
                    "RED2 ({label}): lost words after silence"
                );
            }
            Fault::PersistentFailNoWords => {
                assert_eq!(
                    last.state,
                    LockTalkState::Failed,
                    "RED2 ({label}): {last:?}"
                );
                assert!(last.words.is_empty(), "RED2 ({label}): {last:?}");
            }
        }
    }
}

/// RED 3 (orch21 C / agy4 #4): Steady noise louder than -28 dBFS (e.g. -25 dBFS) AND -30 dBFS
/// must end at 2 minutes with NothingHeard (and zero STT work on pure startup noise), while real
/// speech over -25 dBFS noise for > 2 minutes stays open and returns every word.
#[tokio::test(start_paused = true)]
async fn r3150_red3_steady_minus25_dbfs_noise_ends_at_2min_while_speech_over_noise_stays_open() {
    use std::sync::atomic::AtomicUsize;

    fn noise_and_optional_speech(
        noise_db: f64,
        speech_db: f64,
        bursts: &[(usize, usize, u16)],
        total_secs: usize,
    ) -> DuplexStream {
        let (mut writer, reader) = tokio::io::duplex(VAD_FRAME_BYTES * 8);
        let bursts = bursts.to_vec();
        tokio::spawn(async move {
            let mut rng: u64 = 0x2525_0001 ^ noise_db.to_bits() ^ speech_db.to_bits();
            let mut next_u = || -> f64 {
                rng = rng
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let u = ((rng >> 11) as f64) / ((1_u64 << 53) as f64);
                u * 2.0 - 1.0
            };
            let noise_peak = 10.0_f64.powf(noise_db / 20.0) * 32_768.0 * 3.0_f64.sqrt();
            let speech_peak = 10.0_f64.powf(speech_db / 20.0) * 32_768.0 * 2.0_f64.sqrt();
            for f in 0..(total_secs * 50) {
                let mut buf = Vec::with_capacity(VAD_FRAME_BYTES);
                let active_id = bursts
                    .iter()
                    .find(|&&(s_sec, e_sec, _)| f >= s_sec * 50 && f < e_sec * 50)
                    .map(|&(_, _, id)| id);
                for k in 0..(VAD_FRAME_BYTES / 2) {
                    let mut s = next_u() * noise_peak;
                    if let Some(id) = active_id {
                        let t = (f * 320 + k) as f64 / 16_000.0;
                        let freq = 500.0 + 60.0 * f64::from(id);
                        let env = 0.75 + 0.25 * (2.0 * std::f64::consts::PI * 4.0 * t).sin();
                        s += speech_peak * env * (2.0 * std::f64::consts::PI * freq * t).sin();
                    }
                    let sample = s.clamp(-32_767.0, 32_767.0) as i16;
                    buf.extend_from_slice(&sample.to_le_bytes());
                }
                if writer.write_all(&buf).await.is_err() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        reader
    }

    struct CountingFreqStt {
        calls: AtomicUsize,
    }
    impl CallTranscriber for CountingFreqStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mut out = Vec::new();
            let mut current: Option<u16> = None;
            let mut run = 0usize;
            for frame in sound.chunks(VAD_FRAME_BYTES) {
                let samples: Vec<f64> = frame
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| f64::from(i16::from_le_bytes(*b)) / 32_768.0)
                    .collect();
                let n = samples.len();
                if n < 160 {
                    continue;
                }
                let mut best_id = None;
                let mut best_p = 0.0002_f64;
                for id in 1_u16..=6 {
                    let freq = 500.0 + 60.0 * f64::from(id);
                    let w = 2.0 * std::f64::consts::PI * freq / 16_000.0;
                    let (mut re, mut im) = (0.0, 0.0);
                    for (i, &x) in samples.iter().enumerate() {
                        re += x * (w * i as f64).cos();
                        im += x * (w * i as f64).sin();
                    }
                    let p = (re * re + im * im) / ((n * n) as f64);
                    if p > best_p {
                        best_p = p;
                        best_id = Some(id);
                    }
                }
                if best_id == current && best_id.is_some() {
                    run += 1;
                } else {
                    if let Some(id) = current {
                        if run >= 20 {
                            let tok = format!("w{id:03}");
                            if out.last() != Some(&tok) {
                                out.push(tok);
                            }
                        }
                    }
                    current = best_id;
                    run = usize::from(best_id.is_some());
                }
            }
            if let Some(id) = current {
                if run >= 20 {
                    let tok = format!("w{id:03}");
                    if out.last() != Some(&tok) {
                        out.push(tok);
                    }
                }
            }
            let text = out.join(" ");
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok(text)
            })
        }
    }

    // (a) Pure steady -25 dBFS and -30 dBFS noise -> ends around 120 s with NothingHeard and 0 STT calls.
    for noise_db in [-25.0_f64, -30.0] {
        let stt = Arc::new(CountingFreqStt {
            calls: AtomicUsize::new(0),
        });
        let started = Instant::now();
        let last = listen_manual(
            noise_and_optional_speech(noise_db, -90.0, &[], 150),
            Arc::clone(&stt) as _,
            None,
            |_| {},
        )
        .await;
        let elapsed = started.elapsed();
        let calls = stt.calls.load(Ordering::SeqCst);
        eprintln!(
            "RED3 pure noise ({noise_db} dBFS): state={:?} elapsed={elapsed:?} stt_calls={calls}",
            last.state
        );
        assert_eq!(
            last.state,
            LockTalkState::NothingHeard,
            "{noise_db} dBFS: {last:?}"
        );
        assert!(
            elapsed >= Duration::from_secs(118) && elapsed <= Duration::from_secs(128),
            "{noise_db} dBFS steady noise did not end at 2 min (elapsed={elapsed:?})"
        );
        assert_eq!(
            calls, 0,
            "{noise_db} dBFS pure steady noise must not invoke STT/Understanding (calls={calls})"
        );
    }

    // (b) Real speech (-14 dBFS) over steady -25 dBFS noise for > 2 min -> stays open, all 6 words heard.
    let bursts = [
        (5_usize, 7_usize, 1_u16),
        (32, 34, 2),
        (60, 62, 3),
        (90, 92, 4),
        (118, 120, 5),
        (142, 144, 6),
    ];
    let stt = Arc::new(CountingFreqStt {
        calls: AtomicUsize::new(0),
    });
    let started = Instant::now();
    let last = listen_manual(
        noise_and_optional_speech(-25.0, -14.0, &bursts, 148),
        stt,
        None,
        |_| {},
    )
    .await;
    let elapsed = started.elapsed();
    let got: Vec<&str> = last.words.split_whitespace().collect();
    eprintln!(
        "RED3 speech over -25 dBFS noise: state={:?} elapsed={elapsed:?} got={got:?}",
        last.state
    );
    assert_eq!(last.state, LockTalkState::Heard, "{last:?}");
    assert!(
        elapsed >= Duration::from_secs(146),
        "ended early at {elapsed:?}"
    );
    assert_eq!(got, vec!["w001", "w002", "w003", "w004", "w005", "w006"]);
}

/// RED 4 (contacts 1001852): Live display during Listening must NEVER wipe 11 -> 0 chars
/// ('Afternoon I' -> '') or shrink 152 -> 128 chars (dropping the last clause mid-listening).
#[tokio::test(start_paused = true)]
async fn r3150_red4_live_display_never_wipes_11_to_0_or_shrinks_152_to_128() {
    use std::sync::atomic::AtomicUsize;

    struct ContactsShrinkStt {
        calls: AtomicUsize,
        mode: &'static str,
    }
    impl CallTranscriber for ContactsShrinkStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let words = decode_numbered_words(sound);
            let text = match self.mode {
                "wipe_11_to_0" => match n {
                    0 => "Afternoon I".to_owned(), // 11 chars!
                    1 => String::new(),            // tries to wipe 11 -> 0!
                    2 => "After I".to_owned(),     // tries to shrink 11 -> 7 with same word count!
                    _ => "Afternoon I wanted to check my calendar".to_owned(),
                },
                "shrink_152_to_128" => {
                    // 152 chars full vs 128 chars missing trailing clause!
                    let full_152 = "Good afternoon I would like to review our schedule for tomorrow morning and confirm the dinner reservation with Alex before sending the Madrid notes out";
                    let short_128 = "Good afternoon I would like to review our schedule for tomorrow morning and confirm the dinner reservation with Alex before send";
                    assert_eq!(full_152.len(), 152);
                    assert_eq!(short_128.len(), 128);
                    if words.iter().any(|w| w == "w001") && !words.iter().any(|w| w == "w002") {
                        // First piece commit returns shorter prefix after full_152 was already shown!
                        "Good afternoon I would like to review our schedule for tomorrow morning"
                            .to_owned()
                    } else if n == 0 {
                        full_152.to_owned()
                    } else if n == 1 {
                        short_128.to_owned()
                    } else {
                        full_152.to_owned()
                    }
                }
                _ => String::new(),
            };
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok(text)
            })
        }
    }

    // Case A: 11 -> 0 wipe (and 11 -> 9 char shrink) while listening
    let parts_a = [(ROOM, 200_u64), (level_for_word(1), 3_500), (ROOM, 200)];
    let shown_a = Arc::new(Mutex::new(Vec::<LockTalk>::new()));
    let seen_a = Arc::clone(&shown_a);
    let _ = listen_manual(
        finite_microphone(&parts_a, Duration::ZERO),
        Arc::new(ContactsShrinkStt {
            calls: AtomicUsize::new(0),
            mode: "wipe_11_to_0",
        }),
        None,
        move |t| seen_a.lock().unwrap().push(t),
    )
    .await;
    let mut prev_len = 0usize;
    let mut prev_words = String::new();
    for f in shown_a
        .lock()
        .unwrap()
        .iter()
        .filter(|t| t.state == LockTalkState::Listening)
    {
        assert!(
            f.words.len() >= prev_len,
            "RED4 (wipe_11_to_0): live words shrank {prev_len} -> {} ({prev_words:?} -> {:?})",
            f.words.len(),
            f.words
        );
        prev_len = f.words.len();
        prev_words = f.words.clone();
    }
    assert!(prev_len >= 11, "expected >= 11 chars shown, got {prev_len}");

    // Case B: 152 -> 128 shrink (including across a mid-turn breath piece commit!)
    let parts_b = [
        (ROOM, 200_u64),
        (level_for_word(1), 2_200),
        (ROOM, 320),
        (level_for_word(2), 1_500),
        (ROOM, 200),
    ];
    let shown_b = Arc::new(Mutex::new(Vec::<LockTalk>::new()));
    let seen_b = Arc::clone(&shown_b);
    let _ = listen_manual(
        finite_microphone(&parts_b, Duration::ZERO),
        Arc::new(ContactsShrinkStt {
            calls: AtomicUsize::new(0),
            mode: "shrink_152_to_128",
        }),
        None,
        move |t| seen_b.lock().unwrap().push(t),
    )
    .await;
    let mut prev_len = 0usize;
    let mut prev_words = String::new();
    for f in shown_b
        .lock()
        .unwrap()
        .iter()
        .filter(|t| t.state == LockTalkState::Listening)
    {
        assert!(
            f.words.len() >= prev_len,
            "RED4 (shrink_152_to_128): live words shrank {prev_len} -> {} ({prev_words:?} -> {:?})",
            f.words.len(),
            f.words
        );
        prev_len = f.words.len();
        prev_words = f.words.clone();
    }
    assert!(
        prev_len >= 152,
        "expected >= 152 chars shown, got {prev_len}"
    );
}

/// Regression caught by PHONE_SPEED=1 live kit: a 3.0 s pause followed by a 2.2 s clause must NOT
/// count the 3.0 s silence toward `NO_BREATH` (5.0 s) and cut mid-word (which duplicated the clause).
#[tokio::test(start_paused = true)]
async fn r3150_long_pause_then_short_clause_never_cuts_mid_word() {
    let parts = [
        (ROOM, 200_u64),
        (level_for_word(1), 2_200),
        (ROOM, 3_000),
        (level_for_word(2), 2_200),
        (ROOM, 600),
        (level_for_word(3), 1_800),
        (ROOM, 400),
    ];
    let transcriber: Arc<dyn CallTranscriber> = Arc::new(PhoneSpeedNumbered {
        slow: true,
        ms_per_14s: 7_500.0,
    });
    let last = listen_manual(
        finite_microphone(&parts, Duration::ZERO),
        transcriber,
        None,
        |_| {},
    )
    .await;
    let got: Vec<&str> = last.words.split_whitespace().collect();
    assert_eq!(last.state, LockTalkState::Heard, "{last:?}");
    assert_eq!(
        got,
        vec!["w001", "w002", "w003"],
        "3 s pause + 2.2 s clause must never trigger mid-word NO_BREATH cut: {got:?}"
    );
}

/// Regression caught by PHONE_SPEED=1 live kit: holding the same word/clause for > 0.2 s after a
/// live preview already decoded it must commit cleanly as `Ready` on the first pass instead of
/// falsely marking `NeedsRetry` and stalling `frontier_end` until turn end.
#[tokio::test(start_paused = true)]
async fn r3150_held_syllable_after_preview_does_not_force_false_retry() {
    use std::sync::atomic::AtomicUsize;

    struct CountingNumbered(AtomicUsize);
    impl CallTranscriber for CountingNumbered {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            true
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            let out = decode_numbered_words(sound).join(" ");
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(80)).await;
                Ok(out)
            })
        }
    }

    let stt = Arc::new(CountingNumbered(AtomicUsize::new(0)));
    let parts = [
        (ROOM, 200_u64),
        (level_for_word(1), 2_600),
        (ROOM, 600),
        (level_for_word(2), 2_000),
        (ROOM, 600),
    ];
    let last = listen_manual(
        finite_microphone(&parts, Duration::ZERO),
        Arc::clone(&stt) as Arc<dyn CallTranscriber>,
        None,
        |_| {},
    )
    .await;
    assert_eq!(last.state, LockTalkState::Heard, "{last:?}");
    assert_eq!(last.words, "w001 w002");
    assert!(
        stt.0.load(Ordering::SeqCst) <= 5,
        "Piece 0 must advance frontier on first commit without false end-of-turn retries (calls={})",
        stt.0.load(Ordering::SeqCst)
    );
}

/// ROW3150_FINISH_SHAPE.md test f (cal1 #3):
/// 1. Shorter commit -> retry returns Empty -> keeps first text.
/// 2. Shorter commit -> retry returns Err -> keeps first text AND all other pieces.
/// 3. Failed piece with no prior text + failed retry while earlier pieces succeeded -> sends
///    already-understood/shown words (never returns Failed("")).
/// 4. Tail piece on EOF returning fewer words than its live preview -> retried once and recovers.
#[tokio::test(start_paused = true)]
async fn r3150_shape_f_retry_empty_or_failed_keeps_prior_and_shown_words() {
    use std::sync::atomic::AtomicUsize;

    #[derive(Clone, Copy)]
    enum Mode {
        RetryEmpty,
        RetryErr,
        Piece1AlwaysFails,
        TailShorterThanPreview,
    }

    struct FaultStt {
        mode: Mode,
        p0_long: AtomicUsize,
        p1_long: AtomicUsize,
    }

    impl CallTranscriber for FaultStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let ms = sound.len() * 1000 / SECOND_OF_SOUND;
            let words = decode_numbered_words(sound);
            let res: Result<String, crate::error::DaemonError> = match self.mode {
                Mode::RetryEmpty | Mode::RetryErr => {
                    if words.iter().any(|w| w == "w001") && ms >= 2_500 {
                        let n = self.p0_long.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            // First commit is shorter than 5-word live preview ("one two three four five").
                            Ok("one two three".to_owned())
                        } else if matches!(self.mode, Mode::RetryEmpty) {
                            Ok(String::new())
                        } else {
                            Err(crate::voice::refuse("stt_err", "retry boom", true))
                        }
                    } else if words.iter().any(|w| w == "w001") {
                        Ok("one two three four five".to_owned())
                    } else {
                        Ok(words.join(" "))
                    }
                }
                Mode::Piece1AlwaysFails => {
                    if words.iter().any(|w| w == "w002") {
                        self.p1_long.fetch_add(1, Ordering::SeqCst);
                        Err(crate::voice::refuse("stt_err", "piece 1 dead", true))
                    } else {
                        Ok(words.join(" "))
                    }
                }
                Mode::TailShorterThanPreview => {
                    // Single piece ending on EOF (no trailing breath): preview at 1-2 s returns 4 words,
                    // first EOF commit returns 1 word, retry returns all 4 words.
                    if ms >= 2_400 {
                        let n = self.p0_long.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            Ok("alpha".to_owned())
                        } else {
                            Ok("alpha beta gamma delta".to_owned())
                        }
                    } else if !words.is_empty() {
                        Ok("alpha beta gamma delta".to_owned())
                    } else {
                        Ok(String::new())
                    }
                }
            };
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                res
            })
        }
    }

    // Subcase 1 & 2: shorter commit -> retry Empty / Err must keep "one two three" + "w002".
    let two_pieces = [
        (ROOM, 200_u64),
        (level_for_word(1), 2_400),
        (ROOM, 500),
        (level_for_word(2), 1_600),
        (ROOM, 400),
    ];
    for (label, mode) in [
        ("retry_empty", Mode::RetryEmpty),
        ("retry_err", Mode::RetryErr),
    ] {
        let stt = Arc::new(FaultStt {
            mode,
            p0_long: AtomicUsize::new(0),
            p1_long: AtomicUsize::new(0),
        });
        let last = listen_manual(
            finite_microphone(&two_pieces, Duration::ZERO),
            stt,
            None,
            |_| {},
        )
        .await;
        assert_eq!(last.state, LockTalkState::Heard, "{label}: {last:?}");
        assert_eq!(
            last.words, "one two three four five w002",
            "{label}: shown/first text + second piece must be kept: {last:?}"
        );
    }

    // Subcase 3: piece 1 fails persistently (no prior text) while piece 0 succeeded -> must still
    // deliver the understood/shown words ("w001"), NOT Failed("").
    let stt = Arc::new(FaultStt {
        mode: Mode::Piece1AlwaysFails,
        p0_long: AtomicUsize::new(0),
        p1_long: AtomicUsize::new(0),
    });
    let last = listen_manual(
        finite_microphone(&two_pieces, Duration::ZERO),
        stt,
        None,
        |_| {},
    )
    .await;
    assert_eq!(
        last.state,
        LockTalkState::Heard,
        "already understood words must be sent instead of Failed(''): {last:?}"
    );
    assert!(
        last.words.contains("w001"),
        "understood piece 0 must be preserved: {last:?}"
    );

    // Subcase 4: tail piece on EOF returning fewer words than shown preview gets retried once.
    let tail_only = [(ROOM, 200_u64), (level_for_word(1), 2_600)];
    let stt = Arc::new(FaultStt {
        mode: Mode::TailShorterThanPreview,
        p0_long: AtomicUsize::new(0),
        p1_long: AtomicUsize::new(0),
    });
    let last = listen_manual(
        finite_microphone(&tail_only, Duration::ZERO),
        stt,
        None,
        |_| {},
    )
    .await;
    assert_eq!(last.state, LockTalkState::Heard, "tail_shorter: {last:?}");
    assert_eq!(
        last.words, "alpha beta gamma delta",
        "tail piece shorter than preview must retry once and recover full words"
    );
}

/// cal1 #5: breath cut at 240-280 ms must cut in the middle of the pause (last_voiced_end + 6 frames)
/// so the next piece starts with ~120 ms of leading quiet room before speech, without overlap.
#[tokio::test(start_paused = true)]
async fn r3150_shape_f_breath_cut_keeps_120ms_leading_room_before_next_speech() {
    struct LeadingSilenceRecorder(Arc<Mutex<Vec<usize>>>);
    impl CallTranscriber for LeadingSilenceRecorder {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            true
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let words = decode_numbered_words(sound);
            if words.iter().any(|w| w == "w002") && !words.iter().any(|w| w == "w001") {
                // Count leading quiet frames (RMS < -45 dBFS) before w002 begins.
                let mut lead_frames = 0usize;
                for frame in sound.as_chunks::<VAD_FRAME_BYTES>().0 {
                    let sum_sq: f64 = frame
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|p| {
                            let s = f64::from(i16::from_le_bytes(*p)) / 32_768.0;
                            s * s
                        })
                        .sum();
                    let rms_db = 20.0
                        * (sum_sq / (VAD_FRAME_BYTES / 2) as f64)
                            .sqrt()
                            .max(1e-6)
                            .log10();
                    if rms_db < -45.0 {
                        lead_frames += 1;
                    } else {
                        break;
                    }
                }
                self.0.lock().unwrap().push(lead_frames);
            }
            let out = words.join(" ");
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok(out)
            })
        }
    }

    for breath_ms in [280_u64, 320, 400] {
        let leads = Arc::new(Mutex::new(Vec::new()));
        let parts = [
            (ROOM, 200_u64),
            (level_for_word(1), 2_200),
            (ROOM, breath_ms),
            (level_for_word(2), 1_800),
            (ROOM, 400),
        ];
        let last = listen_manual(
            finite_microphone(&parts, Duration::ZERO),
            Arc::new(LeadingSilenceRecorder(Arc::clone(&leads))),
            None,
            |_| {},
        )
        .await;
        assert_eq!(last.state, LockTalkState::Heard, "breath={breath_ms}ms");
        assert_eq!(last.words, "w001 w002", "breath={breath_ms}ms");
        let observed = leads.lock().unwrap().clone();
        assert!(
            observed.iter().any(|&frames| frames >= 5),
            "breath={breath_ms}ms: piece 1 must start with >= 100 ms (5 frames) leading quiet before speech, got {observed:?}"
        );
    }
}

/// orch21 1008696: pauses of 2, 3, 4 s followed by clauses of 1, 2, 3, 5 s must never cut mid-word
/// or double words.
#[tokio::test(start_paused = true)]
async fn r3150_shape_f_pause_2_to_4s_then_1_2_3_5s_clauses_no_doubling() {
    let parts = [
        (ROOM, 200_u64),
        (level_for_word(1), 1_500),
        (ROOM, 2_000),
        (level_for_word(2), 1_000),
        (ROOM, 3_000),
        (level_for_word(3), 2_000),
        (ROOM, 4_000),
        (level_for_word(4), 3_000),
        (ROOM, 2_500),
        (level_for_word(5), 4_800),
        (ROOM, 400),
    ];
    let transcriber: Arc<dyn CallTranscriber> = Arc::new(PhoneSpeedNumbered {
        slow: true,
        ms_per_14s: 7_500.0,
    });
    let last = listen_manual(
        finite_microphone(&parts, Duration::ZERO),
        transcriber,
        None,
        |_| {},
    )
    .await;
    assert_eq!(last.state, LockTalkState::Heard, "{last:?}");
    let got: Vec<&str> = last.words.split_whitespace().collect();
    assert_eq!(got, vec!["w001", "w002", "w003", "w004", "w005"]);
}

/// cal1 small #1: once piece 0 is marked NeedsRetry, live previews of later speech must stay
/// bounded at the active tail (never re-decoding from byte 0 across the entire talk).
#[tokio::test(start_paused = true)]
async fn r3150_shape_f_preview_after_needs_retry_stays_bounded() {
    struct MaxLenRecorder {
        max_bytes: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl CallTranscriber for MaxLenRecorder {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            self.max_bytes.fetch_max(sound.len(), Ordering::SeqCst);
            let words = decode_numbered_words(sound);
            let res = if words.iter().any(|w| w == "w001") {
                Err(crate::voice::refuse("stt_err", "piece 0 fail", true))
            } else {
                Ok(words.join(" "))
            };
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(10)).await;
                res
            })
        }
    }

    let max_bytes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut parts = vec![(ROOM, 200_u64)];
    for id in 1_u16..=6 {
        parts.push((level_for_word(id), 2_200));
        parts.push((ROOM, 500));
    }
    let _ = listen_manual(
        finite_microphone(&parts, Duration::ZERO),
        Arc::new(MaxLenRecorder {
            max_bytes: Arc::clone(&max_bytes),
        }),
        None,
        |_| {},
    )
    .await;
    let max_s = max_bytes.load(Ordering::SeqCst) as f64 / SECOND_OF_SOUND as f64;
    assert!(
        max_s < 8.0,
        "after piece 0 fails, live previews must stay bounded at active tail (< 8 s), got {max_s:.2} s"
    );
}

/// cal1 1022357 #2a & #2c: two pieces — Piece 1 good, tail Piece 2 shown as live preview
/// `"call the plumber"` then its two final commit tries fail, return empty, or return shorter text
/// -> BOTH Piece 1 AND `"call the plumber"` must be preserved. Also verifies `AllStranger` does NOT
/// keep `shown` preview text.
#[tokio::test(start_paused = true)]
async fn r3150_cal1_p2a_piece1_good_tail_shown_then_fails_or_empty_twice_keeps_both() {
    #[derive(Clone, Copy)]
    enum TailFault {
        Fail,
        Empty,
        Shorter,
    }

    struct TwoPieceTailFaultStt {
        mode: TailFault,
        tail_calls: std::sync::atomic::AtomicUsize,
    }

    impl CallTranscriber for TwoPieceTailFaultStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let words = decode_numbered_words(sound);
            let res = if words.iter().any(|w| w == "w001") {
                Ok("Hello Alex".to_owned())
            } else if words.iter().any(|w| w == "w002") {
                let n = self.tail_calls.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    // First call is live preview -> shown on screen!
                    Ok("call the plumber".to_owned())
                } else {
                    match self.mode {
                        TailFault::Fail => Err(crate::voice::refuse("stt_fail", "boom", true)),
                        TailFault::Empty => Ok(String::new()),
                        TailFault::Shorter => Ok("call".to_owned()),
                    }
                }
            } else {
                Ok(String::new())
            };
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(15)).await;
                res
            })
        }
    }

    // Piece 1 (w001: 2.2 s + 0.5 s breath -> committed) + Tail Piece 2 (w002: 1.5 s -> previewed,
    // then EOF before KEPT cut so tail is committed and retried in finish_manual_stop).
    let parts = [
        (ROOM, 200_u64),
        (level_for_word(1), 2_200),
        (ROOM, 500),
        (level_for_word(2), 1_500),
        (ROOM, 200),
    ];

    for (label, mode) in [
        ("fail_twice", TailFault::Fail),
        ("empty_twice", TailFault::Empty),
        ("shorter_twice", TailFault::Shorter),
    ] {
        let last = listen_manual(
            finite_microphone(&parts, Duration::ZERO),
            Arc::new(TwoPieceTailFaultStt {
                mode,
                tail_calls: std::sync::atomic::AtomicUsize::new(0),
            }),
            None,
            |_| {},
        )
        .await;
        assert_eq!(last.state, LockTalkState::Heard, "{label}: {last:?}");
        assert_eq!(
            last.words, "Hello Alex call the plumber",
            "{label}: Piece 1 + shown tail must both be preserved"
        );
    }

    // AllStranger must NEVER keep unfiltered preview `shown` text!
    struct AllStrangerFilter;
    impl CallerVoiceCheck for AllStrangerFilter {
        fn prepare(&self) {}
        fn compare(&self, _speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
            Box::pin(async { Ok(VoiceMatch::AnotherVoice) })
        }
    }
    let stranger_only = listen_manual_with_owner_filter(
        finite_microphone(
            &[(ROOM, 200_u64), (level_for_word(2), 1_500), (ROOM, 200)],
            Duration::ZERO,
        ),
        Arc::new(TwoPieceTailFaultStt {
            mode: TailFault::Fail,
            tail_calls: std::sync::atomic::AtomicUsize::new(0),
        }),
        None,
        Some(Arc::new(AllStrangerFilter)),
        |_| {},
    )
    .await;
    assert_eq!(
        stranger_only.state,
        LockTalkState::AnotherVoice,
        "AllStranger must not return shown preview text: {stranger_only:?}"
    );
    assert!(stranger_only.words.is_empty());
}

/// cal1 1022357 #2b: 60 s finish timeout with two pieces — Piece 1 committed (`Hello Alex`) and
/// tail Piece 2 shown as live preview (`call the plumber`) whose final commit hangs past timeout ->
/// BOTH Piece 1 AND the shown tail must be preserved (never dropping the tail!).
#[tokio::test(start_paused = true)]
async fn r3150_cal1_p2b_timeout_with_two_pieces_keeps_piece1_and_shown_tail() {
    struct HangingTailCommitStt {
        tail_calls: std::sync::atomic::AtomicUsize,
    }

    impl CallTranscriber for HangingTailCommitStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let words = decode_numbered_words(sound);
            let is_w1 = words.iter().any(|w| w == "w001");
            let is_w2 = words.iter().any(|w| w == "w002");
            let call_n = if is_w2 {
                self.tail_calls.fetch_add(1, Ordering::SeqCst) + 1
            } else {
                0
            };
            Box::pin(async move {
                if is_w1 {
                    tokio::time::sleep(Duration::from_millis(15)).await;
                    Ok("Hello Alex".to_owned())
                } else if is_w2 && call_n == 1 {
                    // Live preview succeeds and shows `"call the plumber"` on screen.
                    tokio::time::sleep(Duration::from_millis(15)).await;
                    Ok("call the plumber".to_owned())
                } else if is_w2 {
                    // Final tail commit hangs past MANUAL_FINISH_TIMEOUT!
                    tokio::time::sleep(Duration::from_secs(120)).await;
                    Ok("never reached".to_owned())
                } else {
                    Ok(String::new())
                }
            })
        }
    }

    let parts = [
        (ROOM, 200_u64),
        (level_for_word(1), 2_200),
        (ROOM, 500),
        (level_for_word(2), 1_500),
        (ROOM, 200),
    ];
    let captured = capture_manual_stop(
        finite_microphone(&parts, Duration::ZERO),
        Arc::new(HangingTailCommitStt {
            tail_calls: std::sync::atomic::AtomicUsize::new(0),
        }),
        None,
        None,
        None,
        |_| {},
    )
    .await;
    let last = finish_manual_stop(captured, Duration::from_secs(5), |_| {}).await;
    assert_eq!(last.state, LockTalkState::Heard, "{last:?}");
    assert_eq!(
        last.words, "Hello Alex call the plumber",
        "timeout fallback must keep Piece 1 AND the shown tail preview"
    );
}

/// cal1 1022743 #1: short first phrase (~1.2 s) followed by a long pause (1.5 s) so paused
/// preview fires at `last_voiced_end + 240 ms` before KEPT (2 s) is reached, then the clean-breath
/// cut splits at `last_voiced_end + 120 ms` (`split_at < active_preview_end`). If the first final
/// recognition returns shorter text (`"one"`), `min_words` MUST still guard against losing shown
/// words (`"one two three"`) and retry/keep all three words.
#[tokio::test(start_paused = true)]
async fn r3150_cal1_1022743_p1_short_first_phrase_pause_cut_never_drops_shown_words() {
    struct ShortPauseCutStt {
        p1_calls: std::sync::atomic::AtomicUsize,
    }

    impl CallTranscriber for ShortPauseCutStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            true
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let words = decode_numbered_words(sound);
            let out = if words.iter().any(|w| w == "w001") {
                let n = self.p1_calls.fetch_add(1, Ordering::SeqCst) + 1;
                match n {
                    // 1 = paused preview at last_voiced_end + 240 ms (shown on screen)
                    1 => "one two three".to_owned(),
                    // 2 = first commit at last_voiced_end + 120 ms (shorter!)
                    2 => "one".to_owned(),
                    // 3 = end retry recovers all three words
                    _ => "one two three".to_owned(),
                }
            } else if words.iter().any(|w| w == "w002") {
                "four five".to_owned()
            } else {
                String::new()
            };
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(15)).await;
                Ok(out)
            })
        }
    }

    let parts = [
        (ROOM, 200_u64),
        (level_for_word(1), 1_200),
        (ROOM, 1_500),
        (level_for_word(2), 1_500),
        (ROOM, 200),
    ];
    let last = listen_manual(
        finite_microphone(&parts, Duration::ZERO),
        Arc::new(ShortPauseCutStt {
            p1_calls: std::sync::atomic::AtomicUsize::new(0),
        }),
        None,
        |_| {},
    )
    .await;
    assert_eq!(last.state, LockTalkState::Heard, "{last:?}");
    assert_eq!(
        last.words, "one two three four five",
        "short first phrase cut at +120 ms after +240 ms preview must never lose shown words"
    );
}

/// F6 part A: when `owner_filter` drops a stranger segment from a piece whose unfiltered live
/// preview was longer (`"stranger secret owner hello"`), `piece.shown` and `piece.min_words` MUST
/// be cleared so `finish_manual_stop` returns ONLY the owner words (`"owner hello"`) and NEVER
/// re-injects stranger words from `piece.shown`!
#[tokio::test(start_paused = true)]
async fn r3150_part2_f6_partial_stranger_filter_clears_shown_and_never_reinjects_stranger_words() {
    struct PartialStrangerFilter;
    impl CallerVoiceCheck for PartialStrangerFilter {
        fn prepare(&self) {}
        fn compare(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
            let peak = speech
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b).unsigned_abs())
                .max()
                .unwrap_or(0);
            // Word 1 (higher amp) = stranger; Word 2 (lower amp) = owner.
            let m = if peak >= level_for_word(2) as u16 + 50 {
                VoiceMatch::AnotherVoice
            } else {
                VoiceMatch::Fits
            };
            Box::pin(async move { Ok(m) })
        }
    }

    struct MixedVoiceStt;
    impl CallTranscriber for MixedVoiceStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let words = decode_numbered_words(sound);
            let has_stranger = words.iter().any(|w| w == "w005");
            let has_owner = words.iter().any(|w| w == "w001");
            let out = match (has_stranger, has_owner) {
                (true, true) => "stranger secret owner hello".to_owned(),
                (true, false) => "stranger secret".to_owned(),
                (false, true) => "owner hello".to_owned(),
                (false, false) => String::new(),
            };
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(10)).await;
                Ok(out)
            })
        }
    }

    // Preview runs over unfiltered [w005 (stranger, 700 ms >= MIN_CHECK_VOICED_FRAMES) + 700 ms gap
    // (>= PAUSE_SPLIT_FRAMES) + w001 (owner, 700 ms)] -> stays in ONE tail piece (< KEPT at pause),
    // shows 4 words on live preview, then `owner_filter` splits into 2 segments, drops w005, and
    // keeps only w001 (2 words).
    let parts = [
        (ROOM, 200_u64),
        (level_for_word(5), 700),
        (ROOM, 700),
        (level_for_word(1), 700),
        (ROOM, 200),
    ];
    let last = listen_manual_with_owner_filter(
        finite_microphone(&parts, Duration::ZERO),
        Arc::new(MixedVoiceStt),
        None,
        Some(Arc::new(PartialStrangerFilter)),
        |_| {},
    )
    .await;
    assert_eq!(last.state, LockTalkState::Heard, "{last:?}");
    assert_eq!(
        last.words, "owner hello",
        "filtered stranger words must NEVER be re-injected from piece.shown"
    );
}

/// P1 review regression (5ed876928cf7): on a PIN-locked double-press turn where the owner's first
/// 5 s settled as `Fits` and committed owner words, a subsequent mixed owner+stranger piece that
/// displayed an unfiltered preview and then failed BOTH clean-transcription attempts (or timed out
/// while clean transcription hung) must NEVER deliver the rejected stranger preview while still
/// keeping the already-filtered owner words.
#[tokio::test(start_paused = true)]
async fn r3150_p1_locked_failed_or_timed_out_clean_stt_never_restores_stranger_preview() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct OwnerFirstStrangerLaterFilter;
    impl CallerVoiceCheck for OwnerFirstStrangerLaterFilter {
        fn prepare(&self) {}
        fn compare(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
            let peak = speech
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b).unsigned_abs())
                .max()
                .unwrap_or(0);
            // w001 (2020) and w002 (2040) = owner; w005 (2100) = stranger.
            let m = if peak >= level_for_word(2) as u16 + 30 {
                VoiceMatch::AnotherVoice
            } else {
                VoiceMatch::Fits
            };
            Box::pin(async move { Ok(m) })
        }
    }

    struct OwnerFitsCheck;
    impl CallerVoiceCheck for OwnerFitsCheck {
        fn prepare(&self) {}
        fn compare(&self, _speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
            Box::pin(async { Ok(VoiceMatch::Fits) })
        }
    }

    // Mode 1: Two clean-transcription errors on the filtered mixed piece after unfiltered preview.
    struct FailCleanMixedStt {
        clean_errors: AtomicUsize,
    }
    impl CallTranscriber for FailCleanMixedStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let words = decode_numbered_words(sound);
            let has_owner1 = words.iter().any(|w| w == "w001");
            let has_owner2 = words.iter().any(|w| w == "w002");
            let has_stranger = words.iter().any(|w| w == "w005");
            if has_owner1 && !has_owner2 && !has_stranger {
                return Box::pin(async {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    Ok("owner first".to_owned())
                });
            }
            if has_stranger && has_owner2 {
                // Unfiltered live preview contains both stranger and owner words.
                return Box::pin(async {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    Ok("stranger secret owner second".to_owned())
                });
            }
            if has_stranger {
                return Box::pin(async {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    Ok("stranger secret".to_owned())
                });
            }
            if has_owner2 && !has_stranger {
                // Filtered clean transcription fails on both initial commit and retry.
                self.clean_errors.fetch_add(1, Ordering::SeqCst);
                return Box::pin(async {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    Err(crate::voice::refuse("stt_fail", "clean stt failed", true))
                });
            }
            Box::pin(async { Ok(String::new()) })
        }
    }

    // Piece 1: 4.2 s owner (w001, >= KEPT and < NO_BREATH) + 600 ms breath (cuts Piece 1 as one
    // clean owner piece). Combined with Piece 2 (> 5 s total voiced), the initial 5 s owner voice
    // check settles as Fits while Piece 2 has mixed stranger (w005, 700 ms) + 700 ms gap + owner
    // (w002, 700 ms) + 400 ms tail (< KEPT so Piece 2 stays as the tail piece while paused_preview
    // delivers the unfiltered preview "stranger secret owner second" before capture stops).
    let two_piece_parts = [
        (ROOM, 200_u64),
        (level_for_word(1), 4_200),
        (ROOM, 600),
        (level_for_word(5), 700),
        (ROOM, 700),
        (level_for_word(2), 700),
        (ROOM, 400),
    ];

    let fail_stt = Arc::new(FailCleanMixedStt {
        clean_errors: AtomicUsize::new(0),
    });
    let shown_fail = Arc::new(Mutex::new(Vec::<String>::new()));
    let shown_fail_cb = Arc::clone(&shown_fail);
    let cap_fail = capture_manual_stop(
        finite_microphone(&two_piece_parts, Duration::from_millis(20)),
        fail_stt.clone(),
        Some(Arc::new(OwnerFitsCheck)),
        Some(Arc::new(OwnerFirstStrangerLaterFilter)),
        None,
        move |t| {
            if !t.words.is_empty() {
                shown_fail_cb.lock().unwrap().push(t.words);
            }
        },
    )
    .await;
    let res_fail = finish_manual_stop(cap_fail, Duration::from_secs(5), |_| {}).await;
    assert!(
        shown_fail
            .lock()
            .unwrap()
            .iter()
            .any(|w| w.contains("stranger secret")),
        "test must exercise an unfiltered live preview containing stranger words"
    );
    assert!(
        fail_stt.clean_errors.load(Ordering::SeqCst) >= 2,
        "expected both initial and retry clean transcription errors, got {}",
        fail_stt.clean_errors.load(Ordering::SeqCst)
    );
    assert_eq!(res_fail.state, LockTalkState::Heard, "{res_fail:?}");
    assert_eq!(
        res_fail.words, "owner first",
        "already-filtered owner words must stay and rejected stranger preview must never leak"
    );

    // Mode 2: Clean transcription hangs past finish_manual_stop timeout after owner Fits settled
    // (drained_segments_dropped is still 0 when timeout fires).
    struct HangCleanMixedStt;
    impl CallTranscriber for HangCleanMixedStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let words = decode_numbered_words(sound);
            let has_owner1 = words.iter().any(|w| w == "w001");
            let has_owner2 = words.iter().any(|w| w == "w002");
            let has_stranger = words.iter().any(|w| w == "w005");
            if has_owner1 && !has_owner2 && !has_stranger {
                return Box::pin(async {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    Ok("owner first".to_owned())
                });
            }
            if has_stranger && has_owner2 {
                // Unfiltered live preview succeeds quickly during listening.
                return Box::pin(async {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    Ok("stranger secret owner second".to_owned())
                });
            }
            if has_stranger {
                return Box::pin(async {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    Ok("stranger secret".to_owned())
                });
            }
            if has_owner2 && !has_stranger {
                // Filtered clean transcription hangs past the finish timeout!
                return Box::pin(async {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    Ok("owner second".to_owned())
                });
            }
            Box::pin(async { Ok(String::new()) })
        }
    }

    let shown_hang = Arc::new(Mutex::new(Vec::<String>::new()));
    let shown_hang_cb = Arc::clone(&shown_hang);
    let cap_hang = capture_manual_stop(
        finite_microphone(&two_piece_parts, Duration::from_millis(20)),
        Arc::new(HangCleanMixedStt),
        Some(Arc::new(OwnerFitsCheck)),
        Some(Arc::new(OwnerFirstStrangerLaterFilter)),
        None,
        move |t| {
            if !t.words.is_empty() {
                shown_hang_cb.lock().unwrap().push(t.words);
            }
        },
    )
    .await;
    let res_hang = finish_manual_stop(cap_hang, Duration::from_millis(400), |_| {}).await;
    assert!(
        shown_hang
            .lock()
            .unwrap()
            .iter()
            .any(|w| w.contains("stranger secret")),
        "timeout test must exercise an unfiltered live preview containing stranger words"
    );
    assert_eq!(res_hang.state, LockTalkState::Heard, "{res_hang:?}");
    assert_eq!(
        res_hang.words, "owner first",
        "timeout fallback must keep already-filtered owner words and never leak unfiltered stranger preview"
    );
}

/// F6 part B: when `needs_no_breath_cut` splits at `cut_at < active_preview_end`, Piece 1 must
/// NOT attach `active_preview` (which includes words after `cut_at`) as `piece.shown`, so boundary
/// words are never duplicated across the cut.
#[tokio::test(start_paused = true)]
async fn r3150_part2_f6_no_breath_cut_never_duplicates_boundary_words() {
    struct NoBreathStt {
        piece1_calls: std::sync::atomic::AtomicUsize,
    }
    impl CallTranscriber for NoBreathStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let words = decode_numbered_words(sound);
            let has_w1 = words.iter().any(|w| w == "w001");
            let has_w2 = words.iter().any(|w| w == "w002");
            let out = match (has_w1, has_w2) {
                (true, true) => "alpha beta gamma delta".to_owned(),
                (true, false) => {
                    let _ = self.piece1_calls.fetch_add(1, Ordering::SeqCst);
                    // Committing Piece 1 returns its true words ("alpha beta") — shorter than
                    // the 4-word preview that had spanned past `cut_at` into Piece 2!
                    "alpha beta".to_owned()
                }
                (false, true) => "gamma delta".to_owned(),
                (false, false) => String::new(),
            };
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(10)).await;
                Ok(out)
            })
        }
    }

    // Continuous speech > NO_BREATH (5 s) with a quiet dip at 4.3 s (inside quietest()'s last 1.2 s
    // LOOK_BACK window) so the 5.0 s live preview covers [w001 + w002] ("alpha beta gamma delta")
    // and then needs_no_breath_cut at 5.2 s picks cut_at ~= 4.4 s < active_preview_end (5.0 s)!
    let parts = [
        (ROOM, 200_u64),
        (level_for_word(1), 4_100),
        (1_200_i16, 200), // quietest dip inside LOOK_BACK (no 240 ms silence)
        (level_for_word(2), 1_200),
        (ROOM, 300),
    ];
    let last = listen_manual(
        finite_microphone(&parts, Duration::ZERO),
        Arc::new(NoBreathStt {
            piece1_calls: std::sync::atomic::AtomicUsize::new(0),
        }),
        None,
        |_| {},
    )
    .await;
    assert_eq!(last.state, LockTalkState::Heard, "{last:?}");
    assert_eq!(
        last.words, "alpha beta gamma delta",
        "no-breath cut must not duplicate boundary words from active_preview: {:?}",
        last.words
    );
}

/// cal1 1023255 Line 4: steady -18 dBFS noise starting mid-talk (at second 20) MUST end after
/// ~2 minutes with `LongSilence` (keeping the words from t=1..5 s), AND modulated speech over
/// that same -18 dBFS noise MUST still be detected, keep the talk open, and deliver every word!
#[tokio::test(start_paused = true)]
async fn r3150_part2_cal1_mid_talk_minus18db_steady_noise_ends_and_speech_over_it_is_sent() {
    use tokio::io::AsyncWriteExt as _;

    // Helper: 20 ms frame of flat steady tone at amplitude `amp` (amp=5800 -> ~-18 dBFS RMS).
    fn steady_frame(amp: f32) -> Vec<u8> {
        let mut out = Vec::with_capacity(VAD_FRAME_BYTES);
        for i in 0..(VAD_FRAME_BYTES / 2) {
            let s = ((i as f32 * 0.25).sin() * amp) as i16;
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    // 1. Quiet startup + speech at t=0.4..2.4 s + quiet until t=20 s + steady -18 dBFS noise for
    //    3 minutes -> MUST end cleanly via LongSilence (~2 min after steady noise stabilizes) and
    //    deliver the speech from t=0.4..2.4 s!
    let (mut w1, r1) = tokio::io::duplex(128 * 1024);
    let writer1 = tokio::spawn(async move {
        let quiet = steady_frame(40.0); // ~-58 dBFS
        let speech = steady_frame(level_for_word(1) as f32);
        let loud_noise = steady_frame(5_800.0); // ~-18 dBFS flat steady noise
        for _ in 0..20 {
            if w1.write_all(&quiet).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for _ in 0..100 {
            if w1.write_all(&speech).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for _ in 0..880 {
            if w1.write_all(&quiet).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // From t=20 s onward: 180 s of flat steady -18 dBFS noise.
        for _ in 0..9_000 {
            if w1.write_all(&loud_noise).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });

    struct OnlyWord1Stt;
    impl CallTranscriber for OnlyWord1Stt {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let words = decode_numbered_words(sound);
            let out = if words.iter().any(|w| w == "w001") {
                "early words before fan".to_owned()
            } else {
                String::new()
            };
            Box::pin(async move { Ok(out) })
        }
    }

    let cap1 = tokio::time::timeout(
        Duration::from_secs(160),
        capture_manual_stop(r1, Arc::new(OnlyWord1Stt), None, None, None, |_| {}),
    )
    .await
    .expect("steady -18 dBFS noise from second 20 must end after 2 minutes, not stay open forever");
    writer1.abort();
    assert_eq!(cap1.end_reason, ListenEndReason::LongSilence);
    let res1 = finish_manual_stop(cap1, MANUAL_FINISH_TIMEOUT, |_| {}).await;
    assert_eq!(res1.state, LockTalkState::Heard);
    assert_eq!(res1.words, "early words before fan");

    // 2. Quiet startup + steady -18 dBFS noise from t=20 s + modulated speech OVER that noise at
    //    t=30 s and t=95 s -> must NOT end early, and BOTH spoken parts must be delivered!
    let (mut w2, r2) = tokio::io::duplex(128 * 1024);
    let writer2 = tokio::spawn(async move {
        let quiet = steady_frame(40.0);
        let loud_noise = steady_frame(5_800.0); // -18 dBFS
        let loud_speech_hi = steady_frame(14_000.0); // speech peak over -18 dBFS noise
        let loud_speech_lo = steady_frame(6_200.0);
        // 20 s quiet
        for _ in 0..1_000 {
            if w2.write_all(&quiet).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // 10 s steady -18 dBFS noise (reaches MID_TALK_STEADY_FRAMES = 350 = 7 s)
        for _ in 0..500 {
            if w2.write_all(&loud_noise).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // t=30..32 s: modulated speech over -18 dBFS noise
        for f in 0..100 {
            let frame = if f % 4 < 2 {
                &loud_speech_hi
            } else {
                &loud_speech_lo
            };
            if w2.write_all(frame).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // 60 s steady -18 dBFS noise
        for _ in 0..3_000 {
            if w2.write_all(&loud_noise).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // t=92..94 s: second modulated speech over -18 dBFS noise, then Power stop (EOF)
        for f in 0..100 {
            let frame = if f % 4 < 2 {
                &loud_speech_hi
            } else {
                &loud_speech_lo
            };
            if w2.write_all(frame).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        drop(w2);
    });

    struct LoudSpeechStt;
    impl CallTranscriber for LoudSpeechStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let peak = sound
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b).unsigned_abs())
                .max()
                .unwrap_or(0);
            let out = if peak >= 11_000 {
                "spoken over loud fan".to_owned()
            } else {
                String::new()
            };
            Box::pin(async move { Ok(out) })
        }
    }

    let cap2 = capture_manual_stop(r2, Arc::new(LoudSpeechStt), None, None, None, |_| {}).await;
    let _ = writer2.await;
    assert_ne!(
        cap2.end_reason,
        ListenEndReason::LongSilence,
        "speech over -18 dBFS noise must keep the talk open until Power stop"
    );
    let res2 = finish_manual_stop(cap2, MANUAL_FINISH_TIMEOUT, |_| {}).await;
    assert_eq!(res2.state, LockTalkState::Heard, "{res2:?}");
    assert!(
        res2.words.contains("spoken over loud fan"),
        "speech over -18 dBFS noise must be delivered, got {:?}",
        res2.words
    );
}

/// voiceid 1023161 & F5: `capture_auto_end` reports `ListenEndReason::Limit` when the 30 s cap
/// fires (so `"Hey phone"` drops silently), while an early Power/Stop/NewPress close reports
/// `ListenEndReason::Power` and `finish_auto_end` delivers the spoken words!
#[tokio::test(start_paused = true)]
async fn r3150_part2_auto_end_distinguishes_30s_limit_from_power_stop() {
    use tokio::io::AsyncWriteExt as _;

    struct SimpleAutoStt;
    impl CallTranscriber for SimpleAutoStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, _sound: &'a [u8]) -> CallFuture<'a, String> {
            Box::pin(async { Ok("check my mail".to_owned()) })
        }
    }

    // 1. 35 s continuous speech without pause -> hits 30 s LONGEST Limit.
    let (mut w_lim, r_lim) = tokio::io::duplex(64 * 1024);
    let w_task = tokio::spawn(async move {
        let mut frame = Vec::with_capacity(VAD_FRAME_BYTES);
        for i in 0..(VAD_FRAME_BYTES / 2) {
            let s = ((i as f32 * 0.25).sin() * 6_000.0) as i16;
            frame.extend_from_slice(&s.to_le_bytes());
        }
        for _ in 0..1_800 {
            if w_lim.write_all(&frame).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    let cap_lim = capture_auto_end(
        r_lim,
        Arc::new(SimpleAutoStt),
        None,
        None,
        None,
        None,
        |_| {},
    )
    .await;
    w_task.abort();
    assert_eq!(cap_lim.end_reason(), ListenEndReason::Limit);

    // 2. 1.2 s speech closed by external Power stop -> end_reason is Power and finish_auto_end hears words.
    let ext = Arc::new(Mutex::new(Some(ListenEndReason::Power)));
    let cap_pow = capture_auto_end(
        finite_microphone(&[(ROOM, 200), (6_000, 1_200)], Duration::ZERO),
        Arc::new(SimpleAutoStt),
        None,
        None,
        None,
        Some(ext),
        |_| {},
    )
    .await;
    assert_eq!(cap_pow.end_reason(), ListenEndReason::Power);
    let res = finish_auto_end(cap_pow, MANUAL_FINISH_TIMEOUT, |_| {}).await;
    assert_eq!(res.state, LockTalkState::Heard);
    assert_eq!(res.words, "check my mail");
}

/// Live-kit C5 regression: quiet startup followed by -42 dBFS room noise with +4.1 dB door bumps
/// every 3.2 s (shorter than `MID_TALK_STEADY_FRAMES = 7 s`) must NOT keep the 2-minute safety
/// timer open forever when STT decodes empty pieces.
#[tokio::test(start_paused = true)]
async fn r3150_part2_room_noise_with_periodic_bumps_ends_after_two_minutes() {
    struct NoiseOnlyStt;
    impl CallTranscriber for NoiseOnlyStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, _sound: &'a [u8]) -> CallFuture<'a, String> {
            Box::pin(async { Ok(String::new()) })
        }
    }

    let (mut writer, reader) = tokio::io::duplex(64 * 1024);
    let feeder = tokio::spawn(async move {
        // 400 ms quiet startup (-68 dBFS -> seeds floor low), then 145 s of -42 dBFS noise with
        // 40 ms +4.1 dB door bumps every 3.2 s (never reaching 7 s steady_frames).
        let make_frame = |amp: f32| -> Vec<u8> {
            let mut buf = Vec::with_capacity(640);
            for i in 0..320usize {
                let s = ((i as f32 * 0.25).sin() * amp) as i16;
                buf.extend_from_slice(&s.to_le_bytes());
            }
            buf
        };
        let quiet = make_frame(15.0);
        let noise = make_frame(370.0);
        let bump = make_frame(600.0);
        for _ in 0..20 {
            if writer.write_all(&quiet).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for tick in 0..7_250usize {
            let frame = if tick % 160 < 2 { &bump } else { &noise };
            if writer.write_all(frame).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });

    let started = tokio::time::Instant::now();
    let cap = capture_manual_stop(reader, Arc::new(NoiseOnlyStt), None, None, None, |_| {}).await;
    let elapsed = started.elapsed();
    feeder.abort();

    assert_eq!(
        cap.end_reason,
        ListenEndReason::LongSilence,
        "room noise with periodic 3.2 s bumps must end via LongSilence, not stay open"
    );
    assert!(
        elapsed >= Duration::from_secs(120) && elapsed <= Duration::from_secs(140),
        "expected LongSilence near 2 min + empty-commit settle, got {elapsed:?}"
    );
    let done = finish_manual_stop(cap, MANUAL_FINISH_TIMEOUT, |_| {}).await;
    assert_eq!(done.state, LockTalkState::NothingHeard);
}

// -----------------------------------------------------------------------------
// Row 3205 Step 6b wired into press_to_talk.rs: streaming owner voice filter
// -----------------------------------------------------------------------------

fn step6b_tone_frames(frames: usize, rms_dbfs: f32, freq_hz: f32) -> Vec<u8> {
    let rms = 10.0_f32.powf(rms_dbfs / 20.0);
    let amp = (rms * std::f32::consts::SQRT_2 * 32_767.0).min(32_767.0);
    let samples = frames * (VAD_FRAME_BYTES / 2);
    let mut out = Vec::with_capacity(samples * 2);
    for i in 0..samples {
        let t = i as f32 / 16_000.0;
        let sample = (amp * (2.0 * std::f32::consts::PI * freq_hz * t).sin())
            .round()
            .clamp(-32_767.0, 32_767.0) as i16;
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

fn step6b_paced_reader(pcm: Vec<u8>, close_at_end: bool) -> DuplexStream {
    let (mut writer, reader) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move {
        for frame in pcm.chunks(VAD_FRAME_BYTES) {
            if writer.write_all(frame).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if !close_at_end {
            std::future::pending::<()>().await;
        }
    });
    reader
}

fn step6b_zero_crossing_hz(pcm: &[u8]) -> f32 {
    let samples: Vec<i16> = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b))
        .collect();
    if samples.len() < 2 {
        return 0.0;
    }
    let crossings = samples
        .windows(2)
        .filter(|w| (w[0] < 0 && w[1] >= 0) || (w[0] >= 0 && w[1] < 0))
        .count();
    (crossings as f32 / 2.0) / (samples.len() as f32 / 16_000.0)
}

struct Step6bDelayedFreqCheck {
    delay: Duration,
    calls: Arc<std::sync::atomic::AtomicUsize>,
}

impl CallerVoiceCheck for Step6bDelayedFreqCheck {
    fn compare(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
        let delay = self.delay;
        let calls = Arc::clone(&self.calls);
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(delay).await;
            let hz = step6b_zero_crossing_hz(&speech);
            if hz > 600.0 {
                Ok(VoiceMatch::AnotherVoice)
            } else {
                Ok(VoiceMatch::Fits)
            }
        })
    }
}

struct Step6bFreqLabelStt;

impl CallTranscriber for Step6bFreqLabelStt {
    fn early_decode(&self) -> bool {
        true
    }

    fn decodes_slowly(&self) -> bool {
        false
    }

    fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
        let mut saw_owner = false;
        let mut saw_stranger = false;
        for frame in sound.as_chunks::<VAD_FRAME_BYTES>().0 {
            if crate::dictation::streaming::pcm16_rms_dbfs(frame) > -40.0 {
                if step6b_zero_crossing_hz(frame) > 600.0 {
                    saw_stranger = true;
                } else {
                    saw_owner = true;
                }
            }
        }
        let text = match (saw_stranger, saw_owner) {
            (true, true) => "stranger owner".to_owned(),
            (true, false) => "stranger".to_owned(),
            (false, true) => "owner words".to_owned(),
            (false, false) => String::new(),
        };
        Box::pin(async move { Ok(text) })
    }
}

/// AutoEnd (`capture_auto_end` + `finish_auto_end`): streams owner-voice checks during live
/// speech (including after a pre-speech `PRE_ROLL` drain), drops stranger speech identically to
/// batch `filter_pcm_for_owner`, and finishes after end of speech with only the trailing piece.
#[tokio::test(start_paused = true)]
async fn step6b_auto_end_streams_owner_checks_during_speech_and_drops_stranger_identically() {
    let mut pcm = Vec::new();
    // 2.0 s pre-speech silence (exercises PRE_ROLL drain before speech onset).
    pcm.extend_from_slice(&step6b_tone_frames(100, -68.0, 100.0));
    // 3.0 s stranger (900 Hz) + 700 ms pause + 3.0 s owner (220 Hz) + 700 ms pause + 3.0 s owner
    // + 1.6 s trailing silence (AutoEnd triggers after PAUSE).
    pcm.extend_from_slice(&step6b_tone_frames(150, -28.0, 900.0));
    pcm.extend_from_slice(&step6b_tone_frames(35, -68.0, 100.0));
    pcm.extend_from_slice(&step6b_tone_frames(150, -24.0, 220.0));
    pcm.extend_from_slice(&step6b_tone_frames(35, -68.0, 100.0));
    pcm.extend_from_slice(&step6b_tone_frames(150, -24.0, 220.0));
    pcm.extend_from_slice(&step6b_tone_frames(80, -68.0, 100.0));

    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let filter_check = Arc::new(Step6bDelayedFreqCheck {
        delay: Duration::from_millis(250),
        calls: Arc::clone(&calls),
    });
    let cap = capture_auto_end(
        step6b_paced_reader(pcm, false),
        Arc::new(Step6bFreqLabelStt),
        None,
        Some(Arc::clone(&filter_check) as Arc<dyn CallerVoiceCheck>),
        None,
        None,
        |_| {},
    )
    .await;
    assert!(cap.spoke(), "auto-end must detect speech");
    assert!(
        calls.load(Ordering::SeqCst) >= 2,
        "earlier closed segments must already have been checked during speech, got {}",
        calls.load(Ordering::SeqCst)
    );

    let finish_started = tokio::time::Instant::now();
    let res = finish_auto_end(cap, MANUAL_FINISH_TIMEOUT, |_| {}).await;
    let finish_elapsed = finish_started.elapsed();
    assert_eq!(res.state, LockTalkState::Heard);
    assert_eq!(
        res.words, "owner words",
        "stranger segment must be dropped and owner words kept"
    );
    assert!(
        finish_elapsed < Duration::from_millis(400),
        "post-speech finish should score at most 1 tail segment (250 ms), took {finish_elapsed:?}"
    );
}

/// ManualStop (`#5013`): pause does NOT end the sentence, Power ends it, stranger speech is
/// dropped without losing owner words, and the 9 s continuous owner tail before Power already
/// caches its earlier 4 s segments during live speech.
#[tokio::test(start_paused = true)]
async fn step6b_manual_stop_keeps_5013_rules_and_streams_final_tail_before_power() {
    let mut pcm = Vec::new();
    // 400 ms quiet start + 3.0 s stranger + 1.5 s pause (must NOT end ManualStop!)
    // + 9.0 s continuous owner (4s + 4s + 1s tail) before Power ends capture.
    pcm.extend_from_slice(&step6b_tone_frames(20, -68.0, 100.0));
    pcm.extend_from_slice(&step6b_tone_frames(150, -28.0, 900.0));
    pcm.extend_from_slice(&step6b_tone_frames(75, -68.0, 100.0));
    pcm.extend_from_slice(&step6b_tone_frames(450, -24.0, 220.0));

    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let filter_check = Arc::new(Step6bDelayedFreqCheck {
        delay: Duration::from_millis(250),
        calls: Arc::clone(&calls),
    });
    let ext = Arc::new(Mutex::new(Some(ListenEndReason::Power)));
    let cap = capture_manual_stop(
        step6b_paced_reader(pcm, true),
        Arc::new(Step6bFreqLabelStt),
        None,
        Some(Arc::clone(&filter_check) as Arc<dyn CallerVoiceCheck>),
        Some(ext),
        |_| {},
    )
    .await;
    assert_eq!(
        cap.end_reason,
        ListenEndReason::Power,
        "1.5 s pause must not end ManualStop; Power must end it"
    );
    assert!(
        calls.load(Ordering::SeqCst) >= 2,
        "earlier segments of the stranger piece and 9 s owner tail must run during capture"
    );

    let finish_started = tokio::time::Instant::now();
    let res = finish_manual_stop(cap, MANUAL_FINISH_TIMEOUT, |_| {}).await;
    let finish_elapsed = finish_started.elapsed();
    assert_eq!(res.state, LockTalkState::Heard);
    assert!(
        !res.words.contains("stranger") && res.words.contains("owner words"),
        "expected owner words with zero stranger leakage, got {:?}",
        res.words
    );
    assert!(
        finish_elapsed < Duration::from_millis(450),
        "post-Power finish should score at most the final unclosed tail (250 ms), took {finish_elapsed:?}"
    );
}

/// Missing voice print, corrupted voice print JSON on disk, and failing voice-model checks must
/// all preserve exact `main` behaviour without dropping owner words.
#[tokio::test(start_paused = true)]
async fn step6b_missing_or_broken_owner_voice_print_matches_main_exactly() {
    use crate::calls::owner_voice_fixture::{put_model, test_service};
    use sha2::{Digest, Sha256};

    struct FailingVoiceCheck;
    impl CallerVoiceCheck for FailingVoiceCheck {
        fn compare(&self, _speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
            Box::pin(async { Err(crate::voice::refuse("test", "broken voice model", false)) })
        }
    }

    let tmp = crate::test_support::TestTempDir::new("step6b-broken-voiceprint");
    put_model(tmp.path());
    let (voice_service, _model) = test_service(tmp.path());
    // 1. Missing voice print -> check_for_dictation_filter returns None.
    assert!(voice_service
        .check_for_dictation_filter("owner-1")
        .is_none());

    // 2. Corrupted voice print JSON on disk (with model present) -> returns None.
    let prints_dir = tmp.path().join("owner-voice").join("prints");
    std::fs::create_dir_all(&prints_dir).unwrap();
    let print_name = format!("{:x}.json", Sha256::digest(b"owner-1"));
    std::fs::write(prints_dir.join(print_name), b"{corrupted-not-json").unwrap();
    assert!(
        voice_service
            .check_for_dictation_filter("owner-1")
            .is_none(),
        "corrupted voice print JSON must fall back to None"
    );

    let mut pcm = Vec::new();
    pcm.extend_from_slice(&step6b_tone_frames(20, -68.0, 100.0));
    pcm.extend_from_slice(&step6b_tone_frames(120, -24.0, 220.0));
    pcm.extend_from_slice(&step6b_tone_frames(80, -68.0, 100.0));

    let filters: [Option<Arc<dyn CallerVoiceCheck>>; 2] = [
        voice_service.check_for_dictation_filter("owner-1"),
        Some(Arc::new(FailingVoiceCheck)),
    ];
    for filter in filters {
        // AutoEnd
        let cap_auto = capture_auto_end(
            step6b_paced_reader(pcm.clone(), false),
            Arc::new(Step6bFreqLabelStt),
            None,
            filter.clone(),
            None,
            None,
            |_| {},
        )
        .await;
        let out_auto = finish_auto_end(cap_auto, MANUAL_FINISH_TIMEOUT, |_| {}).await;
        assert_eq!(out_auto.state, LockTalkState::Heard);
        assert_eq!(out_auto.words, "owner words");

        // ManualStop
        let ext = Arc::new(Mutex::new(Some(ListenEndReason::Power)));
        let cap_man = capture_manual_stop(
            step6b_paced_reader(pcm.clone(), true),
            Arc::new(Step6bFreqLabelStt),
            None,
            filter,
            Some(ext),
            |_| {},
        )
        .await;
        let out_man = finish_manual_stop(cap_man, MANUAL_FINISH_TIMEOUT, |_| {}).await;
        assert_eq!(out_man.state, LockTalkState::Heard);
        assert_eq!(out_man.words, "owner words");
    }
}

/// Recorder that never closes + abandoned capture or timed-out finish must immediately cancel
/// queued owner-voice checks so abandoned recordings never keep running checks in the background.
#[tokio::test]
async fn step6b_recorder_that_does_not_close_aborts_streaming_worker_on_drop_or_timeout() {
    struct GatedCheck {
        started: Arc<std::sync::atomic::AtomicUsize>,
        first_started: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }
    impl CallerVoiceCheck for GatedCheck {
        fn compare(&self, _speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
            let started = Arc::clone(&self.started);
            let first_started = Arc::clone(&self.first_started);
            let release = Arc::clone(&self.release);
            Box::pin(async move {
                if started.fetch_add(1, Ordering::SeqCst) == 0 {
                    first_started.notify_one();
                }
                release.notified().await;
                Ok(VoiceMatch::Fits)
            })
        }
    }

    let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let first_started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let check = Arc::new(GatedCheck {
        started: Arc::clone(&started),
        first_started: Arc::clone(&first_started),
        release: Arc::clone(&release),
    });

    // Feed 14 s of continuous audio into a duplex recorder that NEVER closes, then drop
    // capture_manual_stop mid-flight (simulating abandoned/cancelled talk).
    let (mut writer, reader) = tokio::io::duplex(256 * 1024);
    let pcm = step6b_tone_frames(700, -24.0, 220.0);
    let feeder = tokio::spawn(async move {
        let _ = writer.write_all(&pcm).await;
        // Keep writer open forever: recorder never closes.
        std::future::pending::<()>().await;
    });

    let check_dyn: Arc<dyn CallerVoiceCheck> = Arc::clone(&check) as Arc<dyn CallerVoiceCheck>;
    let capture_task = tokio::spawn(async move {
        capture_manual_stop(
            reader,
            Arc::new(Step6bFreqLabelStt),
            None,
            Some(check_dyn),
            None,
            |_| {},
        )
        .await
    });

    tokio::time::timeout(Duration::from_secs(5), first_started.notified())
        .await
        .expect(
            "streaming owner worker should start first queued segment while recorder stays open",
        );
    assert_eq!(started.load(Ordering::SeqCst), 1);

    // Abort capture (simulates external stop/cancel when recorder never closes), then release gate.
    capture_task.abort();
    let _ = capture_task.await;
    feeder.abort();
    release.notify_waiters();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        started.load(Ordering::SeqCst),
        1,
        "queued streaming owner checks must never start after capture is abandoned"
    );
}

/// Row 3205 (`short3` + no-pause short utterances): after Stop, ManualStop must NEVER run more
/// owner-voice checks than AutoEnd (`main`) for any sentence length (with or without `< 0.6 s`
/// breath pauses), while still dropping stranger speech and accepting a real owner address.
#[tokio::test(start_paused = true)]
async fn step6b_short_sentence_never_exceeds_main_post_stop_owner_checks() {
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    /// Models `LocalModel::worker`: `owner` and `owner_filter` share one serialized worker mutex
    /// and take phone-speed time (`~0.45x` audio duration) per check, recording how many checks
    /// complete before vs after Stop.
    struct SerializedPhoneVoiceCheck {
        worker: tokio::sync::Mutex<()>,
        stopped: AtomicBool,
        before_stop: AtomicUsize,
        after_stop: AtomicUsize,
        total_started: AtomicUsize,
    }

    impl SerializedPhoneVoiceCheck {
        fn new() -> Self {
            Self {
                worker: tokio::sync::Mutex::new(()),
                stopped: AtomicBool::new(false),
                before_stop: AtomicUsize::new(0),
                after_stop: AtomicUsize::new(0),
                total_started: AtomicUsize::new(0),
            }
        }

        fn mark_stopped(&self) {
            self.stopped.store(true, Ordering::SeqCst);
        }

        fn counts(&self) -> (usize, usize, usize) {
            (
                self.before_stop.load(Ordering::SeqCst),
                self.after_stop.load(Ordering::SeqCst),
                self.total_started.load(Ordering::SeqCst),
            )
        }
    }

    struct SharedCheck(Arc<SerializedPhoneVoiceCheck>);

    impl CallerVoiceCheck for SharedCheck {
        fn compare(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
            let inner = Arc::clone(&self.0);
            Box::pin(async move {
                inner.total_started.fetch_add(1, Ordering::SeqCst);
                let _guard = inner.worker.lock().await;
                let audio_ms = (speech.len() as u64 * 1000) / (16_000 * 2);
                let work_ms = (audio_ms * 45 / 100).max(250);
                tokio::time::sleep(Duration::from_millis(work_ms)).await;
                if inner.stopped.load(Ordering::SeqCst) {
                    inner.after_stop.fetch_add(1, Ordering::SeqCst);
                } else {
                    inner.before_stop.fetch_add(1, Ordering::SeqCst);
                }
                let hz = step6b_zero_crossing_hz(&speech);
                if hz > 600.0 {
                    Ok(VoiceMatch::AnotherVoice)
                } else {
                    Ok(VoiceMatch::Fits)
                }
            })
        }
    }

    // Helper: run ManualStop (Power stop at end of `manual_pcm`) and AutoEnd (same speech + 1.5 s
    // auto-end silence) and return `(manual_counts, auto_counts, man_end_to_finish, auto_end_to_finish, manual_result)`.
    async fn run_pair(
        speech_pcm: &[u8],
    ) -> (
        (usize, usize, usize),
        (usize, usize, usize),
        Duration,
        Duration,
        LockTalk,
    ) {
        let speech_end_offset =
            Duration::from_millis((15 * 20) + ((speech_pcm.len() as u64 * 1000) / (16_000 * 2)));

        let mut manual_pcm = Vec::new();
        manual_pcm.extend_from_slice(&step6b_tone_frames(15, -68.0, 100.0));
        manual_pcm.extend_from_slice(speech_pcm);
        // 200 ms after speech ends, person presses Power stop (exact short3 shape).
        manual_pcm.extend_from_slice(&step6b_tone_frames(10, -68.0, 100.0));

        let mut auto_pcm = Vec::new();
        auto_pcm.extend_from_slice(&step6b_tone_frames(15, -68.0, 100.0));
        auto_pcm.extend_from_slice(speech_pcm);
        auto_pcm.extend_from_slice(&step6b_tone_frames(80, -68.0, 100.0));

        // 1. AutoEnd baseline (main's batch filter_pcm_for_owner after AutoEnd).
        let auto_started = tokio::time::Instant::now();
        let auto_state = Arc::new(SerializedPhoneVoiceCheck::new());
        let auto_owner: Arc<dyn CallerVoiceCheck> = Arc::new(SharedCheck(Arc::clone(&auto_state)));
        let auto_filter: Arc<dyn CallerVoiceCheck> = Arc::new(SharedCheck(Arc::clone(&auto_state)));
        let cap_auto = capture_auto_end(
            step6b_paced_reader(auto_pcm, false),
            Arc::new(Step6bFreqLabelStt),
            Some(auto_owner),
            Some(auto_filter),
            None,
            None,
            |_| {},
        )
        .await;
        auto_state.mark_stopped();
        let res_auto = finish_auto_end(cap_auto, MANUAL_FINISH_TIMEOUT, |_| {}).await;
        let auto_end_to_finish = auto_started.elapsed().saturating_sub(speech_end_offset);
        assert_eq!(res_auto.state, LockTalkState::Heard, "{res_auto:?}");
        let auto_counts = auto_state.counts();

        // 2. ManualStop (Power stop).
        let man_started = tokio::time::Instant::now();
        let man_state = Arc::new(SerializedPhoneVoiceCheck::new());
        let man_owner: Arc<dyn CallerVoiceCheck> = Arc::new(SharedCheck(Arc::clone(&man_state)));
        let man_filter: Arc<dyn CallerVoiceCheck> = Arc::new(SharedCheck(Arc::clone(&man_state)));
        let ext = Arc::new(Mutex::new(Some(ListenEndReason::Power)));
        let cap_man = capture_manual_stop(
            step6b_paced_reader(manual_pcm, true),
            Arc::new(Step6bFreqLabelStt),
            Some(man_owner),
            Some(man_filter),
            Some(ext),
            |_| {},
        )
        .await;
        man_state.mark_stopped();
        let res_man = finish_manual_stop(cap_man, MANUAL_FINISH_TIMEOUT, |_| {}).await;
        let man_end_to_finish = man_started.elapsed().saturating_sub(speech_end_offset);
        let man_counts = man_state.counts();

        (
            man_counts,
            auto_counts,
            man_end_to_finish,
            auto_end_to_finish,
            res_man,
        )
    }

    // Case 1: `short3` shape (4.4 s speech with 0.4 s and 0.5 s gaps, both < 0.6 s pause split).
    let mut short3 = Vec::new();
    short3.extend_from_slice(&step6b_tone_frames(65, -24.0, 220.0)); // 1.3 s
    short3.extend_from_slice(&step6b_tone_frames(20, -68.0, 100.0)); // 0.4 s (< 0.6 s)
    short3.extend_from_slice(&step6b_tone_frames(55, -24.0, 220.0)); // 1.1 s
    short3.extend_from_slice(&step6b_tone_frames(25, -68.0, 100.0)); // 0.5 s (< 0.6 s)
    short3.extend_from_slice(&step6b_tone_frames(55, -24.0, 220.0)); // 1.1 s (total 4.4 s)
    let (man_short3, auto_short3, man_ms, auto_ms, res_short3) = run_pair(&short3).await;
    assert_eq!(res_short3.state, LockTalkState::Heard, "{res_short3:?}");
    assert!(
        !res_short3.words.contains("stranger") && res_short3.words.contains("owner words"),
        "expected owner words without stranger, got {:?}",
        res_short3.words
    );
    assert!(
        man_short3.1 <= auto_short3.1,
        "short3 ManualStop post-Stop owner checks ({}) must not exceed AutoEnd ({}) (manual={man_short3:?}, auto={auto_short3:?})",
        man_short3.1,
        auto_short3.1,
    );
    assert!(
        man_short3.2 <= auto_short3.2,
        "short3 ManualStop total owner checks ({}) must not exceed AutoEnd ({}) (manual={man_short3:?}, auto={auto_short3:?})",
        man_short3.2,
        auto_short3.2,
    );
    assert!(
        man_ms <= auto_ms,
        "short3 ManualStop end_of_speech->finish ({man_ms:?}) must not exceed AutoEnd ({auto_ms:?})"
    );

    // Case 2: Continuous sentences with NO pause at all across short and medium lengths
    // (3.0 s, 4.4 s, and 5.4 s crossing NO_BREATH = 5.0 s).
    for (label, frames) in [
        ("3.0s_no_pause", 150),
        ("4.4s_no_pause", 220),
        ("5.4s_no_pause", 270),
    ] {
        let continuous = step6b_tone_frames(frames, -24.0, 220.0);
        let (man_c, auto_c, man_c_ms, auto_c_ms, res_c) = run_pair(&continuous).await;
        assert_eq!(res_c.state, LockTalkState::Heard, "{label}: {res_c:?}");
        assert!(
            !res_c.words.contains("stranger") && res_c.words.contains("owner words"),
            "{label}: expected owner words without stranger, got {:?}",
            res_c.words
        );
        assert!(
            man_c.2 <= auto_c.2,
            "{label} ManualStop total owner checks ({}) must not exceed AutoEnd ({}) (manual={man_c:?}, auto={auto_c:?})",
            man_c.2,
            auto_c.2,
        );
        assert!(
            man_c_ms <= auto_c_ms + Duration::from_millis(20),
            "{label} ManualStop end_of_speech->finish ({man_c_ms:?}) must not exceed AutoEnd ({auto_c_ms:?}) by more than 1 frame (manual={man_c:?}, auto={auto_c:?})",
        );
    }

    // Case 3: Stranger-only short sentence is still rejected as AnotherVoice.
    let mut stranger_only = Vec::new();
    stranger_only.extend_from_slice(&step6b_tone_frames(15, -68.0, 100.0));
    stranger_only.extend_from_slice(&step6b_tone_frames(175, -24.0, 900.0));
    stranger_only.extend_from_slice(&step6b_tone_frames(10, -68.0, 100.0));
    let s_state = Arc::new(SerializedPhoneVoiceCheck::new());
    let cap_stranger = capture_manual_stop(
        step6b_paced_reader(stranger_only, true),
        Arc::new(Step6bFreqLabelStt),
        Some(Arc::new(SharedCheck(Arc::clone(&s_state)))),
        Some(Arc::new(SharedCheck(Arc::clone(&s_state)))),
        Some(Arc::new(Mutex::new(Some(ListenEndReason::Power)))),
        |_| {},
    )
    .await;
    s_state.mark_stopped();
    let res_stranger = finish_manual_stop(cap_stranger, MANUAL_FINISH_TIMEOUT, |_| {}).await;
    assert_eq!(
        res_stranger.state,
        LockTalkState::AnotherVoice,
        "{res_stranger:?}"
    );
    assert!(res_stranger.words.is_empty());

    // Case 4: Mixed owner + stranger with >= 0.6 s pause drops stranger and keeps owner words.
    let mut mixed = Vec::new();
    mixed.extend_from_slice(&step6b_tone_frames(15, -68.0, 100.0));
    mixed.extend_from_slice(&step6b_tone_frames(125, -24.0, 220.0)); // 2.5 s owner
    mixed.extend_from_slice(&step6b_tone_frames(35, -68.0, 100.0)); // 0.7 s pause
    mixed.extend_from_slice(&step6b_tone_frames(80, -24.0, 900.0)); // 1.6 s stranger
    mixed.extend_from_slice(&step6b_tone_frames(35, -68.0, 100.0)); // 0.7 s pause
    mixed.extend_from_slice(&step6b_tone_frames(80, -24.0, 220.0)); // 1.6 s owner
    mixed.extend_from_slice(&step6b_tone_frames(10, -68.0, 100.0));
    let m_state = Arc::new(SerializedPhoneVoiceCheck::new());
    let cap_mixed = capture_manual_stop(
        step6b_paced_reader(mixed, true),
        Arc::new(Step6bFreqLabelStt),
        Some(Arc::new(SharedCheck(Arc::clone(&m_state)))),
        Some(Arc::new(SharedCheck(Arc::clone(&m_state)))),
        Some(Arc::new(Mutex::new(Some(ListenEndReason::Power)))),
        |_| {},
    )
    .await;
    m_state.mark_stopped();
    let res_mixed = finish_manual_stop(cap_mixed, MANUAL_FINISH_TIMEOUT, |_| {}).await;
    assert_eq!(res_mixed.state, LockTalkState::Heard, "{res_mixed:?}");
    assert!(
        !res_mixed.words.contains("stranger") && res_mixed.words.contains("owner words"),
        "stranger must be dropped, got {:?}",
        res_mixed.words
    );
}

#[tokio::test(start_paused = true)]
async fn r3150_long_hold_decodes_during_listening_without_post_stop_retry_storm() {
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    struct PhoneSpeedHoldStt {
        stopped: Arc<AtomicBool>,
        calls_after_stop: Arc<AtomicUsize>,
    }

    impl CallTranscriber for PhoneSpeedHoldStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let after_stop = self.stopped.load(Ordering::SeqCst);
            if after_stop {
                self.calls_after_stop.fetch_add(1, Ordering::SeqCst);
            }
            let dur_ms = (sound.len() as u64 * 1_000) / (SECOND_OF_SOUND as u64);
            let sleep_ms = (dur_ms * 35) / 100;
            // Detect unique final marker amplitude (~14_000) vs normal speech (~6_000).
            let mut max_amp = 0i32;
            for chunk in sound.chunks_exact(2) {
                let s = i16::from_le_bytes([chunk[0], chunk[1]]) as i32;
                max_amp = max_amp.max(s.abs());
            }
            let text = if max_amp >= 11_000 {
                "final saturday map".to_owned()
            } else if max_amp >= 3_000 {
                "hello trail granada".to_owned()
            } else {
                String::new()
            };
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
                Ok(text)
            })
        }
    }

    let stopped = Arc::new(AtomicBool::new(false));
    let calls_after_stop = Arc::new(AtomicUsize::new(0));
    let stt = Arc::new(PhoneSpeedHoldStt {
        stopped: Arc::clone(&stopped),
        calls_after_stop: Arc::clone(&calls_after_stop),
    });

    let (mut writer, reader) = tokio::io::duplex(64 * 1024);
    let stopped_feed = Arc::clone(&stopped);
    tokio::spawn(async move {
        let make_frame = |amp: f32| -> Vec<u8> {
            let mut buf = Vec::with_capacity(VAD_FRAME_BYTES);
            for i in 0..320usize {
                let s = ((i as f32 * 0.25).sin() * amp) as i16;
                buf.extend_from_slice(&s.to_le_bytes());
            }
            buf
        };
        let quiet = make_frame(10.0);
        let speech = make_frame(6_000.0);
        let final_speech = make_frame(14_000.0);
        // 5 minutes (60 x 5 s cycles): 2.2 s speech, 0.5 s gap, 1.5 s speech, 0.8 s gap,
        // then unique final phrase in the last 3 s.
        for _ in 0..60usize {
            for frame_idx in 0..250usize {
                let frame = if frame_idx < 110 || (135..210).contains(&frame_idx) {
                    &speech
                } else {
                    &quiet
                };
                if writer.write_all(frame).await.is_err() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        for frame_idx in 0..150usize {
            let frame = if frame_idx < 120 {
                &final_speech
            } else {
                &quiet
            };
            if writer.write_all(frame).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        stopped_feed.store(true, Ordering::SeqCst);
        drop(writer);
    });

    let cap = capture_manual_stop(reader, stt, None, None, None, |_| {}).await;
    let stop_at = tokio::time::Instant::now();
    let done = finish_manual_stop(cap, MANUAL_FINISH_TIMEOUT, |_| {}).await;
    let post_stop = stop_at.elapsed();
    let after = calls_after_stop.load(Ordering::SeqCst);

    assert_eq!(done.state, LockTalkState::Heard, "done={done:?}");
    assert!(
        done.words.contains("final saturday map"),
        "missing known final phrase after 5-min hold: tail={:?}",
        done.words
            .chars()
            .rev()
            .take(80)
            .collect::<String>()
            .chars()
            .rev()
            .collect::<String>()
    );
    assert!(
        after <= 3,
        "expected <= 3 STT calls after Stop on 5-min hold, got {after} (post_stop={post_stop:?})"
    );
    assert!(
        post_stop < Duration::from_secs(6),
        "5-min hold post-Stop finish must be < 6 s, got {post_stop:?} (calls_after_stop={after})"
    );
}

#[tokio::test(start_paused = true)]
async fn r3150_real_60s_timeout_sends_partial_words_with_plain_notice() {
    struct HangingTailStt;

    impl CallTranscriber for HangingTailStt {
        fn early_decode(&self) -> bool {
            true
        }
        fn decodes_slowly(&self) -> bool {
            false
        }
        fn transcribe_16khz_pcm<'a>(&'a self, sound: &'a [u8]) -> CallFuture<'a, String> {
            let mut max_amp = 0i32;
            for chunk in sound.chunks_exact(2) {
                let s = i16::from_le_bytes([chunk[0], chunk[1]]) as i32;
                max_amp = max_amp.max(s.abs());
            }
            if max_amp >= 11_000 {
                // Simulate a genuinely hung STT helper on the tail piece.
                Box::pin(std::future::pending())
            } else {
                Box::pin(async {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    Ok("first part understood".to_owned())
                })
            }
        }
    }

    let (mut writer, reader) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move {
        let make_frame = |amp: f32| -> Vec<u8> {
            let mut buf = Vec::with_capacity(VAD_FRAME_BYTES);
            for i in 0..320usize {
                let s = ((i as f32 * 0.25).sin() * amp) as i16;
                buf.extend_from_slice(&s.to_le_bytes());
            }
            buf
        };
        let quiet = make_frame(10.0);
        let first = make_frame(6_000.0);
        let tail = make_frame(14_000.0);
        // Seed 400 ms quiet startup so ManualSpeechClock sets its noise floor below speech,
        // then Piece 1 (2.4 s) + 1.0 s pause so piece 1 commits cleanly during listening,
        // then tail piece (2.0 s) that hangs in STT.
        for _ in 0..20 {
            let _ = writer.write_all(&quiet).await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for _ in 0..120 {
            let _ = writer.write_all(&first).await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for _ in 0..50 {
            let _ = writer.write_all(&quiet).await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for _ in 0..100 {
            let _ = writer.write_all(&tail).await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        drop(writer);
    });

    let cap = capture_manual_stop(reader, Arc::new(HangingTailStt), None, None, None, |_| {}).await;
    let stop_at = tokio::time::Instant::now();
    let done = finish_manual_stop(cap, MANUAL_FINISH_TIMEOUT, |_| {}).await;
    let elapsed = stop_at.elapsed();

    assert!(
        elapsed >= MANUAL_FINISH_TIMEOUT
            && elapsed < MANUAL_FINISH_TIMEOUT + Duration::from_secs(2),
        "hung helper must still end at 60 s limit, got {elapsed:?}"
    );
    assert_eq!(done.state, LockTalkState::Heard, "done={done:?}");
    assert_eq!(done.words, "first part understood");
    assert_eq!(
        done.answer, "I sent what I understood. The end is missing, please say it again.",
        "partial timeout must carry the exact plain-word notice"
    );
}

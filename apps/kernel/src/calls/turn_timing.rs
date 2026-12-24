//! Per-turn response timing of an agent call's voice, shared by the cascade and the live voice (docs/VOICE.md,
//! Response latency): the end of the caller's speech to the first agent audio sent to the line, with every stage in
//! between that the engine has, per turn and as p50/p95 per call. Only instants and counts are kept: no audio, text
//! or numbers.
use std::collections::BTreeMap;
use std::time::Instant;

use crate::local::{CallVoiceStage, CallVoiceStageTiming, CallVoiceTiming};

/// Every stage, in the order they happen. An engine marks the ones it has (the live voice has no recognition step).
const STAGES: [CallVoiceStage; 7] = [
    CallVoiceStage::SpeechEnd,
    CallVoiceStage::Endpoint,
    CallVoiceStage::Recognized,
    CallVoiceStage::Delivered,
    CallVoiceStage::ModelFirstToken,
    CallVoiceStage::SynthFirstAudio,
    CallVoiceStage::FirstAudioOut,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnKind {
    /// The voice spoke before the caller said anything (the disclosure).
    Greeting,
    /// A reply to the caller.
    Reply,
}

#[derive(Debug, Clone)]
struct Turn {
    kind: TurnKind,
    marks: [Option<Instant>; STAGES.len()],
}

impl Turn {
    fn new(kind: TurnKind) -> Self {
        Self {
            kind,
            marks: [None; STAGES.len()],
        }
    }

    fn at(&self, stage: CallVoiceStage) -> Option<Instant> {
        self.marks[stage_index(stage)]
    }

    fn on_line(&self) -> bool {
        self.at(CallVoiceStage::FirstAudioOut).is_some()
    }

    /// The marks this turn has, in stage order.
    fn present(&self) -> Vec<(CallVoiceStage, Instant)> {
        STAGES
            .iter()
            .filter_map(|stage| Some((*stage, self.at(*stage)?)))
            .collect()
    }
}

fn stage_index(stage: CallVoiceStage) -> usize {
    STAGES
        .iter()
        .position(|known| *known == stage)
        .expect("every stage is listed")
}

/// One call's turns. The voice loop marks what it sees; [`Self::summary`] reports them.
#[derive(Debug, Default, Clone)]
pub struct TurnTimer {
    /// The last caller frame that carried speech: where waiting for silence starts counting.
    last_voiced: Option<Instant>,
    current: Option<Turn>,
    replies: Vec<Turn>,
    greetings: u32,
    interrupted: u32,
    unanswered: u32,
}

impl TurnTimer {
    pub fn caller_frame(&mut self, voiced: bool, at: Instant) {
        if voiced {
            self.last_voiced = Some(at);
        }
    }

    /// The caller started talking: a reply that has not reached the line yet is unanswered, one that is playing is
    /// interrupted (and still timed).
    pub fn caller_started(&mut self) {
        if let Some(turn) = self.current.take() {
            if turn.kind == TurnKind::Reply && turn.on_line() {
                self.interrupted += 1;
            }
            self.close(turn);
        }
    }

    /// The reply finished playing: the caller's next words answer it, they do not interrupt it.
    pub fn reply_finished(&mut self) {
        if let Some(turn) = self.current.take() {
            self.close(turn);
        }
    }

    /// The open turn is not timed: its reply waited for the person, not for the voice.
    pub fn set_aside(&mut self) {
        self.current = None;
    }

    /// The caller's turn ended (the voice's endpoint decision): a reply turn starts at the last voiced frame.
    pub fn endpoint(&mut self, at: Instant) {
        if let Some(turn) = self.current.take() {
            self.close(turn);
        }
        let mut turn = Turn::new(TurnKind::Reply);
        turn.marks[stage_index(CallVoiceStage::SpeechEnd)] = Some(self.last_voiced.unwrap_or(at));
        turn.marks[stage_index(CallVoiceStage::Endpoint)] = Some(at);
        self.current = Some(turn);
    }

    /// The open turn's audio has reached the line.
    pub fn on_line(&self) -> bool {
        self.current.as_ref().is_some_and(Turn::on_line)
    }

    /// Marks a later stage of the open turn, once. Voice output with no caller turn before it is a greeting (counted,
    /// never timed).
    pub fn mark(&mut self, stage: CallVoiceStage, at: Instant) {
        let turn = self
            .current
            .get_or_insert_with(|| Turn::new(TurnKind::Greeting));
        let slot = &mut turn.marks[stage_index(stage)];
        if slot.is_none() {
            *slot = Some(at);
        }
    }

    fn close(&mut self, turn: Turn) {
        match turn.kind {
            TurnKind::Greeting => self.greetings += 1,
            TurnKind::Reply if turn.on_line() => self.replies.push(turn),
            TurnKind::Reply => self.unanswered += 1,
        }
    }

    /// The timing so far, with the open turn closed as of now. Each interval is between successive marks a reply has,
    /// so an engine's missing stage shows as an interval that spans it, never as a zero.
    pub fn summary(&self) -> CallVoiceTiming {
        let mut timer = self.clone();
        if let Some(turn) = timer.current.take() {
            timer.close(turn);
        }
        let mut intervals: BTreeMap<(usize, usize), Vec<u64>> = BTreeMap::new();
        for turn in &timer.replies {
            let present = turn.present();
            for pair in present.windows(2) {
                intervals
                    .entry((stage_index(pair[0].0), stage_index(pair[1].0)))
                    .or_default()
                    .push(millis(pair[1].1, pair[0].1));
            }
        }
        let total = timer
            .replies
            .iter()
            .filter_map(|turn| {
                Some(millis(
                    turn.at(CallVoiceStage::FirstAudioOut)?,
                    turn.at(CallVoiceStage::SpeechEnd)?,
                ))
            })
            .collect();
        let mut stages = intervals
            .into_iter()
            .map(|((from, to), samples)| timing(STAGES[from], STAGES[to], samples))
            .collect::<Vec<_>>();
        stages.push(timing(
            CallVoiceStage::SpeechEnd,
            CallVoiceStage::FirstAudioOut,
            total,
        ));
        CallVoiceTiming {
            replies: u32::try_from(timer.replies.len()).unwrap_or(u32::MAX),
            greetings: timer.greetings,
            interrupted: timer.interrupted,
            unanswered: timer.unanswered,
            stages,
        }
    }

    /// The open reply's stage times in milliseconds from the end of the caller's speech, for its log line.
    pub fn reply_marks(&self) -> Option<Vec<(CallVoiceStage, u64)>> {
        let turn = self
            .current
            .as_ref()
            .filter(|turn| turn.kind == TurnKind::Reply)?;
        let start = turn.at(CallVoiceStage::SpeechEnd)?;
        Some(
            turn.present()
                .into_iter()
                .map(|(stage, at)| (stage, millis(at, start)))
                .collect(),
        )
    }
}

fn millis(at: Instant, from: Instant) -> u64 {
    u64::try_from(at.saturating_duration_since(from).as_millis()).unwrap_or(u64::MAX)
}

fn timing(from: CallVoiceStage, to: CallVoiceStage, mut samples: Vec<u64>) -> CallVoiceStageTiming {
    samples.sort_unstable();
    CallVoiceStageTiming {
        from,
        to,
        count: u32::try_from(samples.len()).unwrap_or(u32::MAX),
        p50_ms: percentile(&samples, 50),
        p95_ms: percentile(&samples, 95),
    }
}

/// Nearest-rank percentile of sorted samples.
fn percentile(sorted: &[u64], pct: usize) -> Option<u64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (pct * sorted.len()).div_ceil(100).max(1);
    sorted.get(rank - 1).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn ms(base: Instant, value: u64) -> Instant {
        base + Duration::from_millis(value)
    }

    #[test]
    fn each_reply_is_timed_from_the_last_voiced_frame_to_the_line_and_reported_as_p50_p95() {
        let base = Instant::now();
        let mut timer = TurnTimer::default();
        // The disclosure: a greeting, counted and never timed.
        timer.mark(CallVoiceStage::SynthFirstAudio, ms(base, 300));
        timer.mark(CallVoiceStage::FirstAudioOut, ms(base, 320));
        for (offset, reply_ms) in [(1_000, 900), (5_000, 1_100), (9_000, 2_000)] {
            timer.caller_started();
            timer.caller_frame(true, ms(base, offset));
            timer.caller_frame(false, ms(base, offset + 20));
            timer.endpoint(ms(base, offset + 500));
            timer.mark(
                CallVoiceStage::SynthFirstAudio,
                ms(base, offset + reply_ms - 50),
            );
            timer.mark(CallVoiceStage::FirstAudioOut, ms(base, offset + reply_ms));
        }
        let summary = timer.summary();
        assert_eq!(
            (summary.replies, summary.greetings, summary.unanswered),
            (3, 1, 0)
        );
        let total = summary.stages.last().unwrap();
        assert_eq!(
            (total.from, total.to, total.count),
            (CallVoiceStage::SpeechEnd, CallVoiceStage::FirstAudioOut, 3)
        );
        assert_eq!((total.p50_ms, total.p95_ms), (Some(1_100), Some(2_000)));
        let endpointing = &summary.stages[0];
        assert_eq!(
            (endpointing.from, endpointing.to, endpointing.p50_ms),
            (
                CallVoiceStage::SpeechEnd,
                CallVoiceStage::Endpoint,
                Some(500)
            )
        );
        assert!(
            summary.stages.iter().any(|stage| stage.from == CallVoiceStage::Endpoint
                && stage.to == CallVoiceStage::SynthFirstAudio),
            "an engine without recognition reports the span over the stages it does not have: {summary:?}"
        );
    }

    #[test]
    fn a_reply_that_never_reaches_the_line_is_unanswered_and_one_cut_off_is_interrupted() {
        let base = Instant::now();
        let mut timer = TurnTimer::default();
        timer.caller_frame(true, ms(base, 0));
        timer.endpoint(ms(base, 400));
        // The caller talks again before any audio: unanswered.
        timer.caller_started();
        timer.caller_frame(true, ms(base, 2_000));
        timer.endpoint(ms(base, 2_400));
        timer.mark(CallVoiceStage::SynthFirstAudio, ms(base, 2_900));
        timer.mark(CallVoiceStage::FirstAudioOut, ms(base, 2_920));
        // The caller talks over the playing reply: interrupted, still timed.
        timer.caller_started();
        let summary = timer.summary();
        assert_eq!(
            (summary.replies, summary.unanswered, summary.interrupted),
            (1, 1, 1)
        );
        assert_eq!(summary.stages.last().unwrap().p50_ms, Some(920));
    }

    #[test]
    fn a_caller_who_speaks_after_the_reply_finished_did_not_interrupt_it() {
        let base = Instant::now();
        let mut timer = TurnTimer::default();
        timer.caller_frame(true, ms(base, 0));
        timer.endpoint(ms(base, 400));
        timer.mark(CallVoiceStage::SynthFirstAudio, ms(base, 700));
        timer.mark(CallVoiceStage::FirstAudioOut, ms(base, 720));
        timer.reply_finished();
        timer.caller_started();
        let summary = timer.summary();
        assert_eq!(
            (summary.replies, summary.unanswered, summary.interrupted),
            (1, 0, 0)
        );
    }
}

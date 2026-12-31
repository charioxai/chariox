// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1334: the service starts a reply before it is certain that the caller has finished. The reply waits here,
//! unheard, until the call says so; when the caller goes on instead, it is dropped and leaves the conversation.
use super::duplex::{DuplexEvent, ReplyUsage};

/// What the session does with an event of the service.
#[derive(Debug, PartialEq, Eq)]
pub enum Admit {
    /// Handle it now.
    Pass(DuplexEvent),
    /// Kept for [`HeldReply::release`], or part of a dropped reply.
    Nothing,
    /// A dropped reply is over, and this is what it cost.
    Over(ReplyUsage),
    /// A dropped reply that only started now: stop it.
    Cancel,
    /// An item of a dropped reply that only appeared now: remove it from the conversation.
    Remove(String),
}

/// A reply nobody heard, to be taken back from the service.
#[derive(Debug, PartialEq, Eq)]
pub struct DroppedReply {
    /// The service still makes it.
    pub running: bool,
    /// Its items in the conversation.
    pub items: Vec<String>,
    /// What each reply that was already complete cost; one still running tells it when it ends ([`Admit::Over`]).
    pub over: Vec<ReplyUsage>,
}

#[derive(Debug, Default)]
enum State {
    /// Replies are heard as they come.
    #[default]
    Open,
    /// The service ended the caller's turn, the call has not.
    Waiting {
        reply: Vec<DuplexEvent>,
        items: Vec<String>,
        started: bool,
        /// Until this turn's reply starts, what comes still belongs to the dropped one.
        after_dropped: bool,
    },
    /// The caller went on: the reply is gone, late parts of it too.
    Dropped,
}

/// Holds each reply between the service's end of the caller's turn and the call's. Without `enabled` every event
/// passes.
#[derive(Debug)]
pub struct HeldReply {
    enabled: bool,
    state: State,
}

impl HeldReply {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            state: State::Open,
        }
    }

    /// The service ended the caller's turn.
    pub fn caller_stopped(&mut self) {
        if !self.enabled || matches!(self.state, State::Waiting { .. }) {
            return;
        }
        self.state = State::Waiting {
            reply: Vec::new(),
            items: Vec::new(),
            started: false,
            after_dropped: matches!(self.state, State::Dropped),
        };
    }

    /// The caller talks. Returns the reply that this drops, if one was waiting.
    pub fn caller_started(&mut self) -> Option<DroppedReply> {
        if !matches!(self.state, State::Waiting { .. }) {
            return None;
        }
        match std::mem::replace(&mut self.state, State::Dropped) {
            State::Waiting { reply, items, .. } => {
                let over = reply.iter().filter_map(finished).collect();
                let running = reply
                    .iter()
                    .rfind(|event| finished(event).is_some() || is_started(event))
                    .is_some_and(is_started);
                Some(DroppedReply {
                    running,
                    items,
                    over,
                })
            }
            State::Open | State::Dropped => None,
        }
    }

    /// The call rejects a held early reply (e.g. after a short mid-sentence backchannel like "Mm."
    /// or "Yes."). Drops any waiting reply and returns to [`State::Open`] immediately whenever no
    /// response is still running (including when no early reply ever started).
    pub fn discard(&mut self) -> Option<DroppedReply> {
        let dropped = self.caller_started()?;
        if !dropped.running {
            self.state = State::Open;
        }
        Some(dropped)
    }

    /// Reopens a stale [`State::Dropped`] before sending explicit `speak_now` guidance so the
    /// requested guidance reply is never cancelled by an earlier discarded turn.
    pub fn open_for_guidance(&mut self) {
        if matches!(self.state, State::Dropped) {
            self.state = State::Open;
        }
    }

    /// The caller has finished: what waited is heard now, in its order, and the rest of the reply as it comes.
    pub fn release(&mut self) -> Vec<DuplexEvent> {
        match std::mem::take(&mut self.state) {
            State::Waiting { reply, .. } => reply,
            State::Open => Vec::new(),
            // The caller went on before the call's word arrived.
            State::Dropped => {
                self.state = State::Dropped;
                Vec::new()
            }
        }
    }

    pub fn admit(&mut self, event: DuplexEvent) -> Admit {
        if !is_reply(&event) {
            return Admit::Pass(event);
        }
        match &mut self.state {
            State::Open => Admit::Pass(event),
            State::Waiting {
                reply,
                items,
                started,
                after_dropped,
            } => {
                if is_started(&event) {
                    *started = true;
                }
                if !*started {
                    return if *after_dropped {
                        drop_late(event)
                    } else {
                        Admit::Pass(event)
                    };
                }
                match event {
                    DuplexEvent::ReplyItem { item_id } => items.push(item_id),
                    event => reply.push(event),
                }
                Admit::Nothing
            }
            State::Dropped => {
                let admit = drop_late(event);
                if matches!(admit, Admit::Over(_)) {
                    self.state = State::Open;
                }
                admit
            }
        }
    }
}

fn is_started(event: &DuplexEvent) -> bool {
    matches!(
        event,
        DuplexEvent::ResponseStarted
            | DuplexEvent::InBandResponseStarted { .. }
            | DuplexEvent::OutOfBandResponseStarted
    )
}

fn drop_late(event: DuplexEvent) -> Admit {
    match event {
        DuplexEvent::ResponseStarted
        | DuplexEvent::InBandResponseStarted { .. }
        | DuplexEvent::OutOfBandResponseStarted => Admit::Cancel,
        DuplexEvent::ReplyItem { item_id } => Admit::Remove(item_id),
        DuplexEvent::ResponseFinished(usage) => Admit::Over(usage),
        _ => Admit::Nothing,
    }
}

fn finished(event: &DuplexEvent) -> Option<ReplyUsage> {
    match event {
        DuplexEvent::ResponseFinished(usage) => Some(*usage),
        _ => None,
    }
}

fn is_reply(event: &DuplexEvent) -> bool {
    match event {
        DuplexEvent::ResponseStarted
        | DuplexEvent::InBandResponseStarted { .. }
        | DuplexEvent::OutOfBandResponseStarted
        | DuplexEvent::ResponseFinished(_)
        | DuplexEvent::AudioDelta { .. }
        | DuplexEvent::ReplyItem { .. }
        | DuplexEvent::ToolCall(_) => true,
        DuplexEvent::TranscriptDelta { role, .. } | DuplexEvent::TranscriptFinal { role, .. } => {
            role != "user"
        }
        DuplexEvent::BargeIn
        | DuplexEvent::SpeechStopped
        | DuplexEvent::UserTurnCommitted { .. }
        | DuplexEvent::RecoverableError { .. }
        | DuplexEvent::SessionClosed { .. } => false,
    }
}

#[cfg(test)]
mod tests {
    use super::super::duplex::DuplexToolCall;
    use super::*;

    fn audio(byte: u8) -> DuplexEvent {
        DuplexEvent::AudioDelta {
            pcm: vec![byte, byte],
            sample_rate_hz: 24_000,
        }
    }

    fn item(id: &str) -> DuplexEvent {
        DuplexEvent::ReplyItem {
            item_id: id.to_owned(),
        }
    }

    fn done(output_audio: u64) -> DuplexEvent {
        DuplexEvent::ResponseFinished(usage(output_audio))
    }

    fn usage(output_audio: u64) -> ReplyUsage {
        ReplyUsage {
            output_audio,
            ..ReplyUsage::default()
        }
    }

    fn question() -> DuplexEvent {
        DuplexEvent::ToolCall(DuplexToolCall {
            call_id: "call_1".to_owned(),
            name: "ask_chariox_agent".to_owned(),
            arguments_json: "{}".to_owned(),
        })
    }

    #[test]
    fn row1334_a_reply_waits_until_it_is_released_and_then_comes_in_order() {
        let mut held = HeldReply::new(true);
        // The opening line has no caller turn before it.
        assert_eq!(held.admit(audio(1)), Admit::Pass(audio(1)));
        held.caller_stopped();
        for event in [
            DuplexEvent::ResponseStarted,
            item("item_1"),
            audio(2),
            question(),
        ] {
            assert_eq!(held.admit(event), Admit::Nothing);
        }
        // The caller's own words are not held.
        let words = DuplexEvent::TranscriptFinal {
            role: "user".to_owned(),
            text: "Hello.".to_owned(),
            item_id: None,
        };
        assert_eq!(held.admit(words.clone()), Admit::Pass(words));
        assert_eq!(
            held.release(),
            vec![DuplexEvent::ResponseStarted, audio(2), question()]
        );
        // The rest is heard as it comes; the caller now interrupts it, nothing is dropped.
        assert_eq!(held.admit(audio(3)), Admit::Pass(audio(3)));
        assert_eq!(held.caller_started(), None);
        assert_eq!(held.admit(done(5)), Admit::Pass(done(5)));
    }

    #[test]
    fn row1334_a_reply_is_dropped_with_all_its_late_parts_when_the_caller_goes_on() {
        let mut held = HeldReply::new(true);
        held.caller_stopped();
        for event in [DuplexEvent::ResponseStarted, item("item_1"), audio(1)] {
            assert_eq!(held.admit(event), Admit::Nothing);
        }
        assert_eq!(
            held.caller_started(),
            Some(DroppedReply {
                running: true,
                items: vec!["item_1".to_owned()],
                over: Vec::new(),
            })
        );
        // The call's word that the caller had finished comes too late.
        assert_eq!(held.release(), Vec::new());
        assert_eq!(held.admit(audio(1)), Admit::Nothing);
        assert_eq!(
            held.admit(item("item_2")),
            Admit::Remove("item_2".to_owned())
        );
        assert_eq!(held.admit(question()), Admit::Nothing);
        // The caller said only a short word: the old reply's end arrives after their next pause.
        held.caller_stopped();
        assert_eq!(held.admit(audio(1)), Admit::Nothing);
        assert_eq!(held.admit(done(7)), Admit::Over(usage(7)));
        assert_eq!(held.admit(DuplexEvent::ResponseStarted), Admit::Nothing);
        assert_eq!(held.admit(audio(2)), Admit::Nothing);
        assert_eq!(held.release(), vec![DuplexEvent::ResponseStarted, audio(2)]);
    }

    #[test]
    fn row1334_a_reply_that_was_complete_or_had_not_started_is_dropped_too() {
        let mut held = HeldReply::new(true);
        held.caller_stopped();
        for event in [DuplexEvent::ResponseStarted, item("item_1"), done(9)] {
            assert_eq!(held.admit(event), Admit::Nothing);
        }
        assert_eq!(
            held.caller_started(),
            Some(DroppedReply {
                running: false,
                items: vec!["item_1".to_owned()],
                over: vec![usage(9)],
            })
        );
        held.caller_stopped();
        assert_eq!(
            held.caller_started(),
            Some(DroppedReply {
                running: false,
                items: Vec::new(),
                over: Vec::new(),
            })
        );
        assert_eq!(held.admit(DuplexEvent::ResponseStarted), Admit::Cancel);
    }

    #[test]
    fn row1334_nothing_is_held_when_it_is_off() {
        let mut held = HeldReply::new(false);
        held.caller_stopped();
        assert_eq!(
            held.admit(DuplexEvent::ResponseStarted),
            Admit::Pass(DuplexEvent::ResponseStarted)
        );
        assert_eq!(held.caller_started(), None);
    }

    #[test]
    fn discard_drops_early_backchannel_reply_and_reopens_after_completion() {
        let mut held = HeldReply::new(true);
        held.caller_stopped();
        for event in [DuplexEvent::ResponseStarted, item("item_bc1"), audio(1)] {
            assert_eq!(held.admit(event), Admit::Nothing);
        }
        assert_eq!(
            held.discard(),
            Some(DroppedReply {
                running: true,
                items: vec!["item_bc1".to_owned()],
                over: Vec::new(),
            })
        );
        assert_eq!(held.admit(audio(2)), Admit::Nothing);
        assert_eq!(held.admit(done(4)), Admit::Over(usage(4)));
        assert_eq!(
            held.admit(DuplexEvent::ResponseStarted),
            Admit::Pass(DuplexEvent::ResponseStarted)
        );

        held.caller_stopped();
        for event in [DuplexEvent::ResponseStarted, item("item_bc2"), done(6)] {
            assert_eq!(held.admit(event), Admit::Nothing);
        }
        assert_eq!(
            held.discard(),
            Some(DroppedReply {
                running: false,
                items: vec!["item_bc2".to_owned()],
                over: vec![usage(6)],
            })
        );
        assert_eq!(
            held.admit(DuplexEvent::ResponseStarted),
            Admit::Pass(DuplexEvent::ResponseStarted)
        );

        // Case 3: discard when NO early reply ever started (empty waiting queue, e.g. wordless
        // backchannel or active-response refusal) must reopen immediately so later speak_now
        // guidance is never cancelled.
        held.caller_stopped();
        assert_eq!(
            held.discard(),
            Some(DroppedReply {
                running: false,
                items: Vec::new(),
                over: Vec::new(),
            })
        );
        assert_eq!(
            held.admit(DuplexEvent::ResponseStarted),
            Admit::Pass(DuplexEvent::ResponseStarted)
        );

        // Case 4: explicit open_for_guidance() clears a stale State::Dropped before speak_now.
        held.caller_stopped();
        assert_eq!(held.admit(DuplexEvent::ResponseStarted), Admit::Nothing);
        assert!(held.discard().is_some());
        held.open_for_guidance();
        assert_eq!(
            held.admit(DuplexEvent::ResponseStarted),
            Admit::Pass(DuplexEvent::ResponseStarted)
        );
    }
}

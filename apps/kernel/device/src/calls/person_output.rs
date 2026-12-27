// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! What the person hears of the agent on their phone: the agent's voice at the ear or on the loudspeaker, beside the caller
//! (row 1845). It plays like any other program of the phone's sound service, on the output that counts there; where that is
//! during a call says [`super::call_output`].
//! It is the lesser of the call's two outputs: whatever goes wrong here is logged and never reaches the caller.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::alsa_bridge::{AlsaCallAudioSink, AlsaCallConfig, TurnSpawns};
use super::CallAudioSink;
use crate::error::DaemonError;

/// A player that starts again sooner than this did not play: the output rests before the next try.
const RETRY_AFTER: Duration = Duration::from_secs(1);
/// How long closing waits for a player that hangs.
const CLOSE_LIMIT: Duration = Duration::from_secs(2);

trait PersonPlayer: Send + Sync {
    fn write_for_turn(&self, turn: u64, pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError>;
    fn warm_for_turn(&self, turn: u64) -> Result<(), DaemonError>;
    fn finish_turn_playback(&self) -> Result<(), DaemonError>;
    fn reset_finished_playback(&self) -> Result<(), DaemonError>;
    fn stop_playback(&self) -> Result<(), DaemonError>;
    fn turn_spawns(&self) -> TurnSpawns;
}

impl PersonPlayer for AlsaCallAudioSink {
    fn write_for_turn(&self, turn: u64, pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
        self.write_16khz_pcm_for_turn(turn, pcm_16khz_s16le)
    }

    fn warm_for_turn(&self, turn: u64) -> Result<(), DaemonError> {
        self.warm_playback_for_turn(turn)
    }

    fn finish_turn_playback(&self) -> Result<(), DaemonError> {
        CallAudioSink::finish_turn_playback(self)
    }

    fn reset_finished_playback(&self) -> Result<(), DaemonError> {
        CallAudioSink::reset_finished_playback(self)
    }

    fn stop_playback(&self) -> Result<(), DaemonError> {
        CallAudioSink::stop_playback(self)
    }

    fn turn_spawns(&self) -> TurnSpawns {
        AlsaCallAudioSink::turn_spawns(self)
    }
}

struct State {
    ended: bool,
    sink: Option<Arc<dyn PersonPlayer>>,
    turn: u64,
    turn_spawns_seen: u64,
    last_spawn: Option<Instant>,
    rest_until: Option<Instant>,
    failure_logged: bool,
}

/// The person's side of the agent's voice in one call. The bridge that owns the call's sound opens and ends it.
pub struct PersonCallOutput {
    make_player: Box<dyn Fn() -> Arc<dyn PersonPlayer> + Send + Sync>,
    call_id: String,
    state: Mutex<State>,
}

impl PersonCallOutput {
    pub fn new(config: AlsaCallConfig, call_id: &str) -> Self {
        Self::with_factory(
            Box::new(move || Arc::new(AlsaCallAudioSink::new(config.clone()))),
            call_id,
        )
    }

    fn with_factory(
        make_player: Box<dyn Fn() -> Arc<dyn PersonPlayer> + Send + Sync>,
        call_id: &str,
    ) -> Self {
        Self {
            make_player,
            call_id: call_id.to_string(),
            state: Mutex::new(State {
                ended: false,
                sink: None,
                turn: 1,
                turn_spawns_seen: 0,
                last_spawn: None,
                rest_until: None,
                failure_logged: false,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The agent's part or the call is over: nothing plays from now on.
    pub fn end(&self) {
        let sink = {
            let mut state = self.lock();
            state.ended = true;
            state.sink.take()
        };
        let Some(sink) = sink else { return };
        // Dropping the sink ends its player and waits for it. A player that hangs must not hold up the call.
        let (done, closed) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            drop(sink);
            let _ = done.send(());
        });
        if closed.recv_timeout(CLOSE_LIMIT).is_err() {
            self.warn("the agent's sound on the phone did not stop in time", None);
        }
    }

    fn player(&self, state: &mut State) -> Arc<dyn PersonPlayer> {
        Arc::clone(state.sink.get_or_insert_with(|| (self.make_player)()))
    }

    /// The player after words ended: the next words start a new one at once, and that is no failure.
    fn between_words(&self) -> Option<Arc<dyn PersonPlayer>> {
        let mut state = self.lock();
        state.turn += 1;
        state.turn_spawns_seen = 0;
        state.last_spawn = None;
        state.sink.clone()
    }

    fn warn(&self, message: &str, error: Option<&DaemonError>) {
        crate::logging::warn_with_fields(
            "calls.audio",
            message,
            serde_json::json!({ "call_id": self.call_id, "error": error.map(ToString::to_string) }),
        );
    }

    fn rest(&self, state: &mut State, error: Option<&DaemonError>) {
        state.rest_until = Some(Instant::now() + RETRY_AFTER);
        if !state.failure_logged {
            state.failure_logged = true;
            self.warn("the person does not hear the agent on the phone", error);
        }
    }
}

impl CallAudioSink for PersonCallOutput {
    /// Never fails: the caller's side goes on without it.
    fn write_16khz_pcm(&self, pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
        let mut state = self.lock();
        let now = Instant::now();
        if state.ended || state.rest_until.is_some_and(|until| now < until) {
            return Ok(());
        }
        let sink = self.player(&mut state);
        let spawns = sink.turn_spawns();
        // Only starts caused by the current reply count as a restart within that reply; a late
        // async start from an earlier reply must never trigger RETRY_AFTER on the next reply.
        if spawns.turn == state.turn && spawns.count > state.turn_spawns_seen {
            let delta = spawns.count - state.turn_spawns_seen;
            let restarted = delta > 1
                || state
                    .last_spawn
                    .is_some_and(|at| now.duration_since(at) < RETRY_AFTER);
            state.turn_spawns_seen = spawns.count;
            state.last_spawn = Some(now);
            if restarted {
                self.rest(&mut state, None);
                return Ok(());
            }
        }
        if let Err(error) = sink.write_for_turn(state.turn, pcm_16khz_s16le) {
            self.rest(&mut state, Some(&error));
        }
        Ok(())
    }

    fn warm_playback(&self) -> Result<(), DaemonError> {
        let (sink, turn) = {
            let mut state = self.lock();
            if state.ended || state.rest_until.is_some_and(|until| Instant::now() < until) {
                return Ok(());
            }
            (self.player(&mut state), state.turn)
        };
        sink.warm_for_turn(turn)
    }

    fn finish_turn_playback(&self) -> Result<(), DaemonError> {
        self.between_words()
            .map_or(Ok(()), |sink| sink.finish_turn_playback())
    }

    fn reset_finished_playback(&self) -> Result<(), DaemonError> {
        self.between_words()
            .map_or(Ok(()), |sink| sink.reset_finished_playback())
    }

    fn stop_playback(&self) -> Result<(), DaemonError> {
        self.between_words()
            .map_or(Ok(()), |sink| sink.stop_playback())
    }
}

impl Drop for PersonCallOutput {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DelayedSpawnPlayer {
        written: Mutex<Vec<u8>>,
        spawns: Mutex<TurnSpawns>,
    }

    impl DelayedSpawnPlayer {
        fn new() -> Self {
            Self {
                written: Mutex::new(Vec::new()),
                spawns: Mutex::new(TurnSpawns::default()),
            }
        }

        fn record_spawn(&self, turn: u64) {
            let mut spawns = self.spawns.lock().unwrap();
            if spawns.turn == turn {
                spawns.count += 1;
            } else {
                *spawns = TurnSpawns { turn, count: 1 };
            }
        }

        fn written_len(&self) -> usize {
            self.written.lock().unwrap().len()
        }
    }

    impl PersonPlayer for DelayedSpawnPlayer {
        fn write_for_turn(&self, _turn: u64, pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
            self.written
                .lock()
                .unwrap()
                .extend_from_slice(pcm_16khz_s16le);
            Ok(())
        }

        fn warm_for_turn(&self, _turn: u64) -> Result<(), DaemonError> {
            Ok(())
        }

        fn finish_turn_playback(&self) -> Result<(), DaemonError> {
            Ok(())
        }

        fn reset_finished_playback(&self) -> Result<(), DaemonError> {
            Ok(())
        }

        fn stop_playback(&self) -> Result<(), DaemonError> {
            Ok(())
        }

        fn turn_spawns(&self) -> TurnSpawns {
            *self.spawns.lock().unwrap()
        }
    }

    /// Row 2633: a stand-in player whose start count for reply 1 arrives after reply 1 ended must
    /// not make reply 2's normal start look like a crash-restart and silence reply 2 for 1 second.
    #[test]
    fn row_2633_late_spawn_count_from_previous_reply_does_not_drop_next_reply() {
        let player = Arc::new(DelayedSpawnPlayer::new());
        let p = Arc::clone(&player);
        let call_id = "row2633-late-spawn";
        let output = PersonCallOutput::with_factory(Box::new(move || Arc::clone(&p) as _), call_id);
        let logs = crate::logging::capture::start();

        // Reply 1 writes before its async player spawn is observed, then finishes.
        output.write_16khz_pcm(&[1; 640]).unwrap();
        output.write_16khz_pcm(&[1; 640]).unwrap();
        output.finish_turn_playback().unwrap();
        // Reply 1's spawn count arrives late (after finish_turn_playback).
        player.record_spawn(1);

        // Reply 2 writes frame 1, spawns its own player, then writes frame 2 immediately.
        output.write_16khz_pcm(&[2; 640]).unwrap();
        player.record_spawn(2);
        output.write_16khz_pcm(&[3; 640]).unwrap();
        output.finish_turn_playback().unwrap();

        assert_eq!(
            player.written_len(),
            4 * 640,
            "every frame of reply 1 and reply 2 must reach the player"
        );
        assert!(
            logs.records()
                .iter()
                .all(|line| !(line.contains(call_id) && line.contains("the person does not hear"))),
            "normal turn transition must not rest or warn"
        );
    }

    /// Row 2633: a player that really fails and restarts within the same reply must still rest.
    #[test]
    fn row_2633_failing_player_restarting_within_same_reply_still_rests() {
        let player = Arc::new(DelayedSpawnPlayer::new());
        let p = Arc::clone(&player);
        let call_id = "row2633-failing-player";
        let output = PersonCallOutput::with_factory(Box::new(move || Arc::clone(&p) as _), call_id);
        let logs = crate::logging::capture::start();

        output.write_16khz_pcm(&[1; 640]).unwrap();
        player.record_spawn(1);
        output.write_16khz_pcm(&[2; 640]).unwrap();
        // Player exited and restarted a second time inside reply 1 within RETRY_AFTER.
        player.record_spawn(1);
        output.write_16khz_pcm(&[3; 640]).unwrap();
        output.write_16khz_pcm(&[4; 640]).unwrap();

        assert_eq!(
            player.written_len(),
            2 * 640,
            "frames written after a same-reply restart must rest during RETRY_AFTER"
        );
        assert_eq!(
            logs.records()
                .iter()
                .filter(|line| line.contains(call_id) && line.contains("the person does not hear"))
                .count(),
            1,
            "a failing player must still warn once when entering rest"
        );
    }
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! What the person hears of the agent on their phone: the agent's voice at the ear or on the loudspeaker, beside the caller
//! (row 1845). It plays like any other program of the phone's sound service, on the output that counts there; where that is
//! during a call says [`super::call_output`].
//! It is the lesser of the call's two outputs: whatever goes wrong here is logged and never reaches the caller.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::alsa_bridge::{AlsaCallAudioSink, AlsaCallConfig};
use super::CallAudioSink;
use crate::error::DaemonError;

/// A player that starts again sooner than this did not play: the output rests before the next try.
const RETRY_AFTER: Duration = Duration::from_secs(1);
/// How long closing waits for a player that hangs.
const CLOSE_LIMIT: Duration = Duration::from_secs(2);

struct State {
    ended: bool,
    sink: Option<Arc<AlsaCallAudioSink>>,
    spawns: u64,
    last_spawn: Option<Instant>,
    rest_until: Option<Instant>,
    failure_logged: bool,
}

/// The person's side of the agent's voice in one call. The bridge that owns the call's sound opens and ends it.
pub struct PersonCallOutput {
    config: AlsaCallConfig,
    call_id: String,
    state: Mutex<State>,
}

impl PersonCallOutput {
    pub(super) fn new(config: AlsaCallConfig, call_id: &str) -> Self {
        Self {
            config,
            call_id: call_id.to_string(),
            state: Mutex::new(State {
                ended: false,
                sink: None,
                spawns: 0,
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
    pub(super) fn end(&self) {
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

    /// The player, made at its first use. None once the output has ended, and while it rests after a failure.
    fn player(&self, state: &mut State) -> Option<Arc<AlsaCallAudioSink>> {
        let rests = state.rest_until.is_some_and(|until| Instant::now() < until);
        (!state.ended && !rests).then(|| {
            Arc::clone(
                state
                    .sink
                    .get_or_insert_with(|| Arc::new(AlsaCallAudioSink::new(self.config.clone()))),
            )
        })
    }

    /// The player ends here on purpose: the next words start a new one at once, that is no failure.
    fn between_words(&self) -> Option<Arc<AlsaCallAudioSink>> {
        let mut state = self.lock();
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
        let Some(sink) = self.player(&mut state) else {
            return Ok(());
        };
        let spawns = sink.spawn_count();
        if spawns > state.spawns {
            let restarted = state
                .last_spawn
                .is_some_and(|at| now.duration_since(at) < RETRY_AFTER);
            state.spawns = spawns;
            state.last_spawn = Some(now);
            if restarted {
                self.rest(&mut state, None);
                return Ok(());
            }
        }
        if let Err(error) = sink.write_16khz_pcm(pcm_16khz_s16le) {
            self.rest(&mut state, Some(&error));
        }
        Ok(())
    }

    fn warm_playback(&self) -> Result<(), DaemonError> {
        let sink = self.player(&mut self.lock());
        sink.map_or(Ok(()), |sink| sink.warm_playback())
    }

    fn reset_finished_playback(&self) -> Result<(), DaemonError> {
        self.between_words()
            .map_or(Ok(()), |sink| sink.reset_finished_playback())
    }

    fn stop_playback(&self) -> Result<(), DaemonError> {
        self.between_words()
            .map_or(Ok(()), |sink| sink.stop_playback())
    }

    fn finish_turn_playback(&self) -> Result<(), DaemonError> {
        self.between_words()
            .map_or(Ok(()), |sink| sink.finish_turn_playback())
    }
}

impl Drop for PersonCallOutput {
    fn drop(&mut self) {
        self.end();
    }
}

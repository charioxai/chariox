// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! What the person hears of the agent on their phone: the agent's voice on the call's own output, the earpiece or the
//! loudspeaker, beside the caller (row 1845). The sound chip mixes the two there, so it has the volume of the call.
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
    /// Frames play only while this is set: the bridge clears it while the sound moves between ear and loudspeaker.
    open: bool,
    ended: bool,
    sink: Option<Arc<AlsaCallAudioSink>>,
    spawns: u64,
    last_spawn: Option<Instant>,
    rest_until: Option<Instant>,
    failure_logged: bool,
}

/// The person's own output of one call. The bridge that owns the sound card opens and closes it.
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
                open: false,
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

    /// The card's route is set: frames play from now on.
    pub(super) fn resume(&self) {
        let mut state = self.lock();
        state.open = !state.ended;
    }

    /// Stops the sound and lets go of the sound card, before the route changes.
    pub(super) fn hold(&self) {
        self.release(false);
    }

    /// Like [`Self::hold`], for good: the agent's part or the call is over.
    pub(super) fn end(&self) {
        self.release(true);
    }

    fn release(&self, ended: bool) {
        let sink = {
            let mut state = self.lock();
            state.open = false;
            state.ended |= ended;
            state.spawns = 0;
            state.last_spawn = None;
            state.rest_until = None;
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

    fn player(&self, state: &mut State) -> Arc<AlsaCallAudioSink> {
        Arc::clone(
            state
                .sink
                .get_or_insert_with(|| Arc::new(AlsaCallAudioSink::new(self.config.clone()))),
        )
    }

    /// The player after words ended: the next words start a new one at once, and that is no failure.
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
        if !state.open || state.rest_until.is_some_and(|until| now < until) {
            return Ok(());
        }
        let sink = self.player(&mut state);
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
        let sink = {
            let mut state = self.lock();
            if !state.open || state.rest_until.is_some_and(|until| Instant::now() < until) {
                return Ok(());
            }
            self.player(&mut state)
        };
        sink.warm_playback()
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

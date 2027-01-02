// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1409: kernel coordinator for opt-in "Hey phone" on the locked phone.
//!
//! Keeps the microphone completely off until the setting is turned on, the phone is locked,
//! no call is active, the owner's voice print is recorded (even when no PIN is configured),
//! and the local wake-word model is present. Hands verified wake triggers straight into the
//! existing lock-screen dictation and spoken-answer pipeline with zero words lost.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::AsyncRead;

use super::press_to_talk::{listening_result_reason, log_talk_end, FinishableAudio};
use super::KernelRuntimeState;
use crate::calls::caller_voice::CallerVoiceCheck;
use crate::device::{DeviceServices, TalkStopSource};
use crate::local::{LockTalk, LockTalkState};
use crate::voice::press_to_talk::record_pinned;
use crate::voice::wake_word::{
    failed_listen_spoken_for_language, refused_voice_spoken_for_language, wait_for_wake, BoxFuture,
    KwsModelPaths, PreRollAudio, PrefixedVoiceCheck, ProcessKwsWorkerFactory, WakeOutcome,
    WakePauseReason, WakeSourceMonitor, WakeTimings, KWS_ZH_EN_3M_TOTAL_BYTES,
};

/// Re-check interval while paused waiting for voice print / Assistant / wake-word model.
const PAUSE_RECHECK: Duration = Duration::from_secs(2);

struct DeviceWakeSourceMonitor {
    device: Arc<DeviceServices>,
}

impl WakeSourceMonitor for DeviceWakeSourceMonitor {
    fn default_source(&self) -> BoxFuture<'_, Option<String>> {
        let device = Arc::clone(&self.device);
        Box::pin(async move { device.default_input_source_name().await })
    }

    fn source_present<'a>(&'a self, node_name: &'a str) -> BoxFuture<'a, bool> {
        let device = Arc::clone(&self.device);
        let node_name = node_name.to_owned();
        Box::pin(async move { device.input_source_present(&node_name).await == Some(true) })
    }

    fn open_pinned_recorder(
        &self,
        target_node_name: &str,
    ) -> std::io::Result<Box<dyn AsyncRead + Send + Unpin>> {
        let Some((recorder, runtime_dir)) = self.device.sound_tool("pw-record") else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "pw-record is not available",
            ));
        };
        let stream = record_pinned(&recorder, &runtime_dir, target_node_name)?;
        Ok(Box::new(stream))
    }
}

impl KernelRuntimeState {
    /// Background wake-word loop run alongside `listen_to_presses`.
    pub(super) async fn listen_for_hey_phone(&self, mic_owner: &tokio::sync::Mutex<()>) {
        let device = self.device_services_arc();
        let mut hey_phone = device.subscribe_hey_phone_changes();
        let mut locked = device.subscribe_lock_changes();
        let mut presses = device.subscribe_talk_press();
        let mut talk_stops = device.subscribe_talk_stop_event();
        let mut pinned_source: Option<String> = None;

        loop {
            let _ = *hey_phone.borrow_and_update();
            let _ = *locked.borrow_and_update();
            let press_active = presses.borrow_and_update().is_some();

            if !device.hey_phone_while_locked() {
                pinned_source = None;
                device.set_hey_phone_status(None);
                if hey_phone.changed().await.is_err() {
                    return;
                }
                continue;
            }

            let owner = self.kernel_owner_user_id();
            let state_root = self
                .owned
                .config_projection
                .snapshot()
                .private_runtime_state_root();
            let owner_voice = self.owned.calls.owner_voice().cloned();

            // Fetch BOTH models (wake word 5.4 MB + speaker print 28.3 MB) as soon as "Hey phone"
            // is turned on—even while unlocked and even when no voice print exists yet—with live
            // size/progress reporting and clean retry on failure.
            let kws_ready = KwsModelPaths::discover(&state_root);
            let speaker_ready = owner_voice.as_ref().is_none_or(|v| v.model_ready());
            let model_paths = match (kws_ready, speaker_ready) {
                (Some(paths), true) => paths,
                _ if crate::dictation::phone_runtime(&state_root).is_some() => {
                    let total_bytes = KWS_ZH_EN_3M_TOTAL_BYTES
                        + owner_voice
                            .as_ref()
                            .map_or(0, |voice| voice.model_size_bytes());
                    let downloaded = Arc::new(AtomicU64::new(0));
                    let progress_bytes = Arc::clone(&downloaded);
                    let root = state_root.clone();
                    let voice_for_dl = owner_voice.clone();
                    let mut download = tokio::task::spawn_blocking(move || {
                        let paths =
                            KwsModelPaths::install_missing_with_progress(&root, &downloaded)?;
                        if let Some(voice) = voice_for_dl {
                            voice
                                .install_model_with_progress(&downloaded)
                                .map_err(|error| error.to_string())?;
                        }
                        Ok::<KwsModelPaths, String>(paths)
                    });

                    let mut ticker = tokio::time::interval(Duration::from_millis(250));
                    let total_mb = (total_bytes as f64) / 1_000_000.0;
                    let fetched = loop {
                        tokio::select! {
                            biased;
                            changed = hey_phone.changed() => {
                                if changed.is_err() {
                                    return;
                                }
                                if !device.hey_phone_while_locked() {
                                    pinned_source = None;
                                    device.set_hey_phone_status(None);
                                    break None;
                                }
                            }
                            result = &mut download => {
                                break Some(result);
                            }
                            _ = ticker.tick() => {
                                let done = progress_bytes.load(Ordering::Relaxed).min(total_bytes);
                                let done_mb = (done as f64) / 1_000_000.0;
                                let pct = done
                                    .saturating_mul(100)
                                    .checked_div(total_bytes)
                                    .unwrap_or(0)
                                    .min(100);
                                device.set_hey_phone_status(Some(format!(
                                    "Downloading voice models ({done_mb:.1} / {total_mb:.1} MB, {pct}%)"
                                )));
                            }
                        }
                    };

                    match fetched {
                        None => continue,
                        Some(Ok(Ok(paths))) => paths,
                        Some(Ok(Err(error))) => {
                            crate::logging::warn_with_fields(
                                "voice.wake_word",
                                "wake-word or voice-print model download failed",
                                serde_json::json!({ "error": error }),
                            );
                            device.set_hey_phone_status(Some(format!(
                                "Could not download voice models: {error}"
                            )));
                            // Consume any earlier toggle/status activity so we back off a full 60 s
                            // unless the user clicks "Try again" or turns "Hey phone" off.
                            let _ = *hey_phone.borrow_and_update();
                            tokio::select! {
                                changed = hey_phone.changed() => if changed.is_err() { return; },
                                () = tokio::time::sleep(Duration::from_secs(60)) => {}
                            }
                            continue;
                        }
                        Some(Err(_)) => {
                            device.set_hey_phone_status(Some(
                                "Could not download voice models: download interrupted.".to_owned(),
                            ));
                            let _ = *hey_phone.borrow_and_update();
                            tokio::select! {
                                changed = hey_phone.changed() => if changed.is_err() { return; },
                                () = tokio::time::sleep(Duration::from_secs(60)) => {}
                            }
                            continue;
                        }
                    }
                }
                _ => {
                    device.set_hey_phone_status(Some(
                        WakePauseReason::ModelMissing.message().to_owned(),
                    ));
                    tokio::select! {
                        changed = hey_phone.changed() => if changed.is_err() { return; },
                        changed = locked.changed() => if changed.is_err() { return; },
                        () = tokio::time::sleep(PAUSE_RECHECK) => {}
                    }
                    continue;
                }
            };

            if !device.is_locked() || self.owned.calls.call_open() || press_active {
                if !device.is_locked() {
                    device.show_talk(None);
                }
                let has_print = owner_voice
                    .as_ref()
                    .is_some_and(|voice| voice.has_print(&owner));
                let status = if self.owned.calls.call_open() {
                    "Paused during call".to_owned()
                } else if has_print {
                    "Ready".to_owned()
                } else {
                    "Ready — record your voice in Settings → Voice.".to_owned()
                };
                device.set_hey_phone_status(Some(status));
                tokio::select! {
                    changed = hey_phone.changed() => if changed.is_err() { return; },
                    changed = locked.changed() => if changed.is_err() { return; },
                    changed = presses.changed() => if changed.is_err() { return; },
                    () = tokio::time::sleep(PAUSE_RECHECK) => {}
                }
                continue;
            }

            // "Hey phone" ALWAYS checks the owner's voice, even on a phone without a PIN, so
            // nobody else can wake the phone or send audio off-device.
            let Some(voice) = owner_voice
                .as_ref()
                .and_then(|voice| voice.check_for_wake_word(&owner))
            else {
                device.set_hey_phone_status(Some(
                    WakePauseReason::VoiceNotRecorded.message().to_owned(),
                ));
                tokio::select! {
                    changed = hey_phone.changed() => if changed.is_err() { return; },
                    changed = locked.changed() => if changed.is_err() { return; },
                    () = tokio::time::sleep(PAUSE_RECHECK) => {}
                }
                continue;
            };

            if self.talk_sessions.is_none()
                && matches!(
                    self.talk_focus(&owner),
                    super::press_to_talk::TalkFocus::None
                )
            {
                device.set_hey_phone_status(Some(WakePauseReason::NoAgent.message().to_owned()));
                tokio::select! {
                    changed = hey_phone.changed() => if changed.is_err() { return; },
                    changed = locked.changed() => if changed.is_err() { return; },
                    () = tokio::time::sleep(PAUSE_RECHECK) => {}
                }
                continue;
            }

            let monitor = DeviceWakeSourceMonitor {
                device: Arc::clone(&device),
            };
            let worker_factory = ProcessKwsWorkerFactory::new(model_paths);
            let status_device = Arc::clone(&device);
            let lock_device = Arc::clone(&device);

            // Consume any state updates emitted during setup/download before entering wake wait,
            // including talk_stops so any Stop tap during verification is preserved afterward.
            let _ = *hey_phone.borrow_and_update();
            let _ = *locked.borrow_and_update();
            let _ = *presses.borrow_and_update();
            let _ = *talk_stops.borrow_and_update();
            // Never wait on `mic_owner` blindly if the phone unlocks, Hey phone turns off, a call
            // opens, or a double-press arrives while another listener holds the microphone.
            let mic_guard = {
                let wait_off = async {
                    loop {
                        if !device.hey_phone_while_locked() {
                            return true;
                        }
                        if hey_phone.changed().await.is_err() {
                            return false;
                        }
                    }
                };
                tokio::select! {
                    biased;
                    changed = locked.wait_for(|is_locked| !*is_locked) => {
                        if changed.is_err() {
                            return;
                        }
                        continue;
                    }
                    turned_off = wait_off => {
                        if !turned_off {
                            return;
                        }
                        pinned_source = None;
                        continue;
                    }
                    changed = presses.wait_for(|pressed| pressed.is_some()) => {
                        if changed.is_err() {
                            return;
                        }
                        continue;
                    }
                    changed = talk_stops.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        continue;
                    }
                    () = self.call_opens() => continue,
                    guard = mic_owner.lock() => guard,
                }
            };
            if !device.is_locked()
                || !device.hey_phone_while_locked()
                || self.owned.calls.call_open()
                || presses.borrow().is_some()
            {
                drop(mic_guard);
                continue;
            }
            let hey_phone_turned_off = async {
                loop {
                    if !device.hey_phone_while_locked() {
                        return true;
                    }
                    if hey_phone.changed().await.is_err() {
                        return false;
                    }
                }
            };

            let outcome = tokio::select! {
                biased;
                changed = locked.wait_for(|is_locked| !*is_locked) => {
                    if changed.is_err() {
                        return;
                    }
                    WakeOutcome::Stopped
                }
                turned_off = hey_phone_turned_off => {
                    if !turned_off {
                        return;
                    }
                    pinned_source = None;
                    WakeOutcome::Stopped
                }
                changed = presses.wait_for(|pressed| pressed.is_some()) => {
                    if changed.is_err() {
                        return;
                    }
                    WakeOutcome::Stopped
                }
                changed = talk_stops.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    WakeOutcome::Stopped
                }
                () = self.call_opens() => WakeOutcome::Stopped,
                woke = wait_for_wake(
                    &mut pinned_source,
                    &monitor,
                    &worker_factory,
                    voice,
                    WakeTimings::default(),
                    move || lock_device.is_locked(),
                    move |status| status_device.set_hey_phone_status(status),
                ) => woke,
            };

            let WakeOutcome::Woke {
                recorder,
                trigger_pcm,
                pre_roll,
                room_noise_floor_dbfs,
                wake_to_verified_ms: _,
                used_follow_up: _,
            } = outcome
            else {
                drop(mic_guard);
                continue;
            };

            // Do NOT consume `talk_stops` here: a Stop tap that arrived during owner-voice
            // verification or right before recording must cancel the wake instead of being lost.
            match check_post_wake_handoff(
                device.is_locked(),
                device.hey_phone_while_locked(),
                self.owned.calls.call_open(),
                &presses,
                &talk_stops,
            ) {
                PostWakeHandoff::Proceed => {}
                PostWakeHandoff::Stopped => {
                    let _ = *talk_stops.borrow_and_update();
                    device.show_talk(None);
                    drop(recorder);
                    drop(mic_guard);
                    continue;
                }
                PostWakeHandoff::Yield => {
                    drop(recorder);
                    drop(mic_guard);
                    continue;
                }
            }

            // The page can change focus while the wake listener waits.
            let agent = self.talk_focus(&owner);
            let name = self.prepare_talk(&agent);
            // Light the physical panel the same way double press does and show the listening page
            // immediately while staying locked.
            device.wake_talk_screen();
            device.show_talk(Some(LockTalk {
                agent: name.to_owned(),
                ..LockTalk::new(LockTalkState::Listening)
            }));
            let _read_aloud_pause = self.voice_conversations().suspend_read_aloud(&owner);
            let (finish_tx, finish_rx) = tokio::sync::oneshot::channel::<()>();
            let mut finish_tx = Some(finish_tx);
            let mut finished_by_button = false;
            let external_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let listen_started = Instant::now();
            let stream = FinishableAudio::new(PreRollAudio::new(pre_roll, recorder), finish_rx);
            // Re-verify the whole spoken sentence ("Hey phone" + request, up to 5 s) at the
            // stricter MICROPHONE threshold (z >= 3.0) in parallel with STT before sending
            // anything to the agent. Fail closed if the owner voice print disappeared.
            let Some(inner) = owner_voice
                .as_ref()
                .and_then(|v| v.check_for_microphone(&owner))
            else {
                drop(mic_guard);
                continue;
            };
            let sentence_voice =
                Some(Arc::new(PrefixedVoiceCheck::new(trigger_pcm, inner))
                    as Arc<dyn CallerVoiceCheck>);
            let listen = self.listen_hey_phone_on_lock_screen_from(
                name,
                stream,
                sentence_voice,
                room_noise_floor_dbfs,
                Some(Arc::clone(&external_stop)),
            );
            tokio::pin!(listen);
            let talk_result = loop {
                match run_post_wake(
                    &mut listen,
                    self.call_opens(),
                    &mut presses,
                    &mut talk_stops,
                    &mut locked,
                    true,
                    || device.show_talk(None),
                )
                .await
                {
                    PostWakeOutcome::Finished(outcome) => {
                        // Row 3204 Part 1: "Hey phone" reaching its 30 s LONGEST limit drops
                        // silently without sending or speaking aloud (6 s nobody-spoke and
                        // Done/Stop before 30 s keep their normal paths).
                        if outcome.dropped_at_limit {
                            log_talk_end(
                                "listening",
                                "hey_phone",
                                "limit",
                                listen_started.elapsed(),
                            );
                            if presses.borrow().is_none() {
                                device.show_talk(None);
                            }
                            break None;
                        }
                        let heard = outcome.talk;
                        let reason = if finished_by_button {
                            "button"
                        } else {
                            listening_result_reason(heard.state)
                        };
                        log_talk_end("listening", "hey_phone", reason, listen_started.elapsed());
                        break Some(heard);
                    }
                    PostWakeOutcome::ManualPress => {
                        log_talk_end(
                            "listening",
                            "hey_phone",
                            "new_press",
                            listen_started.elapsed(),
                        );
                        break None;
                    }
                    PostWakeOutcome::CallOpened => {
                        log_talk_end("listening", "hey_phone", "call", listen_started.elapsed());
                        device.show_talk(None);
                        break None;
                    }
                    PostWakeOutcome::Stopped(TalkStopSource::Button) if !finished_by_button => {
                        finished_by_button = true;
                        external_stop.store(true, Ordering::Release);
                        if let Some(tx) = finish_tx.take() {
                            let _ = tx.send(());
                        }
                    }
                    PostWakeOutcome::Stopped(TalkStopSource::Button) => {}
                    PostWakeOutcome::Stopped(source) => {
                        log_talk_end(
                            "listening",
                            "hey_phone",
                            source.as_str(),
                            listen_started.elapsed(),
                        );
                        device.show_talk(None);
                        break None;
                    }
                    PostWakeOutcome::Unlocked => {
                        log_talk_end("listening", "hey_phone", "unlock", listen_started.elapsed());
                        device.show_talk(None);
                        break None;
                    }
                    PostWakeOutcome::ChannelClosed => return,
                }
            };
            // Release microphone ownership as soon as dictation ends or is cancelled.
            drop(mic_guard);

            if let Some(heard) = talk_result {
                if presses.borrow().is_some() {
                    continue;
                }
                if heard.state == LockTalkState::Heard {
                    let reading_started = Instant::now();
                    let mut clear_on_unlock = device.subscribe_lock_changes();
                    match run_post_wake(
                        self.answer_spoken(&owner, &agent, heard.words, true),
                        self.call_opens(),
                        &mut presses,
                        &mut talk_stops,
                        &mut clear_on_unlock,
                        false,
                        || device.show_talk(None),
                    )
                    .await
                    {
                        PostWakeOutcome::Finished(()) => {
                            log_talk_end(
                                "reading",
                                "hey_phone",
                                "finished",
                                reading_started.elapsed(),
                            );
                            if !device.is_locked() {
                                device.show_talk(None);
                            }
                        }
                        PostWakeOutcome::Stopped(source) => {
                            log_talk_end(
                                "reading",
                                "hey_phone",
                                source.as_str(),
                                reading_started.elapsed(),
                            );
                            device.show_talk(None);
                        }
                        PostWakeOutcome::CallOpened => {
                            log_talk_end("reading", "hey_phone", "call", reading_started.elapsed());
                            device.show_talk(None);
                        }
                        PostWakeOutcome::ManualPress | PostWakeOutcome::Unlocked => {}
                        PostWakeOutcome::ChannelClosed => return,
                    }
                } else if heard.state == LockTalkState::AnotherVoice {
                    // Whole-sentence check refused the speaker: show and speak strictly inside
                    // `run_post_wake` so Stop, a ring, or a new Talk press cancels immediately
                    // without letting a stale status overwrite the display.
                    let lang = self.owned.voice.owner_language(&owner);
                    let notice = refused_voice_spoken_for_language(&lang);
                    let mut clear_on_unlock = device.subscribe_lock_changes();
                    match run_post_wake(
                        self.speak_locked_status_aloud(
                            &owner,
                            name,
                            &heard.words,
                            LockTalkState::AnotherVoice,
                            notice,
                        ),
                        self.call_opens(),
                        &mut presses,
                        &mut talk_stops,
                        &mut clear_on_unlock,
                        true,
                        || device.show_talk(None),
                    )
                    .await
                    {
                        PostWakeOutcome::Stopped(_)
                        | PostWakeOutcome::Unlocked
                        | PostWakeOutcome::CallOpened => {
                            device.show_talk(None);
                        }
                        PostWakeOutcome::Finished(()) | PostWakeOutcome::ManualPress => {}
                        PostWakeOutcome::ChannelClosed => return,
                    }
                } else if heard.state == LockTalkState::Failed {
                    let lang = self.owned.voice.owner_language(&owner);
                    let notice = failed_listen_spoken_for_language(&lang);
                    let mut clear_on_unlock = device.subscribe_lock_changes();
                    match run_post_wake(
                        self.speak_locked_status_aloud(
                            &owner,
                            name,
                            &heard.words,
                            LockTalkState::Failed,
                            notice,
                        ),
                        self.call_opens(),
                        &mut presses,
                        &mut talk_stops,
                        &mut clear_on_unlock,
                        true,
                        || device.show_talk(None),
                    )
                    .await
                    {
                        PostWakeOutcome::Stopped(_)
                        | PostWakeOutcome::Unlocked
                        | PostWakeOutcome::CallOpened => {
                            device.show_talk(None);
                        }
                        PostWakeOutcome::Finished(()) | PostWakeOutcome::ManualPress => {}
                        PostWakeOutcome::ChannelClosed => return,
                    }
                } else if device.is_locked() {
                    device.show_talk(Some(heard));
                }
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PostWakeHandoff {
    Proceed,
    Stopped,
    Yield,
}

/// Checks whether a Stop tap, unlock, toggle-off, incoming call, or manual Talk press arrived
/// during owner-voice verification or right before post-wake recording begins.
/// Never consumes `talk_stops` when returning `Proceed`, so `run_post_wake` still sees any
/// Stop arriving on the boundary.
fn check_post_wake_handoff(
    locked: bool,
    hey_phone_on: bool,
    call_open: bool,
    presses: &tokio::sync::watch::Receiver<Option<u64>>,
    talk_stops: &tokio::sync::watch::Receiver<(u64, TalkStopSource)>,
) -> PostWakeHandoff {
    if call_open || presses.borrow().is_some() {
        return PostWakeHandoff::Yield;
    }
    if !locked || !hey_phone_on || talk_stops.has_changed().unwrap_or(true) {
        return PostWakeHandoff::Stopped;
    }
    PostWakeHandoff::Proceed
}

#[derive(Debug, PartialEq, Eq)]
enum PostWakeOutcome<T> {
    Finished(T),
    ManualPress,
    Stopped(TalkStopSource),
    Unlocked,
    CallOpened,
    ChannelClosed,
}

/// Races a post-wake step (lock-screen listening, spoken answer, or voice-refusal notice)
/// against incoming calls, a manual Talk press/tap (`presses` becoming `Some`), an explicit
/// Stop (`talk_stops`), and unlock. When `stop_on_unlock` is `false` (answer aloud), unlock
/// invokes `on_unlock` once and lets the spoken answer finish unless interrupted by call,
/// manual Talk press, or Stop.
async fn run_post_wake<T, W, C, U>(
    work: W,
    call_opens: C,
    presses: &mut tokio::sync::watch::Receiver<Option<u64>>,
    talk_stops: &mut tokio::sync::watch::Receiver<(u64, TalkStopSource)>,
    locked: &mut tokio::sync::watch::Receiver<bool>,
    stop_on_unlock: bool,
    mut on_unlock: U,
) -> PostWakeOutcome<T>
where
    W: std::future::Future<Output = T>,
    C: std::future::Future<Output = ()>,
    U: FnMut(),
{
    tokio::pin!(work);
    tokio::pin!(call_opens);
    let mut unlocked_notified = false;
    loop {
        tokio::select! {
            biased;
            () = &mut call_opens => return PostWakeOutcome::CallOpened,
            changed = presses.wait_for(|pressed| pressed.is_some()) => {
                return if changed.is_err() {
                    PostWakeOutcome::ChannelClosed
                } else {
                    PostWakeOutcome::ManualPress
                };
            }
            changed = talk_stops.changed() => {
                return if changed.is_err() {
                    PostWakeOutcome::ChannelClosed
                } else {
                    PostWakeOutcome::Stopped(talk_stops.borrow_and_update().1)
                };
            }
            changed = locked.wait_for(|is_locked| !*is_locked), if !unlocked_notified => {
                if changed.is_err() {
                    return PostWakeOutcome::ChannelClosed;
                }
                if stop_on_unlock {
                    return PostWakeOutcome::Unlocked;
                }
                on_unlock();
                unlocked_notified = true;
            }
            value = &mut work => return PostWakeOutcome::Finished(value),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{run_post_wake, PostWakeOutcome, TalkStopSource};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::sync::watch;

    #[tokio::test]
    async fn row_1409_post_wake_yields_on_manual_talk_press_without_clearing_talk() {
        let (press_tx, mut presses) = watch::channel(None);
        let (_stop_tx, mut stops) = watch::channel((0_u64, TalkStopSource::Button));
        let (_lock_tx, mut locked) = watch::channel(true);
        let cleared = Arc::new(AtomicUsize::new(0));
        let cleared_hook = Arc::clone(&cleared);

        let task = tokio::spawn(async move {
            run_post_wake(
                std::future::pending::<()>(),
                std::future::pending::<()>(),
                &mut presses,
                &mut stops,
                &mut locked,
                true,
                move || {
                    cleared_hook.fetch_add(1, Ordering::SeqCst);
                },
            )
            .await
        });

        tokio::task::yield_now().await;
        press_tx.send_replace(Some(1_234));
        let outcome = task.await.expect("task joins");
        assert_eq!(outcome, PostWakeOutcome::ManualPress);
        assert_eq!(
            cleared.load(Ordering::SeqCst),
            0,
            "manual Talk press must hand off to listen_to_presses without clearing talk UI"
        );
    }

    #[tokio::test]
    async fn row_1409_post_wake_answer_clears_on_unlock_and_yields_on_manual_press() {
        let (press_tx, mut presses) = watch::channel(None);
        let (_stop_tx, mut stops) = watch::channel((0_u64, TalkStopSource::Button));
        let (lock_tx, mut locked) = watch::channel(true);
        let cleared = Arc::new(AtomicUsize::new(0));
        let cleared_hook = Arc::clone(&cleared);

        let task = tokio::spawn(async move {
            run_post_wake(
                std::future::pending::<()>(),
                std::future::pending::<()>(),
                &mut presses,
                &mut stops,
                &mut locked,
                false,
                move || {
                    cleared_hook.fetch_add(1, Ordering::SeqCst);
                },
            )
            .await
        });

        tokio::task::yield_now().await;
        lock_tx.send_replace(false);
        tokio::task::yield_now().await;
        assert_eq!(
            cleared.load(Ordering::SeqCst),
            1,
            "unlock clears lock-screen card once while answer continues aloud"
        );
        press_tx.send_replace(Some(5_678));
        let outcome = task.await.expect("task joins");
        assert_eq!(outcome, PostWakeOutcome::ManualPress);
        assert_eq!(cleared.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn row_2536_stop_between_verification_and_recording_is_not_swallowed() {
        use super::{check_post_wake_handoff, PostWakeHandoff};

        let (_press_tx, mut presses) = watch::channel(None);
        let (stop_tx, mut stops) = watch::channel((0_u64, TalkStopSource::Button));
        let (_lock_tx, mut locked) = watch::channel(true);

        // Snapshot before wait_for_wake begins.
        let _ = *stops.borrow_and_update();

        // User taps Stop while owner-voice verification is running (before recording starts).
        stop_tx.send_modify(|(seq, kind)| {
            *seq += 1;
            *kind = TalkStopSource::Power;
        });

        // Handoff gate sees the pending Stop and aborts before recording starts.
        assert_eq!(
            check_post_wake_handoff(true, true, false, &presses, &stops),
            PostWakeHandoff::Stopped
        );

        // Even if Stop lands right on the boundary as run_post_wake begins (without
        // calling borrow_and_update), run_post_wake immediately returns Stopped and never
        // executes the recording work.
        let recorded = Arc::new(AtomicUsize::new(0));
        let recorded_hook = Arc::clone(&recorded);
        let outcome = run_post_wake(
            async move {
                tokio::task::yield_now().await;
                recorded_hook.fetch_add(1, Ordering::SeqCst);
            },
            std::future::pending::<()>(),
            &mut presses,
            &mut stops,
            &mut locked,
            true,
            || {},
        )
        .await;
        assert_eq!(outcome, PostWakeOutcome::Stopped(TalkStopSource::Power));
        assert_eq!(
            recorded.load(Ordering::SeqCst),
            0,
            "Stop between verification and recording must never be swallowed"
        );
    }

    #[tokio::test]
    async fn row_2536_spoken_failure_notice_cancels_on_stop_call_and_new_talk_without_overwriting_display(
    ) {
        // Case A: Stop cancels spoken failure notice before trailing display update runs.
        {
            let (_press_tx, mut presses) = watch::channel(None);
            let (stop_tx, mut stops) = watch::channel((0_u64, TalkStopSource::Button));
            let (_lock_tx, mut locked) = watch::channel(true);
            let display_overwritten = Arc::new(AtomicUsize::new(0));
            let flag = Arc::clone(&display_overwritten);
            let (speaking_tx, speaking_rx) = tokio::sync::oneshot::channel();
            let task = tokio::spawn(async move {
                run_post_wake(
                    async move {
                        let _ = speaking_tx.send(());
                        std::future::pending::<()>().await;
                        flag.fetch_add(1, Ordering::SeqCst);
                    },
                    std::future::pending::<()>(),
                    &mut presses,
                    &mut stops,
                    &mut locked,
                    true,
                    || {},
                )
                .await
            });
            speaking_rx.await.unwrap();
            stop_tx.send_modify(|(seq, kind)| {
                *seq += 1;
                *kind = TalkStopSource::Button;
            });
            assert_eq!(
                task.await.unwrap(),
                PostWakeOutcome::Stopped(TalkStopSource::Button)
            );
            assert_eq!(display_overwritten.load(Ordering::SeqCst), 0);
        }

        // Case B: Incoming call cancels spoken failure notice immediately.
        {
            let (_press_tx, mut presses) = watch::channel(None);
            let (_stop_tx, mut stops) = watch::channel((0_u64, TalkStopSource::Button));
            let (_lock_tx, mut locked) = watch::channel(true);
            let display_overwritten = Arc::new(AtomicUsize::new(0));
            let flag = Arc::clone(&display_overwritten);
            let (ring_tx, ring_rx) = tokio::sync::oneshot::channel::<()>();
            let (speaking_tx, speaking_rx) = tokio::sync::oneshot::channel();
            let task = tokio::spawn(async move {
                run_post_wake(
                    async move {
                        let _ = speaking_tx.send(());
                        std::future::pending::<()>().await;
                        flag.fetch_add(1, Ordering::SeqCst);
                    },
                    async move {
                        let _ = ring_rx.await;
                    },
                    &mut presses,
                    &mut stops,
                    &mut locked,
                    true,
                    || {},
                )
                .await
            });
            speaking_rx.await.unwrap();
            let _ = ring_tx.send(());
            assert_eq!(task.await.unwrap(), PostWakeOutcome::CallOpened);
            assert_eq!(display_overwritten.load(Ordering::SeqCst), 0);
        }

        // Case C: New Talk press cancels spoken failure notice without overwriting display.
        {
            let (press_tx, mut presses) = watch::channel(None);
            let (_stop_tx, mut stops) = watch::channel((0_u64, TalkStopSource::Button));
            let (_lock_tx, mut locked) = watch::channel(true);
            let display_overwritten = Arc::new(AtomicUsize::new(0));
            let flag = Arc::clone(&display_overwritten);
            let (speaking_tx, speaking_rx) = tokio::sync::oneshot::channel();
            let task = tokio::spawn(async move {
                run_post_wake(
                    async move {
                        let _ = speaking_tx.send(());
                        std::future::pending::<()>().await;
                        flag.fetch_add(1, Ordering::SeqCst);
                    },
                    std::future::pending::<()>(),
                    &mut presses,
                    &mut stops,
                    &mut locked,
                    true,
                    || {},
                )
                .await
            });
            speaking_rx.await.unwrap();
            press_tx.send_replace(Some(9_999));
            assert_eq!(task.await.unwrap(), PostWakeOutcome::ManualPress);
            assert_eq!(display_overwritten.load(Ordering::SeqCst), 0);
        }
    }

    /// Row 3204 Part 1: when `"Hey phone"` hits the 30 s `LONGEST` limit (`dropped_at_limit == true`),
    /// it drops silently without showing `Understanding`/`Heard` or sending to an agent, clears the
    /// lock-screen Listening card, and does not clobber a newer manual Talk press arriving in second 29.
    #[tokio::test(start_paused = true)]
    async fn row_3204_part1_hey_phone_30s_limit_drops_silently_without_touching_new_press() {
        use crate::calls::{CallFuture, CallTranscriber};
        use crate::dictation::streaming::VAD_FRAME_BYTES;
        use crate::local::{DeviceCommand, DevicePin, LockCommand, LockTalk, LockTalkState};
        use crate::voice::press_to_talk::listen_hey_phone;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;
        use tokio::io::AsyncWriteExt as _;

        struct CountingStt(Arc<AtomicUsize>);
        impl CallTranscriber for CountingStt {
            fn early_decode(&self) -> bool {
                true
            }
            fn decodes_slowly(&self) -> bool {
                false
            }
            fn transcribe_16khz_pcm<'a>(&'a self, _sound: &'a [u8]) -> CallFuture<'a, String> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok("background room talk".to_owned()) })
            }
        }

        let dir = crate::test_support::TestTempDir::new("chariox-r3204-p1-limit-drop");
        let device = Arc::new(crate::device::DeviceServices::new(
            crate::device::DeviceEnvironment::without_buses(dir.path()),
        ));
        device
            .handle(DeviceCommand::Lock(LockCommand::SetPin {
                current_pin: None,
                new_pin: DevicePin::new("1234"),
            }))
            .await
            .unwrap();
        device
            .handle(DeviceCommand::Lock(LockCommand::Lock))
            .await
            .unwrap();

        // 1. Continuous room speech hits 30 s LONGEST while locked -> drops silently.
        device.show_talk(Some(LockTalk::new(LockTalkState::Listening)));
        let calls = Arc::new(AtomicUsize::new(0));
        let (mut w, r) = tokio::io::duplex(64 * 1024);
        let writer = tokio::spawn(async move {
            let mut frame = Vec::with_capacity(VAD_FRAME_BYTES);
            for i in 0..(VAD_FRAME_BYTES / 2) {
                let s = ((i as f32 * 0.25).sin() * 6_000.0) as i16;
                frame.extend_from_slice(&s.to_le_bytes());
            }
            for _ in 0..1_800 {
                if w.write_all(&frame).await.is_err() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let outcome = listen_hey_phone(
            r,
            Arc::new(CountingStt(Arc::clone(&calls))),
            None,
            None,
            None,
            None,
            |_| {},
        )
        .await;
        writer.abort();
        assert!(outcome.dropped_at_limit);
        assert_eq!(outcome.talk.state, LockTalkState::NothingHeard);
        assert!(outcome.talk.words.is_empty());

        let (press_tx, presses) = watch::channel(None::<u64>);
        if outcome.dropped_at_limit && presses.borrow().is_none() {
            device.show_talk(None);
        }
        assert!(
            device.talk().is_none(),
            "locked 30 s Limit must clear the Listening card completely"
        );

        // 2. If a newer manual double-press is already active in second 29, the old Hey phone
        // 30 s limit drop must NOT clear the newer press's Listening card.
        press_tx.send_replace(Some(200));
        device.show_talk(Some(LockTalk {
            words: "manual press words".into(),
            ..LockTalk::new(LockTalkState::Listening)
        }));
        if outcome.dropped_at_limit && presses.borrow().is_none() {
            device.show_talk(None);
        }
        assert_eq!(
            device.talk().as_ref().map(|t| t.words.as_str()),
            Some("manual press words"),
            "old Hey phone 30 s limit drop must not clear a newer double-press Talk screen"
        );
    }
}

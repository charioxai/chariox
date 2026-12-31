// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1409: kernel coordinator for opt-in "Hey phone" on the locked phone.
//!
//! Keeps the microphone completely off until the setting is turned on, the phone is locked,
//! no call is active, the owner's voice print is recorded (even when no PIN is configured),
//! and the local wake-word model is present. Hands verified wake triggers straight into the
//! existing lock-screen dictation and spoken-answer pipeline with zero words lost.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use tokio::io::AsyncRead;

use super::press_to_talk::{
    listening_result_reason, log_talk_end, should_ignore_listening_stop, stop_source_to_end_reason,
    FinishableAudio,
};
use super::KernelRuntimeState;
use crate::calls::caller_voice::CallerVoiceCheck;
use crate::device::{DeviceServices, TalkStopSource};
use crate::local::{LockTalk, LockTalkState};
use crate::voice::press_to_talk::{record_pinned, ListenMode};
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
    pub(super) async fn listen_for_hey_phone(
        &self,
        mic_owner: &tokio::sync::Mutex<()>,
        finish_tx: &super::press_to_talk::TalkFinishSender,
    ) {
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
                // Event 980122 (a): "Hey phone" never claims or clears the Talk display here;
                // it only clears a talk that it claimed and showed itself after waking.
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
                    // "Hey phone" has not claimed or shown Talk yet, so never clear display here.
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
            let name = self.prepare_talk(&agent).to_owned();
            // Claim monotonic Talk display ownership ONLY now that "Hey phone" has actually woken
            // and is about to show Listening; any subsequent manual press claims a newer token so
            // this turn can never clear or overwrite a double-press Talk.
            let talk_owner = device.claim_talk_display();
            device.report_kiosk_talk_state_for(talk_owner, true, None);
            // Light the physical panel the same way double press does and show the listening page
            // immediately while staying locked.
            device.wake_talk_screen();
            device.show_talk_for(
                talk_owner,
                Some(LockTalk {
                    agent: name.to_owned(),
                    ..LockTalk::new(LockTalkState::Listening)
                }),
            );
            let _read_aloud_pause = self.voice_conversations().suspend_read_aloud(&owner);
            let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
            let mut stop_tx = Some(stop_tx);
            let mut finished_source: Option<TalkStopSource> = None;
            let external_end_reason = Arc::new(StdMutex::new(None));
            let unlocked_during_listen = Arc::new(AtomicBool::new(false));
            let listen_started = Instant::now();
            let stream = FinishableAudio::new(PreRollAudio::new(pre_roll, recorder), stop_rx);
            // Re-verify the whole spoken sentence ("Hey phone" + request, up to 5 s) at the
            // stricter MICROPHONE threshold (z >= 3.0) in parallel with STT before sending
            // anything to the agent. Fail closed if the owner voice print disappeared.
            let Some(inner) = owner_voice
                .as_ref()
                .and_then(|v| v.check_for_microphone(&owner))
            else {
                device.clear_talk_for(talk_owner);
                device.report_kiosk_talk_state_for(talk_owner, false, None);
                drop(mic_guard);
                continue;
            };
            let sentence_voice =
                Some(Arc::new(PrefixedVoiceCheck::new(trigger_pcm, inner))
                    as Arc<dyn CallerVoiceCheck>);
            let listen = self.listen_on_lock_screen_from(
                &name,
                stream,
                sentence_voice,
                room_noise_floor_dbfs,
                ListenMode::AutoEnd,
                Some(Arc::clone(&external_end_reason)),
                talk_owner,
            );
            tokio::pin!(listen);
            let unlocked_flag = Arc::clone(&unlocked_during_listen);
            let talk_result = loop {
                match run_post_wake(
                    &mut listen,
                    self.call_opens(),
                    &mut presses,
                    &mut talk_stops,
                    &mut locked,
                    false,
                    || {
                        // Row 3150: unlocking while listening keeps the session and words alive.
                        unlocked_flag.store(true, Ordering::SeqCst);
                    },
                )
                .await
                {
                    PostWakeOutcome::Finished(heard) => {
                        let reason = finished_source
                            .map(TalkStopSource::as_str)
                            .unwrap_or_else(|| listening_result_reason(heard.state));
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
                        device.clear_talk_for(talk_owner);
                        device.report_kiosk_talk_state_for(talk_owner, false, None);
                        break None;
                    }
                    PostWakeOutcome::Stopped(
                        source @ (TalkStopSource::Button | TalkStopSource::Power),
                    ) => {
                        if should_ignore_listening_stop(source, listen_started.elapsed()) {
                            continue;
                        }
                        if finished_source.is_none() {
                            finished_source = Some(source);
                            if let Ok(mut slot) = external_end_reason.lock() {
                                *slot = Some(stop_source_to_end_reason(source));
                            }
                            if let Some(tx) = stop_tx.take() {
                                let _ = tx.send(());
                            }
                        }
                    }
                    PostWakeOutcome::Stopped(source) => {
                        log_talk_end(
                            "listening",
                            "hey_phone",
                            source.as_str(),
                            listen_started.elapsed(),
                        );
                        device.clear_talk_for(talk_owner);
                        device.report_kiosk_talk_state_for(talk_owner, false, None);
                        break None;
                    }
                    PostWakeOutcome::Unlocked => {
                        unlocked_during_listen.store(true, Ordering::SeqCst);
                    }
                    PostWakeOutcome::ChannelClosed => {
                        log_talk_end("listening", "hey_phone", "closed", listen_started.elapsed());
                        device.clear_talk_for(talk_owner);
                        device.report_kiosk_talk_state_for(talk_owner, false, None);
                        return;
                    }
                }
            };
            // Release microphone ownership as soon as dictation ends or is cancelled.
            drop(mic_guard);

            if let Some(heard) = talk_result {
                if heard.state == LockTalkState::Heard {
                    let deliver_locked =
                        device.is_locked() && !unlocked_during_listen.load(Ordering::SeqCst);
                    if presses.borrow().is_some() {
                        // cal1 1022357 small #1: words already finished while a manual press
                        // arrived -> enqueue into the shared FIFO queue without drawing or speaking.
                        self.enqueue_background_ready(
                            finish_tx,
                            &owner,
                            agent,
                            &name,
                            heard,
                            deliver_locked,
                        );
                        device.report_kiosk_talk_state_for(talk_owner, false, None);
                        continue;
                    }
                    let reading_started = Instant::now();
                    let mut clear_on_unlock = device.subscribe_lock_changes();
                    let mut answer_relock = device.subscribe_lock_changes();
                    let _ = *answer_relock.borrow_and_update();
                    let answer_or_relock = run_answer_with_relock_guard(
                        self.finish_and_answer_ready(
                            finish_tx,
                            &owner,
                            agent,
                            &name,
                            heard,
                            deliver_locked,
                            talk_owner,
                        ),
                        &mut answer_relock,
                        deliver_locked,
                    );
                    match run_post_wake(
                        answer_or_relock,
                        self.call_opens(),
                        &mut presses,
                        &mut talk_stops,
                        &mut clear_on_unlock,
                        false,
                        || {
                            device.clear_talk_for(talk_owner);
                        },
                    )
                    .await
                    {
                        PostWakeOutcome::Finished(relocked) => {
                            log_talk_end(
                                "reading",
                                "hey_phone",
                                if relocked { "lock" } else { "finished" },
                                reading_started.elapsed(),
                            );
                            // cal1 1022743 #2: if unlocked during listening (`!deliver_locked`) and
                            // re-locked during/after answer, always clear card and stop playback.
                            if relocked || !deliver_locked || !device.is_locked() {
                                device.clear_talk_for(talk_owner);
                            }
                            device.report_kiosk_talk_state_for(talk_owner, false, None);
                        }
                        PostWakeOutcome::Stopped(source) => {
                            log_talk_end(
                                "reading",
                                "hey_phone",
                                source.as_str(),
                                reading_started.elapsed(),
                            );
                            device.clear_talk_for(talk_owner);
                            device.report_kiosk_talk_state_for(talk_owner, false, None);
                        }
                        PostWakeOutcome::CallOpened => {
                            log_talk_end("reading", "hey_phone", "call", reading_started.elapsed());
                            device.clear_talk_for(talk_owner);
                            device.report_kiosk_talk_state_for(talk_owner, false, None);
                        }
                        PostWakeOutcome::ManualPress | PostWakeOutcome::Unlocked => {}
                        PostWakeOutcome::ChannelClosed => {
                            log_talk_end(
                                "reading",
                                "hey_phone",
                                "closed",
                                reading_started.elapsed(),
                            );
                            device.clear_talk_for(talk_owner);
                            device.report_kiosk_talk_state_for(talk_owner, false, None);
                            return;
                        }
                    }
                } else if presses.borrow().is_some() {
                    continue;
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
                            &name,
                            &heard.words,
                            LockTalkState::AnotherVoice,
                            notice,
                            talk_owner,
                        ),
                        self.call_opens(),
                        &mut presses,
                        &mut talk_stops,
                        &mut clear_on_unlock,
                        true,
                        || {
                            device.clear_talk_for(talk_owner);
                        },
                    )
                    .await
                    {
                        PostWakeOutcome::Stopped(_)
                        | PostWakeOutcome::Unlocked
                        | PostWakeOutcome::CallOpened => {
                            device.clear_talk_for(talk_owner);
                        }
                        PostWakeOutcome::Finished(()) | PostWakeOutcome::ManualPress => {}
                        PostWakeOutcome::ChannelClosed => {
                            device.clear_talk_for(talk_owner);
                            device.report_kiosk_talk_state_for(talk_owner, false, None);
                            return;
                        }
                    }
                    device.report_kiosk_talk_state_for(talk_owner, false, None);
                } else if heard.state == LockTalkState::Failed {
                    let lang = self.owned.voice.owner_language(&owner);
                    let notice = failed_listen_spoken_for_language(&lang);
                    let mut clear_on_unlock = device.subscribe_lock_changes();
                    match run_post_wake(
                        self.speak_locked_status_aloud(
                            &owner,
                            &name,
                            &heard.words,
                            LockTalkState::Failed,
                            notice,
                            talk_owner,
                        ),
                        self.call_opens(),
                        &mut presses,
                        &mut talk_stops,
                        &mut clear_on_unlock,
                        true,
                        || {
                            device.clear_talk_for(talk_owner);
                        },
                    )
                    .await
                    {
                        PostWakeOutcome::Stopped(_)
                        | PostWakeOutcome::Unlocked
                        | PostWakeOutcome::CallOpened => {
                            device.clear_talk_for(talk_owner);
                        }
                        PostWakeOutcome::Finished(()) | PostWakeOutcome::ManualPress => {}
                        PostWakeOutcome::ChannelClosed => {
                            device.clear_talk_for(talk_owner);
                            device.report_kiosk_talk_state_for(talk_owner, false, None);
                            return;
                        }
                    }
                    device.report_kiosk_talk_state_for(talk_owner, false, None);
                } else {
                    finish_hey_phone_non_heard(&device, talk_owner, heard);
                }
            }
        }
    }
}

/// Runs a `"Hey phone"` answer future while watching for re-lock when the phone was unlocked
/// during listening (`!deliver_locked`, `cal1` 1022743 #2). Returns `true` if re-lock interrupted
/// and dropped the answer/playback future, `false` if the answer finished normally.
async fn run_answer_with_relock_guard<F>(
    answer: F,
    relock: &mut tokio::sync::watch::Receiver<bool>,
    deliver_locked: bool,
) -> bool
where
    F: std::future::Future<Output = ()>,
{
    tokio::select! {
        biased;
        changed = relock.wait_for(|locked| *locked), if !deliver_locked => {
            changed.is_ok()
        }
        () = answer => false,
    }
}

/// Finishes a `"Hey phone"` non-heard outcome (`NothingHeard` / `NoMicrophone` / `NoSpeechModel`):
/// keeps the status on a locked screen, or clears `Listening` on an unlocked screen (`cal1` #2)
/// so auto-lock and the open UI resume normally.
fn finish_hey_phone_non_heard(
    device: &DeviceServices,
    talk_owner: crate::device::TalkDisplayToken,
    heard: LockTalk,
) {
    if device.is_locked() {
        device.show_talk_for(talk_owner, Some(heard));
    } else {
        device.clear_talk_for(talk_owner);
    }
    device.report_kiosk_talk_state_for(talk_owner, false, None);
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

    /// Event 980122 / 981010: with "Hey phone" ON and the phone OPEN (unlocked), running the real
    /// `listen_for_hey_phone` background loop alongside an active unlocked double-press talk must
    /// NEVER clear `device.talk()` on `presses.changed()` or across 60+ s of `PAUSE_RECHECK` ticks.
    #[tokio::test(start_paused = true)]
    async fn row_3150_hey_phone_loop_never_clears_unlocked_double_press_talk() {
        use crate::config::DaemonConfig;
        use crate::local::{DeviceCommand, LockCommand, LockTalk, LockTalkState};
        use crate::runtime::state::KernelRuntimeState;
        use crate::test_support::TestTempDir;
        use crate::voice::wake_word::KWS_ZH_EN_3M_FILES;
        use crate::DaemonApp;

        let dir = TestTempDir::new("row3150-hey-phone-unlocked-noclear");
        let path = dir.path().to_path_buf();
        let mut config = DaemonConfig::for_tests().with_session_history_root(path.join("history"));
        config.user_config.state.path = Some(path.join("kernel.sqlite").display().to_string());
        config.user_config.history.operational.path =
            Some(path.join("operational.sqlite").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(path.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(path.join("artifact-index.sqlite").display().to_string());
        let state_root = config.private_runtime_state_root();

        // Populate exact sparse KWS + owner-voice files so `listen_for_hey_phone` reaches its
        // unlocked/paused loop instead of parking on `ModelMissing`.
        std::fs::create_dir_all(state_root.join("dictation/sherpa-onnx-2.0.4-cp313")).unwrap();
        let kws_dir = state_root.join("dictation/wake-word");
        std::fs::create_dir_all(&kws_dir).unwrap();
        for file in KWS_ZH_EN_3M_FILES {
            let f = std::fs::File::create(kws_dir.join(file.name)).unwrap();
            f.set_len(file.size_bytes).unwrap();
        }
        crate::calls::owner_voice_fixture::put_model(&state_root);

        let app = DaemonApp::bootstrap(config).unwrap();
        let config_proj = app.config_projection_store();
        let sessions = app.session_state_store();
        let agents = app.agents().clone();
        let attachments = app.attachments().clone();
        let providers = app.providers().clone();
        let tracking = app.provider_process_tracking_store();
        let slices = app.slices();
        let projection = app.session_state_projection_store();
        let runs = app.provider_run_projection_store();
        let history = app.operational_history_store();
        let durable = app.durable_state_store();
        let prompts = app.prompt_state_owner();
        let turns = app.active_turn_store();
        let activity = app.prompt_activity_store();
        let claims = app.prompt_workspace_claim_store();
        let outputs = app.structured_output_record_store();
        let terminal = app.terminal_stream_store();
        let workflow = app.workflow_design_event_store();
        let meta = app.metaagent_event_store();
        let workspace = app.workspace_coordinator();
        let state = Arc::new(KernelRuntimeState::new_with_owned_state(
            Arc::new(tokio::sync::Mutex::new(app)),
            config_proj,
            sessions,
            agents,
            attachments,
            providers,
            tracking,
            slices,
            projection,
            runs,
            history,
            durable,
            prompts,
            turns,
            activity,
            claims,
            outputs,
            terminal,
            workflow,
            meta,
            workspace,
        ));

        let device = state.device_services_arc();
        assert!(!device.is_locked(), "phone starts unlocked");
        assert!(
            crate::voice::wake_word::KwsModelPaths::discover(&state_root).is_some(),
            "test fixture must make KwsModelPaths::discover succeed in {state_root:?}"
        );
        if let Some(ov) = state.owned.calls.owner_voice() {
            let owner = state.kernel_owner_user_id();
            ov.record(
                &owner,
                &crate::calls::owner_voice_fixture::speech(20, false),
            )
            .expect("enroll test owner voice print");
            assert!(ov.model_ready() && ov.has_print(&owner));
        }
        let _ = device
            .handle(DeviceCommand::Lock(LockCommand::SetHeyPhoneWhileLocked {
                on: true,
            }))
            .await
            .expect("enable Hey phone");
        assert!(device.hey_phone_while_locked());

        let mic_owner = Arc::new(tokio::sync::Mutex::new(()));
        let (finish_tx, _finish_rx) = tokio::sync::mpsc::unbounded_channel();
        let loop_state = Arc::clone(&state);
        let loop_mic = Arc::clone(&mic_owner);
        let task = tokio::spawn(async move {
            loop_state.listen_for_hey_phone(&loop_mic, &finish_tx).await;
        });

        // Let the loop reach its unlocked PAUSE_RECHECK wait and prove it actually entered the
        // Ready unlocked loop (NOT ModelMissing / downloading).
        for _ in 0..10 {
            tokio::task::yield_now().await;
            tokio::time::advance(std::time::Duration::from_millis(50)).await;
        }
        let status = match device
            .handle(DeviceCommand::Lock(LockCommand::Status))
            .await
            .expect("lock status")
        {
            crate::local::DeviceResult::Lock { lock } => lock.hey_phone_status,
            other => panic!("unexpected lock status: {other:?}"),
        };
        assert!(
            status.as_deref().is_some_and(|s| s.starts_with("Ready")),
            "listen_for_hey_phone must enter the Ready unlocked branch, got status={status:?}"
        );

        // Simulate an unlocked double press showing `Listening` on screen.
        let shown = LockTalk {
            agent: "Assistant".to_owned(),
            words: "Check my calendar".to_owned(),
            ..LockTalk::new(LockTalkState::Listening)
        };
        device.show_talk(Some(shown.clone()));
        let _ = device
            .handle(DeviceCommand::Lock(LockCommand::Talk { on: true }))
            .await
            .expect("trigger talk press");

        // Advance past presses.changed() AND 30+ PAUSE_RECHECK intervals (62 s): `device.talk()`
        // must stay `Some(Listening)` at every check, NEVER cleared to `None` by `listen_for_hey_phone`.
        for step in 0..31 {
            tokio::time::advance(std::time::Duration::from_secs(2)).await;
            tokio::task::yield_now().await;
            let current = device.talk();
            assert_eq!(
                current.as_ref().map(|t| t.state),
                Some(LockTalkState::Listening),
                "listen_for_hey_phone cleared unlocked double-press talk at step {step} ({} s): {current:?}",
                (step + 1) * 2
            );
        }

        task.abort();
    }

    /// ROW3150_FINISH_SHAPE.md test g (cal1 #2): "Hey phone" wakes while locked, phone is unlocked
    /// during listening, and listening ends with NothingHeard/NoMicrophone/NoSpeechModel -> open
    /// phone must clear `Listening` and allow auto-lock again.
    #[tokio::test]
    async fn r3150_shape_g_hey_phone_unlock_then_silence_clears_listening() {
        use crate::local::{DevicePin, LockTalk, LockTalkState};

        let dir = crate::test_support::TestTempDir::new("chariox-r3150-shape-g");
        let device = Arc::new(crate::device::DeviceServices::new(
            crate::device::DeviceEnvironment::without_buses(dir.path()),
        ));
        device
            .handle(crate::local::DeviceCommand::Lock(
                crate::local::LockCommand::SetPin {
                    current_pin: None,
                    new_pin: DevicePin::new("1234"),
                },
            ))
            .await
            .unwrap();
        device
            .handle(crate::local::DeviceCommand::Lock(
                crate::local::LockCommand::Lock,
            ))
            .await
            .unwrap();
        assert!(device.is_locked());

        let talk_owner = device.claim_talk_display();
        device.show_talk_for(talk_owner, Some(LockTalk::new(LockTalkState::Listening)));
        assert!(device.talk().is_some());

        // User unlocks while "Hey phone" is still listening.
        device
            .handle(crate::local::DeviceCommand::Lock(
                crate::local::LockCommand::Unlock {
                    pin: DevicePin::new("1234"),
                },
            ))
            .await
            .unwrap();
        assert!(!device.is_locked());
        // Simulate Listening continuing on the open screen after unlock, then ending with silence.
        device.show_talk_for(talk_owner, Some(LockTalk::new(LockTalkState::Listening)));
        assert!(device.talk_in_progress());

        for terminal in [
            LockTalkState::NothingHeard,
            LockTalkState::NoMicrophone,
            LockTalkState::NoSpeechModel,
        ] {
            device.show_talk_for(talk_owner, Some(LockTalk::new(LockTalkState::Listening)));
            super::finish_hey_phone_non_heard(&device, talk_owner, LockTalk::new(terminal));
            assert!(
                device.talk().is_none(),
                "unlocked {terminal:?} must clear Listening card"
            );
            assert!(
                !device.talk_in_progress(),
                "unlocked {terminal:?} must clear talk_in_progress so auto-lock works"
            );
        }
    }

    /// cal1 1022743 #2: "Hey phone" wakes locked, phone unlocks while listening
    /// (`deliver_locked = false`), answer begins on open phone, then phone re-locks during answer
    /// -> answer & voice future MUST cancel immediately and clear the card from the locked screen.
    #[tokio::test]
    async fn r3150_cal1_1022743_p2_hey_phone_unlock_then_relock_during_answer_cancels_and_clears() {
        use crate::local::{DeviceCommand, DevicePin, LockCommand, LockTalk, LockTalkState};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;

        struct DropFlag(Arc<AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let dir = crate::test_support::TestTempDir::new("chariox-r3150-hey-phone-relock");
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
        let talk_owner = device.claim_talk_display();
        device.show_talk_for(
            talk_owner,
            Some(LockTalk {
                words: "open hey phone question".into(),
                agent: "Assistant".into(),
                answer: "open answer".into(),
                ..LockTalk::new(LockTalkState::Answering)
            }),
        );

        let (_press_tx, mut presses) = watch::channel(None);
        let (_stop_tx, mut stops) = watch::channel((0_u64, TalkStopSource::Button));
        let mut clear_on_unlock = device.subscribe_lock_changes();
        let mut answer_relock = device.subscribe_lock_changes();
        let _ = *answer_relock.borrow_and_update();

        let playback_dropped = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&playback_dropped);
        let dev_for_task = Arc::clone(&device);
        let task = tokio::spawn(async move {
            let outcome = run_post_wake(
                super::run_answer_with_relock_guard(
                    async move {
                        let _drop_guard = DropFlag(flag);
                        std::future::pending::<()>().await;
                    },
                    &mut answer_relock,
                    false,
                ),
                std::future::pending::<()>(),
                &mut presses,
                &mut stops,
                &mut clear_on_unlock,
                false,
                || {
                    dev_for_task.clear_talk_for(talk_owner);
                },
            )
            .await;
            if let PostWakeOutcome::Finished(relocked) = outcome {
                if relocked || !dev_for_task.is_locked() {
                    dev_for_task.clear_talk_for(talk_owner);
                }
                return relocked;
            }
            false
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        device
            .handle(DeviceCommand::Lock(LockCommand::Lock))
            .await
            .unwrap();
        let relocked = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("re-lock must interrupt Hey phone answer immediately")
            .unwrap();
        assert!(
            relocked,
            "re-lock branch must fire when deliver_locked=false"
        );
        assert!(
            playback_dropped.load(Ordering::SeqCst),
            "answer & voice playback future must be dropped immediately on re-lock"
        );
        assert!(
            device.talk().is_none(),
            "Hey phone answer must NOT remain readable on locked screen after re-lock"
        );
    }
}

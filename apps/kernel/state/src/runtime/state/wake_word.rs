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
    listening_result_reason, log_talk_end, stop_source_to_end_reason, FinishJob, FinishSource,
    FinishableAudio, FinishedTurn, LiveMicHandoff, MicCoordinator, CAPTURE_CLOSE_TIMEOUT,
};
use super::KernelRuntimeState;
use crate::calls::caller_voice::CallerVoiceCheck;
use crate::device::{DeviceServices, TalkKeySignal, TalkStopSource};
use crate::local::{LockTalk, LockTalkState};
use crate::voice::press_to_talk::{record_pinned, ListenEndReason};
use crate::voice::wake_word::{
    failed_listen_spoken_for_language, refused_voice_spoken_for_language,
    wait_for_wake_with_handoff, BoxFuture, KwsModelPaths, PreRollAudio, PrefixedVoiceCheck,
    ProcessKwsWorkerFactory, WakeOutcome, WakePauseReason, WakeSourceMonitor, WakeSourceStatus,
    WakeTimings, KWS_ZH_EN_3M_TOTAL_BYTES,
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

    fn source_status<'a>(&'a self, node_name: &'a str) -> BoxFuture<'a, WakeSourceStatus> {
        let device = Arc::clone(&self.device);
        let node_name = node_name.to_owned();
        Box::pin(async move {
            match device.input_source_status(&node_name).await {
                Some(status) => WakeSourceStatus {
                    present: status.present,
                    is_default: status.is_default,
                },
                None => WakeSourceStatus {
                    present: false,
                    is_default: false,
                },
            }
        })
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
        mic: &MicCoordinator,
        finish_tx: &super::press_to_talk::TalkFinishSender,
    ) {
        let device = self.device_services_arc();
        let mut hey_phone = device.subscribe_hey_phone_changes();
        let mut locked = device.subscribe_lock_changes();
        let mut signal = device.subscribe_talk_signal();
        let mut press_listening = mic.subscribe_press_listening();
        let mut pinned_source: Option<String> = None;

        loop {
            let _ = *hey_phone.borrow_and_update();
            let _ = *locked.borrow_and_update();
            let sig_now = *signal.borrow_and_update();
            let press_active = *press_listening.borrow_and_update()
                || sig_now.pending_press(device.taken_talk_press()).is_some();

            if !device.hey_phone_while_locked() {
                mic.clear_handoff();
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
                if !device.is_locked() || self.owned.calls.call_open() {
                    mic.clear_handoff();
                }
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
                    changed = signal.changed() => if changed.is_err() { return; },
                    changed = press_listening.changed() => if changed.is_err() { return; },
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

            // Snapshot baseline N and E before entering wake wait so any new press or stop arriving
            // during verification is detected cleanly via the single `TalkKeySignal`.
            let _ = *hey_phone.borrow_and_update();
            let _ = *locked.borrow_and_update();
            let base_sig = *signal.borrow_and_update();
            let baseline_press = base_sig.newest_press.unwrap_or(0);
            let baseline_stop = base_sig.ended_up_to;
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
                    changed = signal.wait_for(|s| {
                        s.pending_press(baseline_press).is_some()
                            || s.ended_up_to > baseline_stop
                    }) => {
                        if changed.is_err() {
                            return;
                        }
                        continue;
                    }
                    changed = press_listening.wait_for(|active| *active) => {
                        if changed.is_err() {
                            return;
                        }
                        continue;
                    }
                    () = self.call_opens() => continue,
                    guard = mic.lock() => guard,
                }
            };
            if !device.is_locked()
                || !device.hey_phone_while_locked()
                || self.owned.calls.call_open()
                || *press_listening.borrow_and_update()
                || signal
                    .borrow()
                    .pending_press(device.taken_talk_press())
                    .is_some()
            {
                drop(mic_guard);
                continue;
            }
            // No double-press owns the microphone now; drop any unclaimed handoff before opening a
            // fresh wake-word stream.
            mic.clear_handoff();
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

            let wake_base = *signal.borrow_and_update();
            let wake_base_press = wake_base.newest_press.unwrap_or(0);
            let wake_base_stop = wake_base.ended_up_to;
            let mut handoff_signal = signal.clone();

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
                changed = signal.wait_for(|s| {
                    s.ended_up_to > wake_base_stop && s.pending_press(wake_base_press).is_none()
                }) => {
                    if changed.is_err() {
                        return;
                    }
                    WakeOutcome::Stopped
                }
                () = self.call_opens() => WakeOutcome::Stopped,
                woke = wait_for_wake_with_handoff(
                    &mut pinned_source,
                    &monitor,
                    &worker_factory,
                    voice,
                    WakeTimings::default(),
                    move || lock_device.is_locked(),
                    move |status| status_device.set_hey_phone_status(status),
                    async move {
                        let _ = handoff_signal
                            .wait_for(|s| s.pending_press(wake_base_press).is_some())
                            .await;
                    },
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
                if let WakeOutcome::HandedOff { recorder, pre_roll } = outcome {
                    if device.is_locked()
                        && device.talks_while_locked()
                        && !self.owned.calls.call_open()
                    {
                        if let Some(pressed_ms) = signal.borrow().pending_press(wake_base_press) {
                            mic.store_handoff(LiveMicHandoff {
                                pressed_ms,
                                handed_at: Instant::now(),
                                recorder,
                                pre_roll,
                            });
                        }
                    }
                }
                drop(mic_guard);
                continue;
            };

            // Check whether a Stop, unlock, toggle-off, incoming call, or manual press arrived
            // during owner-voice verification right before post-wake recording begins.
            match check_post_wake_handoff(
                device.is_locked(),
                device.hey_phone_while_locked(),
                self.owned.calls.call_open(),
                &signal,
                wake_base_press,
                wake_base_stop,
            ) {
                PostWakeHandoff::Proceed => {}
                PostWakeHandoff::Stopped | PostWakeHandoff::Yield => {
                    let _ = *signal.borrow_and_update();
                    drop(recorder);
                    drop(mic_guard);
                    continue;
                }
            }

            // The page can change focus while the wake listener waits.
            let agent = self.talk_focus(&owner);
            let name = self.prepare_talk(&agent).to_owned();
            // Allocate a boot-clock start number S for this "Hey phone" turn (`cal1` 1023255):
            // Power/Done/DarkScreen ends it whenever E >= S, and kiosk ignores our late active=false
            // ONLY if S < a newer key talk N (F9), while normal "Hey phone" endings are always heard!
            let wake_start_ms = device.begin_unkeyed_talk_start_ms();
            let post_wake_press_base = signal.borrow_and_update().newest_press.unwrap_or(0);
            let talk_owner = device.claim_talk_display();
            device.report_kiosk_talk_state_for(talk_owner, true, Some(wake_start_ms));
            device.wake_talk_screen();
            device.show_talk_for(
                talk_owner,
                Some(LockTalk {
                    agent: name.to_owned(),
                    auto_ends: true,
                    ..LockTalk::new(LockTalkState::Listening)
                }),
            );
            let _read_aloud_pause = self.voice_conversations().suspend_read_aloud(&owner);
            let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
            let mut stop_tx = Some(stop_tx);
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
                device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
                drop(mic_guard);
                continue;
            };
            let sentence_voice =
                Some(Arc::new(PrefixedVoiceCheck::new(trigger_pcm, inner))
                    as Arc<dyn CallerVoiceCheck>);
            let (capture_outcome, channel_closed) = {
                let capture = self.capture_auto_end_on_lock_screen(
                    &name,
                    stream,
                    sentence_voice,
                    room_noise_floor_dbfs,
                    Some(Arc::clone(&external_end_reason)),
                    talk_owner,
                );
                tokio::pin!(capture);
                let unlocked_flag = Arc::clone(&unlocked_during_listen);
                let close_wake_capture =
                    |reason: ListenEndReason,
                     stop_tx: &mut Option<tokio::sync::oneshot::Sender<()>>| {
                        if let Ok(mut slot) = external_end_reason.lock() {
                            *slot = Some(reason);
                        }
                        if let Some(tx) = stop_tx.take() {
                            let _ = tx.send(());
                        }
                    };
                // Half 1 (LISTENING): drops recorder + `capture` before `mic_guard` is released.
                match run_post_wake(
                    &mut capture,
                    self.call_opens(),
                    &mut signal,
                    post_wake_press_base,
                    wake_start_ms,
                    0,
                    &mut locked,
                    false,
                    || {
                        // Row 3150: unlocking while listening keeps the session and words alive.
                        unlocked_flag.store(true, Ordering::SeqCst);
                    },
                )
                .await
                {
                    PostWakeOutcome::Finished(source) => {
                        let seen_e = signal.borrow_and_update().ended_up_to;
                        (Some((source, None, false, seen_e)), false)
                    }
                    PostWakeOutcome::ManualPress => {
                        // F5 (`cal1` 1023255 Line 3): close recorder cleanly so any spoken words
                        // finish in FIFO order ahead of the new manual press, then release mic.
                        close_wake_capture(ListenEndReason::Power, &mut stop_tx);
                        let source = tokio::time::timeout(CAPTURE_CLOSE_TIMEOUT, &mut capture)
                            .await
                            .ok();
                        log_talk_end(
                            "listening",
                            "hey_phone",
                            "new_press",
                            listen_started.elapsed(),
                        );
                        let seen_e = signal.borrow_and_update().ended_up_to;
                        (source.map(|s| (s, None, true, seen_e)), false)
                    }
                    PostWakeOutcome::Stopped(source_kind) => {
                        let seen_e = signal.borrow_and_update().ended_up_to;
                        close_wake_capture(stop_source_to_end_reason(source_kind), &mut stop_tx);
                        let source = tokio::time::timeout(CAPTURE_CLOSE_TIMEOUT, &mut capture)
                            .await
                            .ok();
                        log_talk_end(
                            "listening",
                            "hey_phone",
                            source_kind.as_str(),
                            listen_started.elapsed(),
                        );
                        (source.map(|s| (s, Some(source_kind), false, seen_e)), false)
                    }
                    PostWakeOutcome::CallOpened => {
                        // orch21 1023263 #2 (Row 3215): incoming call during LISTENING sends nothing.
                        log_talk_end("listening", "hey_phone", "call", listen_started.elapsed());
                        device.clear_talk_for(talk_owner);
                        device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
                        (None, false)
                    }
                    PostWakeOutcome::Unlocked => (None, false),
                    PostWakeOutcome::ChannelClosed => {
                        log_talk_end("listening", "hey_phone", "closed", listen_started.elapsed());
                        device.clear_talk_for(talk_owner);
                        device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
                        (None, true)
                    }
                }
            };
            // Release microphone ownership immediately now that `capture` and its recorder are dropped.
            drop(mic_guard);
            if channel_closed {
                return;
            }

            let Some((source, stopped_kind, replaced_by_press, seen_ended_up_to)) = capture_outcome
            else {
                // cal1 1028655 #2: if capture close timed out (or ended without a FinishSource),
                // release our card and report active:false under `talk_owner` (never touching a
                // newer talk).
                device.clear_talk_for(talk_owner);
                device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
                continue;
            };

            // voiceid 1023161 / orch21 1023263: "Hey phone" reaching its 30 s Limit drops silently
            // without handing off into FINISHING (Power/Stop before 30 s still hands off).
            if let FinishSource::AutoEnd(ref cap) = source {
                if cap.end_reason() == ListenEndReason::Limit {
                    log_talk_end("listening", "hey_phone", "limit", listen_started.elapsed());
                    device.clear_talk_for(talk_owner);
                    device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
                    continue;
                }
                if stopped_kind.is_none() && !replaced_by_press {
                    log_talk_end(
                        "listening",
                        "hey_phone",
                        cap.end_reason().as_str(),
                        listen_started.elapsed(),
                    );
                }
            } else if let FinishSource::Ready(ref t) = source {
                if stopped_kind.is_none() && !replaced_by_press {
                    log_talk_end(
                        "listening",
                        "hey_phone",
                        listening_result_reason(t.state),
                        listen_started.elapsed(),
                    );
                }
            }

            let deliver_locked =
                device.is_locked() && !unlocked_during_listen.load(Ordering::SeqCst);
            if stopped_kind == Some(TalkStopSource::Cancel) {
                drop(source);
                device.clear_talk_for(talk_owner);
                device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
                continue;
            }
            let dark_end = stopped_kind == Some(TalkStopSource::DarkScreen);
            let has_newer_press = replaced_by_press
                || signal
                    .borrow()
                    .pending_press(post_wake_press_base)
                    .is_some();

            // Background handoff if a manual press already took over or screen went dark (F5).
            if has_newer_press || dark_end {
                let should_enqueue = match &source {
                    FinishSource::AutoEnd(cap) => cap.spoke(),
                    FinishSource::Ready(t) => t.state == LockTalkState::Heard,
                    FinishSource::Manual(cap) => cap.spoke(),
                };
                if should_enqueue {
                    self.enqueue_background_source(
                        finish_tx,
                        &owner,
                        agent,
                        &name,
                        source,
                        deliver_locked,
                    );
                }
                if dark_end {
                    device.clear_talk_for(talk_owner);
                }
                device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
                continue;
            }

            // Show Understanding while the shared FIFO finish worker runs STT + voice check (F5).
            if let FinishSource::AutoEnd(ref cap) = source {
                if cap.spoke() && device.is_locked() == deliver_locked {
                    device.show_talk_for(
                        talk_owner,
                        Some(LockTalk {
                            words: cap.shown_words().to_owned(),
                            agent: name.clone(),
                            ..LockTalk::new(LockTalkState::Understanding)
                        }),
                    );
                }
            }
            let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
            let job = FinishJob {
                source,
                owner: owner.clone(),
                focus: agent,
                agent_name: name.clone(),
                started_locked: deliver_locked,
                started_ms: Some(wake_start_ms),
                reply_tx,
                _finishing_guard: device.begin_finishing_talk(),
            };
            if finish_tx.send(job).is_err() {
                device.clear_talk_for(talk_owner);
                device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
                continue;
            }

            // Phase B (PRESENTING): FinishJob is already queued in FIFO order! Wait for finish
            // outcome & present inside `run_post_wake`, so any new press/call/Power/re-lock
            // cancels display & playback immediately without losing spoken words.
            let reading_started = Instant::now();
            let mut clear_on_unlock = device.subscribe_lock_changes();
            let mut answer_relock = device.subscribe_lock_changes();
            let _ = *answer_relock.borrow_and_update();
            let finish_and_present = async {
                let Ok(finished) = reply_rx.await else {
                    return PostWakeFinished::Done;
                };
                match finished {
                    FinishedTurn::NoPrompt(heard) => PostWakeFinished::NoPrompt(heard),
                    other => {
                        let _ = self
                            .present_finished_turn(&owner, other, deliver_locked, talk_owner)
                            .await;
                        PostWakeFinished::Done
                    }
                }
            };
            let guarded_present = run_answer_with_relock_guard(
                finish_and_present,
                &mut answer_relock,
                deliver_locked,
            );
            match run_post_wake(
                guarded_present,
                self.call_opens(),
                &mut signal,
                post_wake_press_base,
                wake_start_ms,
                seen_ended_up_to,
                &mut clear_on_unlock,
                false,
                || {
                    device.clear_talk_for(talk_owner);
                },
            )
            .await
            {
                PostWakeOutcome::Finished(Ok(PostWakeFinished::Done)) => {
                    log_talk_end(
                        "reading",
                        "hey_phone",
                        "finished",
                        reading_started.elapsed(),
                    );
                    if !deliver_locked || !device.is_locked() {
                        device.clear_talk_for(talk_owner);
                    }
                    device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
                }
                PostWakeOutcome::Finished(Err(())) => {
                    // Re-locked during open-ended answer (`!deliver_locked`, cal1 1022743 #2).
                    log_talk_end("reading", "hey_phone", "lock", reading_started.elapsed());
                    device.clear_talk_for(talk_owner);
                    device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
                }
                PostWakeOutcome::Finished(Ok(PostWakeFinished::NoPrompt(heard))) => {
                    if signal
                        .borrow()
                        .pending_press(post_wake_press_base)
                        .is_some()
                    {
                        device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
                        continue;
                    }
                    if heard.state == LockTalkState::AnotherVoice {
                        let lang = self.owned.voice.owner_language(&owner);
                        let notice = refused_voice_spoken_for_language(&lang);
                        let mut status_unlock = device.subscribe_lock_changes();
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
                            &mut signal,
                            post_wake_press_base,
                            wake_start_ms,
                            seen_ended_up_to,
                            &mut status_unlock,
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
                                device.report_kiosk_talk_state_for(
                                    talk_owner,
                                    false,
                                    Some(wake_start_ms),
                                );
                                return;
                            }
                        }
                        device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
                    } else if heard.state == LockTalkState::Failed {
                        let lang = self.owned.voice.owner_language(&owner);
                        let notice = failed_listen_spoken_for_language(&lang);
                        let mut status_unlock = device.subscribe_lock_changes();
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
                            &mut signal,
                            post_wake_press_base,
                            wake_start_ms,
                            seen_ended_up_to,
                            &mut status_unlock,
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
                                device.report_kiosk_talk_state_for(
                                    talk_owner,
                                    false,
                                    Some(wake_start_ms),
                                );
                                return;
                            }
                        }
                        device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
                    } else {
                        finish_hey_phone_non_heard(&device, talk_owner, heard, wake_start_ms);
                    }
                }
                PostWakeOutcome::Stopped(source) => {
                    log_talk_end(
                        "reading",
                        "hey_phone",
                        source.as_str(),
                        reading_started.elapsed(),
                    );
                    device.clear_talk_for(talk_owner);
                    device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
                }
                PostWakeOutcome::CallOpened => {
                    log_talk_end("reading", "hey_phone", "call", reading_started.elapsed());
                    device.clear_talk_for(talk_owner);
                    device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
                }
                PostWakeOutcome::ManualPress => {
                    device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
                }
                PostWakeOutcome::Unlocked => {}
                PostWakeOutcome::ChannelClosed => {
                    log_talk_end("reading", "hey_phone", "closed", reading_started.elapsed());
                    device.clear_talk_for(talk_owner);
                    device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
                    return;
                }
            }
        }
    }
}

enum PostWakeFinished {
    Done,
    NoPrompt(LockTalk),
}

/// Runs a `"Hey phone"` answer future while watching for re-lock when the phone was unlocked
/// during listening (`!deliver_locked`, `cal1` 1022743 #2). Returns `Err(())` if re-lock
/// interrupted and dropped the answer/playback future, `Ok(value)` if it finished normally.
async fn run_answer_with_relock_guard<T, F>(
    answer: F,
    relock: &mut tokio::sync::watch::Receiver<bool>,
    deliver_locked: bool,
) -> Result<T, ()>
where
    F: std::future::Future<Output = T>,
{
    tokio::select! {
        biased;
        _ = relock.wait_for(|locked| *locked), if !deliver_locked => Err(()),
        value = answer => Ok(value),
    }
}

/// Finishes a `"Hey phone"` non-heard outcome (`NothingHeard` / `NoMicrophone` / `NoSpeechModel`):
/// keeps the status on a locked screen, or clears `Listening` on an unlocked screen (`cal1` #2)
/// so auto-lock and the open UI resume normally.
fn finish_hey_phone_non_heard(
    device: &DeviceServices,
    talk_owner: crate::device::TalkDisplayToken,
    heard: LockTalk,
    wake_start_ms: u64,
) {
    if device.is_locked() {
        device.show_talk_for(talk_owner, Some(heard));
    } else {
        device.clear_talk_for(talk_owner);
    }
    device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
}

#[derive(Debug, PartialEq, Eq)]
enum PostWakeHandoff {
    Proceed,
    Stopped,
    Yield,
}

/// Checks whether a Stop tap, unlock, toggle-off, incoming call, or manual Talk press arrived
/// during owner-voice verification or right before post-wake recording begins.
fn check_post_wake_handoff(
    locked: bool,
    hey_phone_on: bool,
    call_open: bool,
    signal: &tokio::sync::watch::Receiver<TalkKeySignal>,
    baseline_press: u64,
    baseline_stop: u64,
) -> PostWakeHandoff {
    let sig = *signal.borrow();
    if call_open || sig.pending_press(baseline_press).is_some() {
        return PostWakeHandoff::Yield;
    }
    if !locked || !hey_phone_on || sig.ended_up_to > baseline_stop {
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
/// against incoming calls, a newer manual Talk press (`N > baseline_press && N > E`), an explicit
/// Stop (`E > seen_ended_up_to && E >= wake_start_ms`), and unlock.
#[allow(clippy::too_many_arguments)]
async fn run_post_wake<T, W, C, U>(
    work: W,
    call_opens: C,
    signal: &mut tokio::sync::watch::Receiver<TalkKeySignal>,
    baseline_press: u64,
    wake_start_ms: u64,
    seen_ended_up_to: u64,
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
        let sig = *signal.borrow_and_update();
        if sig.pending_press(baseline_press).is_some() {
            return PostWakeOutcome::ManualPress;
        }
        if sig.ended_up_to > seen_ended_up_to && sig.ended_talk(wake_start_ms) {
            return PostWakeOutcome::Stopped(sig.end_source);
        }
        tokio::select! {
            biased;
            () = &mut call_opens => return PostWakeOutcome::CallOpened,
            changed = signal.changed() => {
                if changed.is_err() {
                    return PostWakeOutcome::ChannelClosed;
                }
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
    use super::{run_post_wake, PostWakeOutcome, TalkKeySignal, TalkStopSource};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::sync::watch;

    #[tokio::test]
    async fn row_1409_post_wake_yields_on_manual_talk_press_without_clearing_talk() {
        let (sig_tx, mut signal) = watch::channel(TalkKeySignal::default());
        let (_lock_tx, mut locked) = watch::channel(true);
        let cleared = Arc::new(AtomicUsize::new(0));
        let cleared_hook = Arc::clone(&cleared);

        let task = tokio::spawn(async move {
            run_post_wake(
                std::future::pending::<()>(),
                std::future::pending::<()>(),
                &mut signal,
                0,
                100,
                0,
                &mut locked,
                true,
                move || {
                    cleared_hook.fetch_add(1, Ordering::SeqCst);
                },
            )
            .await
        });

        tokio::task::yield_now().await;
        sig_tx.send_modify(|s| s.newest_press = Some(1_234));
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
        let (sig_tx, mut signal) = watch::channel(TalkKeySignal::default());
        let (lock_tx, mut locked) = watch::channel(true);
        let cleared = Arc::new(AtomicUsize::new(0));
        let cleared_hook = Arc::clone(&cleared);

        let task = tokio::spawn(async move {
            run_post_wake(
                std::future::pending::<()>(),
                std::future::pending::<()>(),
                &mut signal,
                0,
                100,
                0,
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
        sig_tx.send_modify(|s| s.newest_press = Some(5_678));
        let outcome = task.await.expect("task joins");
        assert_eq!(outcome, PostWakeOutcome::ManualPress);
        assert_eq!(cleared.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn row_2536_stop_between_verification_and_recording_is_not_swallowed() {
        use super::{check_post_wake_handoff, PostWakeHandoff};

        let (sig_tx, mut signal) = watch::channel(TalkKeySignal::default());
        let (_lock_tx, mut locked) = watch::channel(true);

        // User presses Power while owner-voice verification is running (before recording starts).
        sig_tx.send_modify(|s| {
            s.ended_up_to = 500;
            s.end_source = TalkStopSource::Power;
        });

        // Handoff gate sees the advanced stop watermark and aborts before recording starts.
        assert_eq!(
            check_post_wake_handoff(true, true, false, &signal, 0, 0),
            PostWakeHandoff::Stopped
        );

        // Even if Stop lands right on the boundary as run_post_wake begins (E >= wake_start_ms),
        // run_post_wake immediately returns Stopped and never executes the recording work.
        let recorded = Arc::new(AtomicUsize::new(0));
        let recorded_hook = Arc::clone(&recorded);
        let outcome = run_post_wake(
            async move {
                tokio::task::yield_now().await;
                recorded_hook.fetch_add(1, Ordering::SeqCst);
            },
            std::future::pending::<()>(),
            &mut signal,
            0,
            400,
            0,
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
            let (sig_tx, mut signal) = watch::channel(TalkKeySignal::default());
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
                    &mut signal,
                    0,
                    200,
                    0,
                    &mut locked,
                    true,
                    || {},
                )
                .await
            });
            speaking_rx.await.unwrap();
            sig_tx.send_modify(|s| {
                s.ended_up_to = 250;
                s.end_source = TalkStopSource::Button;
            });
            assert_eq!(
                task.await.unwrap(),
                PostWakeOutcome::Stopped(TalkStopSource::Button)
            );
            assert_eq!(display_overwritten.load(Ordering::SeqCst), 0);
        }

        // Case B: Incoming call cancels spoken failure notice immediately.
        {
            let (_sig_tx, mut signal) = watch::channel(TalkKeySignal::default());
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
                    &mut signal,
                    0,
                    200,
                    0,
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
            let (sig_tx, mut signal) = watch::channel(TalkKeySignal::default());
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
                    &mut signal,
                    0,
                    200,
                    0,
                    &mut locked,
                    true,
                    || {},
                )
                .await
            });
            speaking_rx.await.unwrap();
            sig_tx.send_modify(|s| s.newest_press = Some(9_999));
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

        let mic = Arc::new(crate::runtime::state::press_to_talk::MicCoordinator::new());
        let (finish_tx, _finish_rx) = tokio::sync::mpsc::unbounded_channel();
        let loop_state = Arc::clone(&state);
        let loop_mic = Arc::clone(&mic);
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
            super::finish_hey_phone_non_heard(&device, talk_owner, LockTalk::new(terminal), 500);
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

        let (_sig_tx, mut signal) = watch::channel(TalkKeySignal::default());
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
                &mut signal,
                0,
                500,
                0,
                &mut clear_on_unlock,
                false,
                || {
                    dev_for_task.clear_talk_for(talk_owner);
                },
            )
            .await;
            if let PostWakeOutcome::Finished(res) = outcome {
                let relocked = res.is_err();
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

    /// cal1 1028655 #2 + test (b):
    /// 1) Power stops a `"Hey phone"` listening capture via real `DeviceServices` `TalkKeySignal`
    ///    (`E >= S` with `S = begin_unkeyed_talk_start_ms()`), closing `FinishableAudio` cleanly
    ///    with `ListenEndReason::Power` (never `Limit`) so spoken words are preserved.
    /// 2) If capture close times out (`capture_outcome == None`), cleanup under `talk_owner`
    ///    clears `device.talk()`, `device.talk_in_progress()`, and writes `active: false` with
    ///    `started_ms = S` in `chariox-kiosk-talk-state` without touching a newer talk owner.
    #[tokio::test]
    async fn cal1_1028655_power_ends_hey_phone_while_listening_and_close_timeout_clears_state() {
        use crate::calls::{CallFuture, CallTranscriber};
        use crate::device::{DeviceEnvironment, DeviceServices};
        use crate::local::{LockTalk, LockTalkState};
        use crate::runtime::state::press_to_talk::FinishableAudio;
        use crate::voice::press_to_talk::{capture_auto_end, finish_auto_end, ListenEndReason};
        use std::sync::atomic::AtomicBool;
        use std::time::Duration;
        use tokio::io::AsyncWriteExt as _;

        struct ConstantStt;
        impl CallTranscriber for ConstantStt {
            fn early_decode(&self) -> bool {
                false
            }
            fn decodes_slowly(&self) -> bool {
                false
            }
            fn transcribe_16khz_pcm<'a>(&'a self, _sound: &'a [u8]) -> CallFuture<'a, String> {
                Box::pin(async { Ok("turn on the porch light".to_owned()) })
            }
        }

        let dir = crate::test_support::TestTempDir::new("chariox-cal1-1028655-hey-phone-power");
        let talk_state_file = dir.path().join("chariox-kiosk-talk-state");
        let mut env = DeviceEnvironment::without_buses(dir.path());
        env.runtime_dir = Some(dir.path().to_path_buf());
        let device = Arc::new(DeviceServices::new(env));

        // Simulate an older key talk N0=1000 so Hey phone S > N0 comes from the same boot clock.
        let wake_start_ms = device.begin_unkeyed_talk_start_ms().max(1_001);
        let talk_owner = device.claim_talk_display();
        device.show_talk_for(talk_owner, Some(LockTalk::new(LockTalkState::Listening)));
        device.report_kiosk_talk_state_for(talk_owner, true, Some(wake_start_ms));

        let mut signal = device.subscribe_talk_signal();
        let post_wake_press_base = device.taken_talk_press();
        let mut locked = device.subscribe_lock_changes();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let mut stop_tx = Some(stop_tx);
        let external_reason: Arc<std::sync::Mutex<Option<ListenEndReason>>> =
            Arc::new(std::sync::Mutex::new(None));

        // 20 ms of loud speech tone (-18 dBFS) streamed continuously until Power closes the stream.
        let mut chunk = Vec::with_capacity(640);
        for i in 0..320usize {
            let v = ((i as f32 * 0.25).sin() * 6000.0) as i16;
            chunk.extend_from_slice(&v.to_le_bytes());
        }
        let (mut writer, reader) = tokio::io::duplex(64 * 1024);
        let feeder = tokio::spawn(async move {
            loop {
                if writer.write_all(&chunk).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let stream = FinishableAudio::new(reader, stop_rx);
        let stt: Arc<dyn CallTranscriber> = Arc::new(ConstantStt);
        let cap_fut = capture_auto_end(
            stream,
            stt,
            None,
            None,
            None,
            Some(Arc::clone(&external_reason)),
            |_| {},
        );
        tokio::pin!(cap_fut);

        // Press Power 120 ms into Hey phone listening via real `DeviceServices::stop_talk_from_power`.
        let dev_stopper = Arc::clone(&device);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            dev_stopper.stop_talk_from_power();
        });

        let outcome = run_post_wake(
            &mut cap_fut,
            std::future::pending::<()>(),
            &mut signal,
            post_wake_press_base,
            wake_start_ms,
            0,
            &mut locked,
            false,
            || {},
        )
        .await;
        assert!(
            matches!(outcome, PostWakeOutcome::Stopped(TalkStopSource::Power)),
            "Power must stop Hey phone via E >= S"
        );
        *external_reason.lock().unwrap() = Some(ListenEndReason::Power);
        if let Some(tx) = stop_tx.take() {
            let _ = tx.send(());
        }
        let captured = tokio::time::timeout(Duration::from_secs(2), &mut cap_fut)
            .await
            .expect("closing FinishableAudio must return CapturedAutoEnd promptly");
        feeder.abort();
        assert_eq!(
            captured.end_reason(),
            ListenEndReason::Power,
            "Power stop must record ListenEndReason::Power (not Limit)"
        );
        let finished = finish_auto_end(captured, Duration::from_secs(5), |_| {}).await;
        assert_eq!(finished.state, LockTalkState::Heard);
        assert_eq!(finished.words, "turn on the porch light");

        // 2. Close-timeout fallback (`cal1` 1028655 #2): clear_talk_for + report active:false
        //    clears card, clears talk_in_progress, and writes active:false with S = wake_start_ms.
        let saw_clear = Arc::new(AtomicBool::new(false));
        device.clear_talk_for(talk_owner);
        device.report_kiosk_talk_state_for(talk_owner, false, Some(wake_start_ms));
        saw_clear.store(device.talk().is_none(), Ordering::SeqCst);
        assert!(saw_clear.load(Ordering::SeqCst));
        assert!(!device.talk_in_progress());
        let raw = std::fs::read_to_string(&talk_state_file).expect("talk state file written");
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed.get("active"), Some(&serde_json::Value::Bool(false)));
        assert_eq!(
            parsed.get("talk_pressed_ms"),
            Some(&serde_json::Value::from(wake_start_ms))
        );

        // And if a newer talk already claimed ownership, stale `talk_owner` cleanup is a no-op!
        let newer = device.claim_talk_display();
        device.show_talk_for(newer, Some(LockTalk::new(LockTalkState::Listening)));
        device.clear_talk_for(talk_owner);
        assert_eq!(
            device.talk().map(|t| t.state),
            Some(LockTalkState::Listening),
            "stale Hey phone cleanup must never clear a newer talk"
        );
    }
}

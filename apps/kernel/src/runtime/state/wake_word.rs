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
use crate::device::{DeviceServices, TalkStopSource};
use crate::local::{LockTalk, LockTalkState};
use crate::voice::press_to_talk::record_pinned;
use crate::voice::wake_word::{
    wait_for_wake, BoxFuture, KwsModelPaths, PreRollAudio, ProcessKwsWorkerFactory, WakeOutcome,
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
                                let pct = if total_bytes > 0 {
                                    ((done.saturating_mul(100)) / total_bytes).min(100)
                                } else {
                                    0
                                };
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

            let Some(agent) = self.talk_agent(&owner) else {
                device.set_hey_phone_status(Some(WakePauseReason::NoAgent.message().to_owned()));
                tokio::select! {
                    changed = hey_phone.changed() => if changed.is_err() { return; },
                    changed = locked.changed() => if changed.is_err() { return; },
                    () = tokio::time::sleep(PAUSE_RECHECK) => {}
                }
                continue;
            };

            let monitor = DeviceWakeSourceMonitor {
                device: Arc::clone(&device),
            };
            let worker_factory = ProcessKwsWorkerFactory::new(model_paths);
            let status_device = Arc::clone(&device);

            // Consume any state updates emitted during setup/download before entering wake wait.
            let _ = *hey_phone.borrow_and_update();
            let _ = *locked.borrow_and_update();
            let _ = *presses.borrow_and_update();
            let _ = *talk_stops.borrow_and_update();

            // Acquire single microphone ownership before opening pw-record, yielding cleanly if
            // lock/toggle/press/call changes while a previous press turn is releasing the mic.
            let mic_guard = {
                let hey_phone_off_wait = async {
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
                    turned_off = hey_phone_off_wait => {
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
                    () = self.call_opens() => continue,
                    guard = mic_owner.lock() => guard,
                }
            };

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
                    device.show_talk(None);
                    WakeOutcome::Stopped
                }
                () = self.call_opens() => WakeOutcome::Stopped,
                woke = wait_for_wake(
                    &mut pinned_source,
                    &monitor,
                    &worker_factory,
                    voice,
                    WakeTimings::default(),
                    move |status| status_device.set_hey_phone_status(status),
                ) => woke,
            };

            let WakeOutcome::Woke {
                recorder,
                pre_roll,
                room_noise_floor_dbfs,
                wake_to_verified_ms,
                used_follow_up,
            } = outcome
            else {
                drop(mic_guard);
                continue;
            };

            if !device.is_locked()
                || !device.hey_phone_while_locked()
                || self.owned.calls.call_open()
                || presses.borrow_and_update().is_some()
            {
                drop(recorder);
                drop(mic_guard);
                continue;
            }

            crate::logging::info_with_fields(
                "voice.wake_word",
                "owner voice verified after wake word",
                serde_json::json!({
                    "wake_to_verified_ms": wake_to_verified_ms,
                    "used_follow_up": used_follow_up,
                }),
            );
            // Light the physical panel the same way double press does and show the listening page
            // immediately while staying locked.
            crate::calls::kiosk_screen::tell(&crate::calls::kiosk_screen::KioskWord::WakeTalk);
            device.show_talk(Some(LockTalk {
                agent: agent.name.clone(),
                ..LockTalk::new(LockTalkState::Listening)
            }));

            self.spawn_assistant_provider_prewarm(&agent.session_id, &agent.agent_id);
            let _ = *talk_stops.borrow_and_update();
            let _read_aloud_pause = self.voice_conversations().suspend_read_aloud(&owner);
            let listen_started = Instant::now();
            let (finish_tx, finish_rx) = tokio::sync::oneshot::channel::<()>();
            let mut finish_tx = Some(finish_tx);
            let mut finished_by_button = false;
            let stream = FinishableAudio::new(PreRollAudio::new(pre_roll, recorder), finish_rx);
            // Owner voice already passed in memory before opening dictation.
            let listen =
                self.listen_on_lock_screen_from(&agent.name, stream, None, room_noise_floor_dbfs);
            tokio::pin!(listen);
            let talk_result = loop {
                let hey_phone_turned_off_dict = async {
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
                    () = self.call_opens() => {
                        log_talk_end("listening", "hey_phone", "call", listen_started.elapsed());
                        device.show_talk(None);
                        break None;
                    }
                    changed = presses.wait_for(|pressed| pressed.is_some()) => {
                        if changed.is_err() {
                            return;
                        }
                        log_talk_end("listening", "hey_phone", "new_press", listen_started.elapsed());
                        device.show_talk(None);
                        break None;
                    }
                    turned_off = hey_phone_turned_off_dict => {
                        if !turned_off {
                            return;
                        }
                        log_talk_end("listening", "hey_phone", "switch_off", listen_started.elapsed());
                        pinned_source = None;
                        device.show_talk(None);
                        break None;
                    }
                    changed = talk_stops.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        let source = talk_stops.borrow_and_update().1;
                        let can_finish = source == TalkStopSource::Button
                            && finish_tx.is_some()
                            && device.talk().is_none_or(|t| t.state == LockTalkState::Listening);
                        if can_finish {
                            finished_by_button = true;
                            if let Some(tx) = finish_tx.take() {
                                let _ = tx.send(());
                            }
                            log_talk_end("listening", "hey_phone", "button", listen_started.elapsed());
                            continue;
                        }
                        log_talk_end("listening", "hey_phone", source.as_str(), listen_started.elapsed());
                        device.show_talk(None);
                        break None;
                    }
                    changed = locked.wait_for(|is_locked| !*is_locked) => {
                        if changed.is_err() {
                            return;
                        }
                        log_talk_end("listening", "hey_phone", "unlock", listen_started.elapsed());
                        device.show_talk(None);
                        break None;
                    }
                    heard = &mut listen => break Some(heard),
                }
            };
            // Release microphone ownership as soon as dictation ends or is cancelled.
            drop(mic_guard);

            if let Some((heard, stt_offline)) = talk_result {
                if !finished_by_button {
                    log_talk_end(
                        "listening",
                        "hey_phone",
                        listening_result_reason(heard.state),
                        listen_started.elapsed(),
                    );
                }
                if finished_by_button
                    && matches!(
                        heard.state,
                        LockTalkState::NoMicrophone | LockTalkState::NothingHeard
                    )
                {
                    device.show_talk(None);
                } else if heard.state == LockTalkState::Heard {
                    let reading_started = Instant::now();
                    let answer = self.answer_aloud(&owner, &agent, heard.words, stt_offline);
                    tokio::pin!(answer);
                    let mut clear_on_unlock = device.subscribe_lock_changes();
                    let mut cleared = false;
                    loop {
                        let hey_phone_turned_off_ans = async {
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
                            () = self.call_opens() => {
                                log_talk_end("reading", "hey_phone", "call", reading_started.elapsed());
                                device.show_talk(None);
                                break;
                            }
                            changed = presses.wait_for(|pressed| pressed.is_some()) => {
                                if changed.is_err() {
                                    return;
                                }
                                log_talk_end("reading", "hey_phone", "new_press", reading_started.elapsed());
                                break;
                            }
                            turned_off = hey_phone_turned_off_ans => {
                                if !turned_off {
                                    return;
                                }
                                log_talk_end("reading", "hey_phone", "switch_off", reading_started.elapsed());
                                pinned_source = None;
                                device.show_talk(None);
                                break;
                            }
                            changed = talk_stops.changed() => {
                                if changed.is_err() {
                                    return;
                                }
                                let source = talk_stops.borrow_and_update().1;
                                log_talk_end("reading", "hey_phone", source.as_str(), reading_started.elapsed());
                                device.show_talk(None);
                                break;
                            }
                            changed = clear_on_unlock.wait_for(|is_locked| !*is_locked), if !cleared => {
                                if changed.is_err() {
                                    return;
                                }
                                device.show_talk(None);
                                cleared = true;
                            }
                            () = &mut answer => {
                                log_talk_end("reading", "hey_phone", "finished", reading_started.elapsed());
                                if !device.is_locked() {
                                    device.show_talk(None);
                                }
                                break;
                            }
                        }
                    }
                } else if heard.state == LockTalkState::Failed && stt_offline {
                    let reading_started = Instant::now();
                    let lang = self.owned.voice.local_voice_language(&owner);
                    let fallback = crate::voice::press_to_talk::offline_spoken_reply(&lang);
                    let speak = self.speak_locked_line(
                        &owner,
                        &agent,
                        &heard.words,
                        LockTalkState::Failed,
                        fallback,
                    );
                    tokio::select! {
                        changed = talk_stops.changed() => {
                            if changed.is_ok() {
                                let source = talk_stops.borrow_and_update().1;
                                log_talk_end("reading", "hey_phone", source.as_str(), reading_started.elapsed());
                            }
                            device.show_talk(None);
                        }
                        () = speak => {
                            log_talk_end("reading", "hey_phone", "finished", reading_started.elapsed());
                        }
                    }
                } else if device.is_locked() {
                    device.show_talk(Some(heard));
                }
            }
        }
    }
}

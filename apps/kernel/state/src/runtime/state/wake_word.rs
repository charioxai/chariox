// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1409: kernel coordinator for opt-in "Hey phone" on the locked phone.
//!
//! Keeps the microphone completely off until the setting is turned on, the phone is locked,
//! no call is active, the owner's voice print is recorded (even when no PIN is configured),
//! and the local wake-word model is present. Hands verified wake triggers straight into the
//! existing lock-screen dictation and spoken-answer pipeline with zero words lost.

use std::sync::Arc;
use std::time::Duration;

use tokio::io::AsyncRead;

use super::KernelRuntimeState;
use crate::device::DeviceServices;
use crate::local::LockTalkState;
use crate::voice::press_to_talk::record_pinned;
use crate::voice::wake_word::{
    wait_for_wake, BoxFuture, KwsModelPaths, PreRollAudio, ProcessKwsWorkerFactory, WakeOutcome,
    WakePauseReason, WakeSourceMonitor, WakeTimings,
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
    pub(super) async fn listen_for_hey_phone(&self) {
        let device = self.device_services_arc();
        let mut policy = device.subscribe_lock_policy_changes();
        let mut locked = device.subscribe_lock_changes();
        let mut presses = device.subscribe_talk_press();
        let mut talk_stops = device.subscribe_talk_stop();
        let mut pinned_source: Option<String> = None;

        loop {
            let _ = *policy.borrow_and_update();
            let _ = *locked.borrow_and_update();
            let press_active = presses.borrow_and_update().is_some();

            if !device.hey_phone_while_locked() {
                pinned_source = None;
                device.set_hey_phone_status(None);
                if policy.changed().await.is_err() {
                    return;
                }
                continue;
            }

            if !device.is_locked() || self.owned.calls.call_open() || press_active {
                device.set_hey_phone_status(None);
                tokio::select! {
                    changed = policy.changed() => if changed.is_err() { return; },
                    changed = locked.changed() => if changed.is_err() { return; },
                    changed = presses.changed() => if changed.is_err() { return; },
                    () = tokio::time::sleep(PAUSE_RECHECK) => {}
                }
                continue;
            }

            let owner = self.kernel_owner_user_id();
            // "Hey phone" ALWAYS checks the owner's voice, even on a phone without a PIN, so
            // nobody else can wake the phone or send audio off-device.
            let Some(voice) = self
                .owned
                .calls
                .owner_voice()
                .and_then(|voice| voice.check_for_wake_word(&owner))
            else {
                device.set_hey_phone_status(Some(
                    WakePauseReason::VoiceNotRecorded.message().to_owned(),
                ));
                tokio::select! {
                    changed = policy.changed() => if changed.is_err() { return; },
                    changed = locked.changed() => if changed.is_err() { return; },
                    () = tokio::time::sleep(PAUSE_RECHECK) => {}
                }
                continue;
            };

            let Some(agent) = self.talk_agent(&owner) else {
                device.set_hey_phone_status(Some(WakePauseReason::NoAgent.message().to_owned()));
                tokio::select! {
                    changed = policy.changed() => if changed.is_err() { return; },
                    changed = locked.changed() => if changed.is_err() { return; },
                    () = tokio::time::sleep(PAUSE_RECHECK) => {}
                }
                continue;
            };

            let state_root = self
                .owned
                .config_projection
                .snapshot()
                .private_runtime_state_root();
            let model_paths = match KwsModelPaths::discover(&state_root) {
                Some(paths) => paths,
                None if crate::dictation::phone_runtime(&state_root).is_some() => {
                    device.set_hey_phone_status(Some(
                        WakePauseReason::ModelDownloading.message().to_owned(),
                    ));
                    let root = state_root.clone();
                    let fetched =
                        tokio::task::spawn_blocking(move || KwsModelPaths::install_missing(&root))
                            .await;
                    match fetched {
                        Ok(Ok(paths)) => paths,
                        Ok(Err(error)) => {
                            crate::logging::warn_with_fields(
                                "voice.wake_word",
                                "wake-word model download failed",
                                serde_json::json!({ "error": error }),
                            );
                            device.set_hey_phone_status(Some(
                                WakePauseReason::ModelMissing.message().to_owned(),
                            ));
                            tokio::select! {
                                changed = policy.changed() => if changed.is_err() { return; },
                                changed = locked.changed() => if changed.is_err() { return; },
                                () = tokio::time::sleep(Duration::from_secs(30)) => {}
                            }
                            continue;
                        }
                        Err(_) => {
                            device.set_hey_phone_status(Some(
                                WakePauseReason::ModelMissing.message().to_owned(),
                            ));
                            tokio::select! {
                                changed = policy.changed() => if changed.is_err() { return; },
                                changed = locked.changed() => if changed.is_err() { return; },
                                () = tokio::time::sleep(Duration::from_secs(30)) => {}
                            }
                            continue;
                        }
                    }
                }
                None => {
                    device.set_hey_phone_status(Some(
                        WakePauseReason::ModelMissing.message().to_owned(),
                    ));
                    tokio::select! {
                        changed = policy.changed() => if changed.is_err() { return; },
                        changed = locked.changed() => if changed.is_err() { return; },
                        () = tokio::time::sleep(PAUSE_RECHECK) => {}
                    }
                    continue;
                }
            };

            let monitor = DeviceWakeSourceMonitor {
                device: Arc::clone(&device),
            };
            let worker_factory = ProcessKwsWorkerFactory::new(model_paths);
            let status_device = Arc::clone(&device);

            let outcome = tokio::select! {
                biased;
                changed = locked.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    WakeOutcome::Stopped
                }
                changed = policy.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    if !device.hey_phone_while_locked() {
                        pinned_source = None;
                    }
                    WakeOutcome::Stopped
                }
                changed = presses.changed() => {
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
                    move |status| status_device.set_hey_phone_status(status),
                ) => woke,
            };

            let WakeOutcome::Woke {
                recorder,
                pre_roll,
                wake_to_verified_ms,
                used_follow_up,
            } = outcome
            else {
                continue;
            };

            crate::logging::info_with_fields(
                "voice.wake_word",
                "owner voice verified after wake word",
                serde_json::json!({
                    "wake_to_verified_ms": wake_to_verified_ms,
                    "used_follow_up": used_follow_up,
                }),
            );

            self.spawn_assistant_provider_prewarm(&agent.session_id, &agent.agent_id);
            let _ = *talk_stops.borrow_and_update();
            let stream = PreRollAudio::new(pre_roll, recorder);
            let talk_result = tokio::select! {
                biased;
                () = self.call_opens() => None,
                changed = talk_stops.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    device.show_talk(None);
                    None
                }
                changed = locked.wait_for(|is_locked| !*is_locked) => {
                    if changed.is_err() {
                        return;
                    }
                    device.show_talk(None);
                    None
                }
                // Owner voice already passed in memory before opening dictation.
                heard = self.listen_on_lock_screen_from(&agent.name, stream, None) => Some(heard),
            };

            if let Some(heard) = talk_result {
                if heard.state == LockTalkState::Heard {
                    tokio::select! {
                        biased;
                        () = self.call_opens() => {}
                        changed = talk_stops.changed() => {
                            if changed.is_err() {
                                return;
                            }
                            device.show_talk(None);
                        }
                        () = self.answer_aloud(&owner, &agent, heard.words) => {}
                    }
                } else if device.is_locked() {
                    device.show_talk(Some(heard));
                }
            }
        }
    }
}

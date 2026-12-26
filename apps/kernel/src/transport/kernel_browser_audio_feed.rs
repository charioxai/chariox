// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1347: remote browser tab Opus audio streaming on the ordinary `WatchKernelResources`
//! subscription (`browser_audio`).
//!
//! Works over both local WebSocket and the encrypted relay with zero relay inspection and zero
//! protocol-struct changes. Same-computer viewers receive `local_audio` and never start host
//! tabCapture, preserving local same-machine speaker playback (row 1346). Dropping the feed on
//! disconnect, unwatch, tab switch, or device lock immediately cancels the wait and stops capture.

use std::sync::Arc;

use serde::Deserialize;
use tokio::sync::mpsc;

use crate::local::KernelResourceWatch;
use crate::runtime::browser_controller_process::BrowserCancellation;
use crate::runtime::command::KernelCaller;
use crate::runtime::router::CommandRouter;
use crate::transport::kernel_protocol::{KernelEvent, KernelResourceChange};

const AUDIO_NEXT_WAIT_MS: u32 = 5_000;
const DEFAULT_SAMPLE_RATE_HZ: u64 = 48_000;
const DEFAULT_CHANNELS: u64 = 2;
const DEFAULT_FRAME_DURATION_US: u64 = 20_000;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BrowserAudioWatchParams {
    tab_id: String,
    generation: u64,
}

fn authorize_browser_audio_owner(
    router: &CommandRouter,
    caller: &KernelCaller,
) -> Result<String, String> {
    let runtime = router.runtime_state();
    if !runtime.caller_is_call_owner(caller) {
        return Err("only the machine owner can stream browser audio".into());
    }
    runtime
        .kernel_browser_terminal_actor(caller)
        .map(|(user, _actor)| user)
        .map_err(|error| error.to_string())
}

struct AudioAudienceLease {
    router: Arc<CommandRouter>,
    user: String,
    tab_id: String,
    generation: u64,
    local: bool,
}

fn spawn_speaker_sync(router: &Arc<CommandRouter>, user: &str, tab_id: &str, generation: u64) {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let router = Arc::clone(router);
        let user = user.to_owned();
        let tab_id = tab_id.to_owned();
        handle.spawn(async move {
            router
                .runtime_state()
                .kernel_browser_audio_sync_speaker(&user, &tab_id, generation)
                .await;
        });
    } else {
        router
            .runtime_state()
            .kernel_browser_cancel_audio_speaker_sync(user, tab_id, generation);
    }
}

impl Drop for AudioAudienceLease {
    fn drop(&mut self) {
        if self.local {
            let needs_sync = self
                .router
                .runtime_state()
                .kernel_browser_unregister_local_audio_watcher(
                    &self.user,
                    &self.tab_id,
                    self.generation,
                );
            if needs_sync {
                spawn_speaker_sync(&self.router, &self.user, &self.tab_id, self.generation);
            }
        } else {
            self.router
                .runtime_state()
                .kernel_browser_unregister_remote_audio_watcher(
                    &self.user,
                    &self.tab_id,
                    self.generation,
                );
        }
    }
}

pub(super) struct BrowserAudioFeed {
    task: Option<tokio::task::JoinHandle<()>>,
    router: Arc<CommandRouter>,
    user: String,
    tab_id: String,
    generation: u64,
    same_computer: bool,
    subscription_id: Option<String>,
    cancellation: Option<Arc<BrowserCancellation>>,
    _audience: AudioAudienceLease,
}

impl BrowserAudioFeed {
    pub(super) fn matches_authorized(
        &self,
        router: &CommandRouter,
        caller: &KernelCaller,
        same_computer: bool,
        watch: &KernelResourceWatch,
    ) -> bool {
        let Ok(user) = authorize_browser_audio_owner(router, caller) else {
            return false;
        };
        let local_audio = router.is_device_screen_caller(caller, same_computer);
        if user != self.user || self.same_computer != local_audio {
            return false;
        }
        if self
            .task
            .as_ref()
            .is_some_and(tokio::task::JoinHandle::is_finished)
        {
            return false;
        }
        serde_json::from_value::<BrowserAudioWatchParams>(watch.params.clone()).is_ok_and(
            |parsed| parsed.tab_id == self.tab_id && parsed.generation == self.generation,
        )
    }
}

impl Drop for BrowserAudioFeed {
    fn drop(&mut self) {
        if let Some(cancellation) = self.cancellation.take() {
            cancellation.request_cancel();
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
        if let Some(subscription_id) = self.subscription_id.take() {
            let router = Arc::clone(&self.router);
            let user = self.user.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = router
                        .runtime_state()
                        .kernel_browser_audio_unsubscribe(&user, &subscription_id)
                        .await;
                });
            }
        }
    }
}

pub(super) async fn start(
    router: Arc<CommandRouter>,
    caller: KernelCaller,
    same_computer: bool,
    watch: &KernelResourceWatch,
    events: mpsc::Sender<KernelEvent>,
) -> Result<(BrowserAudioFeed, KernelEvent), String> {
    let user = authorize_browser_audio_owner(&router, &caller)?;
    let parsed: BrowserAudioWatchParams = serde_json::from_value(watch.params.clone())
        .map_err(|error| format!("invalid browser_audio watch: {error}"))?;
    if parsed.tab_id.trim().is_empty() || parsed.tab_id.len() > 256 || parsed.generation == 0 {
        return Err("invalid browser_audio watch: tab_id and positive generation required".into());
    }
    let params = watch.params.clone();
    let local_audio = router.is_device_screen_caller(&caller, same_computer);
    // Row 1346/1347: local same-machine viewers (including this device's own screen over relay)
    // already hear host speakers directly; skip capture so local speakers stay unmuted and never
    // run tabCapture/Opus loopback on the device itself.
    if local_audio {
        let needs_sync = router
            .runtime_state()
            .kernel_browser_register_local_audio_watcher(&user, &parsed.tab_id, parsed.generation);
        let audience = AudioAudienceLease {
            router: Arc::clone(&router),
            user: user.clone(),
            tab_id: parsed.tab_id.clone(),
            generation: parsed.generation,
            local: true,
        };
        if needs_sync {
            spawn_speaker_sync(&router, &user, &parsed.tab_id, parsed.generation);
        }
        let initial = KernelEvent::KernelResourceChanged {
            resource: "browser_audio".into(),
            params,
            revision: format!("local:{}:{}:0", parsed.tab_id, parsed.generation),
            body: KernelResourceChange::Snapshot {
                data: serde_json::json!({
                    "kind": "local_audio",
                    "tab_id": parsed.tab_id,
                    "generation": parsed.generation,
                }),
            },
        };
        return Ok((
            BrowserAudioFeed {
                task: None,
                router,
                user,
                tab_id: parsed.tab_id,
                generation: parsed.generation,
                same_computer: true,
                subscription_id: None,
                cancellation: None,
                _audience: audience,
            },
            initial,
        ));
    }

    let initial_speaker = router
        .runtime_state()
        .kernel_browser_begin_remote_audio_watcher(&user, &parsed.tab_id, parsed.generation);
    let audience = AudioAudienceLease {
        router: Arc::clone(&router),
        user: user.clone(),
        tab_id: parsed.tab_id.clone(),
        generation: parsed.generation,
        local: false,
    };

    let subscribed = router
        .runtime_state()
        .kernel_browser_audio_subscribe(&user, &parsed.tab_id, parsed.generation, initial_speaker)
        .await
        .map_err(|error| error.to_string())?;
    let needs_sync = router
        .runtime_state()
        .kernel_browser_finish_remote_audio_subscribe(
            &user,
            &parsed.tab_id,
            parsed.generation,
            initial_speaker,
        );
    if needs_sync {
        spawn_speaker_sync(&router, &user, &parsed.tab_id, parsed.generation);
    }
    let subscription_id = subscribed["subscription_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "browser audio subscribe returned no subscription_id".to_string())?
        .to_string();
    let codec = subscribed["codec"].as_str().unwrap_or("opus").to_string();
    let sample_rate_hz = subscribed["sample_rate_hz"]
        .as_u64()
        .unwrap_or(DEFAULT_SAMPLE_RATE_HZ);
    let channels = subscribed["channels"].as_u64().unwrap_or(DEFAULT_CHANNELS);
    let frame_duration_us = subscribed["frame_duration_us"]
        .as_u64()
        .unwrap_or(DEFAULT_FRAME_DURATION_US);

    let initial = KernelEvent::KernelResourceChanged {
        resource: "browser_audio".into(),
        params: params.clone(),
        revision: format!("{subscription_id}:0"),
        body: KernelResourceChange::Snapshot {
            data: serde_json::json!({
                "kind": "ready",
                "tab_id": parsed.tab_id,
                "generation": parsed.generation,
                "subscription_id": subscription_id,
                "codec": codec,
                "sample_rate_hz": sample_rate_hz,
                "channels": channels,
                "frame_duration_us": frame_duration_us,
            }),
        },
    };

    let cancellation = Arc::new(BrowserCancellation::default());
    let task_router = Arc::clone(&router);
    let task_user = user.clone();
    let task_subscription_id = subscription_id.clone();
    let task_cancellation = Arc::clone(&cancellation);
    let task = tokio::spawn(async move {
        let mut sequence: u64 = 0;
        loop {
            if task_cancellation.requested() {
                return;
            }
            let reply = match task_router
                .runtime_state()
                .kernel_browser_audio_next(
                    &task_user,
                    &task_subscription_id,
                    AUDIO_NEXT_WAIT_MS,
                    Arc::clone(&task_cancellation),
                )
                .await
            {
                Ok(Some(reply)) => reply,
                Ok(None) => {
                    sequence = sequence.wrapping_add(1);
                    let _ = events
                        .send(ended_event(
                            &params,
                            &task_subscription_id,
                            sequence,
                            "browser_stopped",
                        ))
                        .await;
                    return;
                }
                Err(_) => {
                    if !task_cancellation.requested() {
                        sequence = sequence.wrapping_add(1);
                        let _ = events
                            .send(ended_event(
                                &params,
                                &task_subscription_id,
                                sequence,
                                "stream_unavailable",
                            ))
                            .await;
                    }
                    return;
                }
            };

            if let Some(frames) = reply["frames"].as_array() {
                for frame in frames {
                    let Some(data_base64) = frame["data_base64"].as_str() else {
                        continue;
                    };
                    sequence = sequence.wrapping_add(1);
                    let event = KernelEvent::KernelResourceChanged {
                        resource: "browser_audio".into(),
                        params: params.clone(),
                        revision: format!("{task_subscription_id}:{sequence}"),
                        body: KernelResourceChange::Snapshot {
                            data: serde_json::json!({
                                "kind": "frame",
                                "seq": frame["seq"].as_u64().unwrap_or(sequence),
                                "timestamp_us": frame["timestamp_us"].as_u64().unwrap_or(0),
                                "duration_us": frame["duration_us"].as_u64().unwrap_or(frame_duration_us),
                                "codec": frame["codec"].as_str().unwrap_or(&codec),
                                "sample_rate_hz": frame["sample_rate_hz"].as_u64().unwrap_or(sample_rate_hz),
                                "channels": frame["channels"].as_u64().unwrap_or(channels),
                                "data_base64": data_base64,
                            }),
                        },
                    };
                    if events.send(event).await.is_err() {
                        return;
                    }
                }
            }

            if reply["ended"].as_bool() == Some(true) {
                sequence = sequence.wrapping_add(1);
                let reason = reply["reason"].as_str().unwrap_or("ended");
                let _ = events
                    .send(ended_event(
                        &params,
                        &task_subscription_id,
                        sequence,
                        reason,
                    ))
                    .await;
                return;
            }
        }
    });

    Ok((
        BrowserAudioFeed {
            task: Some(task),
            router,
            user,
            tab_id: parsed.tab_id,
            generation: parsed.generation,
            same_computer: false,
            subscription_id: Some(subscription_id),
            cancellation: Some(cancellation),
            _audience: audience,
        },
        initial,
    ))
}

fn ended_event(
    params: &serde_json::Value,
    subscription_id: &str,
    sequence: u64,
    reason: &str,
) -> KernelEvent {
    KernelEvent::KernelResourceChanged {
        resource: "browser_audio".into(),
        params: params.clone(),
        revision: format!("{subscription_id}:{sequence}"),
        body: KernelResourceChange::Snapshot {
            data: serde_json::json!({
                "kind": "ended",
                "reason": reason,
            }),
        },
    }
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1764: what an App plays, for the screens of this person's other devices, on the ordinary
//! `WatchKernelResources` subscription (`app_sound`, optional `tab` param). No Browser window is needed.
//!
//! Every open screen watches it; only the one the person used last gets frames, and only while a sound runs. This
//! machine's own screen gets `local_audio` and hears the speaker. Dropping the feed (closed, disconnected) pauses the
//! sound after a moment, unless the same tab connects again (Row 2121).
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::local::KernelResourceWatch;
use crate::runtime::app_sound::Place;
use crate::runtime::command::KernelCaller;
use crate::runtime::router::CommandRouter;
use crate::transport::kernel_protocol::{KernelEvent, KernelResourceChange};

pub(super) const RESOURCE: &str = "app_sound";
/// Between a sound that starts and its recording: asked again after this.
const NOT_YET: Duration = Duration::from_millis(200);
const MAX_TAB_ID_BYTES: usize = 128;

pub(super) struct AppSoundFeed {
    router: Arc<CommandRouter>,
    place: Place,
    params: Value,
    /// The task that sends, and what this screen is called while it listens. `None`: this machine's own screen.
    listening: Option<(tokio::task::JoinHandle<()>, u64)>,
}

fn parse_params(params: &Value) -> Result<(Option<String>, Value), String> {
    let Some(map) = params.as_object() else {
        return Err("`app_sound` takes only an optional `tab` param".into());
    };
    if map.is_empty() {
        return Ok((None, json!({})));
    }
    if map.len() != 1 || !map.contains_key("tab") {
        return Err("`app_sound` takes only an optional `tab` param".into());
    }
    let Some(tab) = map.get("tab").and_then(Value::as_str) else {
        return Err("`app_sound` `tab` must be a non-empty string".into());
    };
    if tab.is_empty()
        || tab.len() > MAX_TAB_ID_BYTES
        || !tab
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err("`app_sound` `tab` must be 1 to 128 letters, digits, `-` or `_`".into());
    }
    Ok((Some(tab.to_owned()), json!({ "tab": tab })))
}

fn place_of(
    router: &CommandRouter,
    caller: &KernelCaller,
    same_computer: bool,
) -> Result<Place, String> {
    let runtime = router.runtime_state();
    if !runtime.caller_is_call_owner(caller) {
        return Err("only the machine owner can hear what its Apps play".into());
    }
    runtime
        .sound_place(caller, same_computer)
        .ok_or_else(|| "only a screen of a person can play".into())
}

impl AppSoundFeed {
    pub(super) fn matches_authorized(
        &self,
        router: &CommandRouter,
        caller: &KernelCaller,
        same_computer: bool,
        watch: &KernelResourceWatch,
    ) -> bool {
        self.listening
            .as_ref()
            .is_none_or(|(task, _)| !task.is_finished())
            && self.params == watch.params
            && place_of(router, caller, same_computer).is_ok_and(|place| place == self.place)
    }
}

impl Drop for AppSoundFeed {
    fn drop(&mut self) {
        if let Some((task, listener)) = self.listening.take() {
            task.abort();
            self.router.runtime_state().sound_screen_closes(listener);
        }
    }
}

pub(super) fn start(
    router: Arc<CommandRouter>,
    caller: &KernelCaller,
    same_computer: bool,
    watch: &KernelResourceWatch,
    events: mpsc::Sender<KernelEvent>,
) -> Result<(AppSoundFeed, KernelEvent), String> {
    let (tab, params) = parse_params(&watch.params)?;
    let place = place_of(&router, caller, same_computer)?;
    if place.screen.is_none() {
        let feed = AppSoundFeed {
            router,
            place,
            params: params.clone(),
            listening: None,
        };
        return Ok((
            feed,
            change(&params, "local:0".into(), json!({ "kind": "local_audio" })),
        ));
    }
    let listener = router
        .runtime_state()
        .sound_screen_opens(place.clone(), tab);
    let task = tokio::spawn(send_frames(
        Arc::clone(&router),
        listener,
        params.clone(),
        events,
    ));
    let feed = AppSoundFeed {
        router,
        place,
        params: params.clone(),
        listening: Some((task, listener)),
    };
    Ok((
        feed,
        change(&params, format!("{listener}:0"), json!({ "kind": "idle" })),
    ))
}

async fn send_frames(
    router: Arc<CommandRouter>,
    listener: u64,
    params: Value,
    events: mpsc::Sender<KernelEvent>,
) {
    let runtime = router.runtime_state();
    let mut sequence: u64 = 0;
    loop {
        let owner = runtime.sound_for_screen(listener).await;
        while runtime.screen_hears(listener) {
            let Some(frames) = runtime.sound_frames(&owner).await else {
                tokio::time::sleep(NOT_YET).await;
                continue;
            };
            for mut frame in frames {
                sequence += 1;
                frame["kind"] = "frame".into();
                if events
                    .send(change(&params, format!("{listener}:{sequence}"), frame))
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
        sequence += 1;
        let idle = change(
            &params,
            format!("{listener}:{sequence}"),
            json!({ "kind": "idle" }),
        );
        if events.send(idle).await.is_err() {
            return;
        }
    }
}

fn change(params: &Value, revision: String, data: Value) -> KernelEvent {
    KernelEvent::KernelResourceChanged {
        resource: RESOURCE.into(),
        params: params.clone(),
        revision,
        body: KernelResourceChange::Snapshot { data },
    }
}

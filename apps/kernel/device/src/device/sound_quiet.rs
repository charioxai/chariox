// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 2449: quietly mutes playing kernel-Browser audio streams while the person speaks
//! (dictation, double-press Power, or live voice), without touching the default speaker sink,
//! the person's volume slider, the kiosk UI Chromium (Assistant voice), `pw-play`, or call audio.
//!
//! One kernel watcher tracks PipeWire's live stream graph via `pw-dump --monitor`:
//! - Any running non-monitor, non-Browser `Stream/Input/Audio` (kiosk `getUserMedia` or
//!   `pw-record`) quiets unmuted kernel-Browser `Stream/Output/Audio` streams
//!   (`application.id=chariox-kernel-browser` / `application.name=chariox-browser`, with
//!   `/proc/<pid>/cmdline` fallback).
//! - The Browser is launched with `state.restore-props=false`, so WirePlumber never saves our
//!   temporary mute to `stream-properties`. At startup, any still-running tagged Browser stream
//!   left muted by an abrupt kernel exit is lifted immediately with no persisted state file.
//! - Streams already muted before listening begins (after startup) are left alone and never
//!   unmuted on restore.
//! - While a phone call is open or ringing (`call_active`), quieting stays off and any mute we
//!   applied is restored immediately.
use super::sound::{
    wait_for_pipewire_restart, Missing, Sound, SoundMonitorFramer, MONITOR_BACKOFF_INITIAL,
    MONITOR_BACKOFF_MAX, MONITOR_HEALTHY_RUN,
};
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

const NODE: &str = "PipeWire:Interface:Node";
const BROWSER_APP_NAME: &str = "chariox-browser";
const BROWSER_APP_ID: &str = "chariox-kernel-browser";

#[derive(Debug, Clone, Default)]
struct StreamNode {
    media_class: Option<String>,
    state: Option<String>,
    app_name: Option<String>,
    app_id: Option<String>,
    stream_monitor: bool,
    stream_capture_sink: bool,
    pid: Option<u32>,
}

fn prop_is_true(value: &serde_json::Value) -> bool {
    matches!(value, serde_json::Value::Bool(true))
        || value.as_str().is_some_and(|s| s == "true" || s == "1")
}

impl StreamNode {
    fn is_browser_tagged(&self) -> bool {
        self.app_id.as_deref() == Some(BROWSER_APP_ID)
            || self.app_name.as_deref() == Some(BROWSER_APP_NAME)
    }

    fn is_listening_input(&self) -> bool {
        self.media_class.as_deref() == Some("Stream/Input/Audio")
            && self.state.as_deref() == Some("running")
            && !self.stream_monitor
            && !self.stream_capture_sink
            && !self.is_browser_tagged()
    }

    fn is_browser_playback(&self, is_browser_pid: &impl Fn(u32) -> bool) -> bool {
        if self.media_class.as_deref() != Some("Stream/Output/Audio") {
            return false;
        }
        if self.is_browser_tagged() {
            return true;
        }
        self.pid.is_some_and(is_browser_pid)
    }
}

/// Live PipeWire stream graph assembled from `pw-dump --monitor` full snapshots and delta frames.
#[derive(Default)]
struct StreamGraph {
    nodes: HashMap<u32, StreamNode>,
}

impl StreamGraph {
    fn apply_frame(&mut self, frame: &[u8]) {
        let Ok(objects) = serde_json::from_slice::<Vec<serde_json::Value>>(frame) else {
            return;
        };
        for object in &objects {
            self.apply_object(object);
        }
    }

    fn apply_object(&mut self, object: &serde_json::Value) {
        let Some(id) = object["id"].as_u64().and_then(|v| u32::try_from(v).ok()) else {
            return;
        };
        if object.get("info").is_some_and(serde_json::Value::is_null) {
            self.nodes.remove(&id);
            return;
        }
        if let Some(kind) = object.get("type").and_then(serde_json::Value::as_str) {
            if kind != NODE {
                return;
            }
        } else if !self.nodes.contains_key(&id) {
            // Delta frame for a non-node or untracked object without type.
            return;
        }
        let Some(info) = object.get("info").and_then(serde_json::Value::as_object) else {
            return;
        };
        let entry = self.nodes.entry(id).or_default();
        if let Some(state) = info.get("state").and_then(serde_json::Value::as_str) {
            entry.state = Some(state.to_owned());
        }
        if let Some(props) = info.get("props").and_then(serde_json::Value::as_object) {
            if let Some(mc) = props.get("media.class").and_then(serde_json::Value::as_str) {
                entry.media_class = Some(mc.to_owned());
            }
            if let Some(app) = props
                .get("application.name")
                .and_then(serde_json::Value::as_str)
            {
                entry.app_name = Some(app.to_owned());
            }
            if let Some(app_id) = props
                .get("application.id")
                .and_then(serde_json::Value::as_str)
            {
                entry.app_id = Some(app_id.to_owned());
            }
            if let Some(mon) = props.get("stream.monitor") {
                entry.stream_monitor = prop_is_true(mon);
            }
            if let Some(cap_sink) = props.get("stream.capture.sink") {
                entry.stream_capture_sink = prop_is_true(cap_sink);
            }
            if let Some(pid) = props.get("application.process.id").and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
            }) {
                entry.pid = u32::try_from(pid).ok();
            }
        }
    }

    fn has_listening_input(&self) -> bool {
        self.nodes.values().any(StreamNode::is_listening_input)
    }

    fn browser_playback_ids(&self, is_browser_pid: &impl Fn(u32) -> bool) -> Vec<u32> {
        let mut ids: Vec<u32> = self
            .nodes
            .iter()
            .filter_map(|(&id, node)| node.is_browser_playback(is_browser_pid).then_some(id))
            .collect();
        ids.sort_unstable();
        ids
    }

    fn tagged_browser_playback_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self
            .nodes
            .iter()
            .filter_map(|(&id, node)| {
                (node.media_class.as_deref() == Some("Stream/Output/Audio")
                    && node.is_browser_tagged())
                .then_some(id)
            })
            .collect();
        ids.sort_unstable();
        ids
    }
}

/// Fallback Browser process check when `pipewire-pulse` did not forward `PULSE_PROP_OVERRIDE`:
/// true only for the kernel's own Browser Chromium profile, never for `chariox-kiosk` or `pw-play`.
fn proc_is_kernel_browser(pid: u32) -> bool {
    let Ok(raw) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
        return false;
    };
    let cmdline = String::from_utf8_lossy(&raw);
    cmdline.contains("kernel-browser") && !cmdline.contains("chariox-kiosk")
}

struct QuietSession<'a> {
    sound: &'a Sound,
    muted_by_us: BTreeSet<u32>,
    /// Browser stream IDs observed already muted before we quieted playback: never unmuted by us.
    user_muted: BTreeSet<u32>,
    /// True after we have lifted any leftover mute on tagged Browser streams from the initial
    /// snapshot (e.g. after an abrupt kernel restart while playback was quieted). Held outside
    /// `QuietSession` so a `pw-dump --monitor` reconnect does not re-lift user-muted streams.
    startup_lifted: &'a mut bool,
}

impl<'a> QuietSession<'a> {
    fn new(sound: &'a Sound, startup_lifted: &'a mut bool) -> Self {
        Self {
            sound,
            muted_by_us: BTreeSet::new(),
            user_muted: BTreeSet::new(),
            startup_lifted,
        }
    }

    async fn reconcile(
        &mut self,
        graph: &StreamGraph,
        call_active: bool,
        is_browser_pid: &impl Fn(u32) -> bool,
    ) {
        let should_quiet = !call_active && graph.has_listening_input();

        if !*self.startup_lifted && !call_active {
            *self.startup_lifted = true;
            for id in graph.tagged_browser_playback_ids() {
                if let Ok((_, true)) = self.sound.volume(id).await {
                    if should_quiet {
                        // A tagged Browser stream left muted across a kernel restart while a mic
                        // is still running stays quiet now and is restored when listening ends.
                        self.muted_by_us.insert(id);
                    } else {
                        let _ = self.sound.change(&["set-mute", &id.to_string(), "0"]).await;
                    }
                }
            }
        }

        if should_quiet {
            let browser_ids = graph.browser_playback_ids(is_browser_pid);
            let live: BTreeSet<u32> = browser_ids.iter().copied().collect();
            self.user_muted.retain(|id| live.contains(id));
            self.muted_by_us.retain(|id| live.contains(id));
            for id in browser_ids {
                if self.muted_by_us.contains(&id) || self.user_muted.contains(&id) {
                    continue;
                }
                match self.sound.volume(id).await {
                    Ok((_, false)) => {
                        if self
                            .sound
                            .change(&["set-mute", &id.to_string(), "1"])
                            .await
                            .is_ok()
                        {
                            self.muted_by_us.insert(id);
                        }
                    }
                    Ok((_, true)) => {
                        // Already muted before we quieted playback: leave untouched.
                        self.user_muted.insert(id);
                    }
                    Err(_) => {}
                }
            }
        } else {
            self.restore_all().await;
            self.user_muted.clear();
        }
    }

    async fn restore_all(&mut self) {
        if self.muted_by_us.is_empty() {
            return;
        }
        let ids: Vec<u32> = std::mem::take(&mut self.muted_by_us).into_iter().collect();
        for id in ids {
            let _ = self.sound.change(&["set-mute", &id.to_string(), "0"]).await;
        }
    }
}

/// Runs one PipeWire monitor session until `pw-dump --monitor` ends; exported for unit tests.
pub(super) async fn run_once(
    sound: &Sound,
    call_active: &mut tokio::sync::watch::Receiver<bool>,
    startup_lifted: &mut bool,
    is_browser_pid: impl Fn(u32) -> bool,
) {
    let mut session = QuietSession::new(sound, startup_lifted);
    let Some(mut printed) = sound.monitor() else {
        return;
    };
    let mut framer = SoundMonitorFramer::default();
    let mut graph = StreamGraph::default();
    let mut chunk = [0u8; 4096];
    let mut got_initial_frame = false;
    loop {
        tokio::select! {
            read = printed.read(&mut chunk) => {
                match read {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut saw_frame = false;
                        framer.push(&chunk[..n], |frame| {
                            graph.apply_frame(frame);
                            saw_frame = true;
                        });
                        if saw_frame {
                            got_initial_frame = true;
                            let call_open = *call_active.borrow();
                            session.reconcile(&graph, call_open, &is_browser_pid).await;
                        }
                    }
                }
            }
            changed = call_active.changed() => {
                if changed.is_err() {
                    break;
                }
                if got_initial_frame {
                    let call_open = *call_active.borrow();
                    session.reconcile(&graph, call_open, &is_browser_pid).await;
                }
            }
        }
    }
    session.restore_all().await;
}

/// Watches PipeWire for the lifetime of the kernel, quieting kernel-Browser playback streams
/// whenever the person is listening (dictation, double-press Power, live voice) and never while a
/// phone call is open or ringing.
pub(super) async fn watch(
    runtime_dir: Option<&Path>,
    tool_path: Option<&OsStr>,
    call: Duration,
    mut call_active: tokio::sync::watch::Receiver<bool>,
) {
    use notify::{EventKind, RecursiveMode, Watcher as _};
    let Some(runtime_dir) = runtime_dir else {
        return;
    };
    let (socket_changed, mut socket_changes) = tokio::sync::mpsc::channel(1);
    let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let socket = event.is_ok_and(|event| {
            !matches!(event.kind, EventKind::Access(_))
                && event.paths.iter().any(|path| {
                    path.file_name()
                        .and_then(OsStr::to_str)
                        .is_some_and(|name| name == "pipewire-0")
                })
        });
        if socket {
            let _ = socket_changed.try_send(());
        }
    });
    let Ok(_watcher) = watcher.and_then(|mut watcher| {
        watcher.watch(runtime_dir, RecursiveMode::NonRecursive)?;
        Ok(watcher)
    }) else {
        return;
    };
    let mut backoff: Option<Duration> = None;
    let mut startup_lifted = false;
    loop {
        while socket_changes.try_recv().is_ok() {}
        match Sound::find(Some(runtime_dir), tool_path, call, None) {
            Ok(sound) => {
                let started = tokio::time::Instant::now();
                run_once(
                    &sound,
                    &mut call_active,
                    &mut startup_lifted,
                    proc_is_kernel_browser,
                )
                .await;
                if started.elapsed() >= MONITOR_HEALTHY_RUN {
                    backoff = None;
                } else {
                    backoff = Some(backoff.map_or(MONITOR_BACKOFF_INITIAL, |current| {
                        (current * 2).min(MONITOR_BACKOFF_MAX)
                    }));
                }
            }
            Err(Missing::Tools) => return,
            Err(Missing::PipeWire) => {
                backoff = None;
            }
        }
        if !wait_for_pipewire_restart(&mut socket_changes, backoff).await {
            return;
        }
    }
}

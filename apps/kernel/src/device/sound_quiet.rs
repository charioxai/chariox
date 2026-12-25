//! Row 2449: quietly mutes playing kernel-Browser audio streams while the person speaks
//! (dictation, double-press Power, or live voice), without touching the default speaker sink,
//! the person's volume slider, the kiosk UI Chromium (Assistant voice), `pw-play`, or call audio.
//!
//! One kernel watcher tracks PipeWire's live stream graph via `pw-dump --monitor`:
//! - Any running non-monitor, non-Browser `Stream/Input/Audio` (kiosk `getUserMedia` or
//!   `pw-record`) quiets unmuted kernel-Browser `Stream/Output/Audio` streams (`chariox-browser` /
//!   `chariox.browser=1`, with `/proc/<pid>/cmdline` fallback).
//! - Streams already muted by the person are left alone and never unmuted on restore.
//! - While a phone call is open or ringing (`call_active`), quieting stays off and any mute we
//!   applied is restored immediately.
//! - Muted stream IDs are persisted under `settings_dir` before muting and cleared after unmuting
//!   so a kernel crash or restart while quiet lifts any leftover Browser mute on the next start
//!   (including WirePlumber-remembered mute on a newly spawned `chariox-browser` stream).
use super::sound::{
    wait_for_pipewire_restart, Missing, Sound, SoundMonitorFramer, MONITOR_BACKOFF_INITIAL,
    MONITOR_BACKOFF_MAX, MONITOR_HEALTHY_RUN,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) const QUIET_STATE_FILE: &str = "quiet-playback-muted.json";
const NODE: &str = "PipeWire:Interface:Node";
const BROWSER_APP_NAME: &str = "chariox-browser";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedQuiet {
    ids: Vec<u32>,
}

#[derive(Debug, Clone, Default)]
struct StreamNode {
    media_class: Option<String>,
    state: Option<String>,
    browser_tag: bool,
    app_name: Option<String>,
    stream_monitor: bool,
    pid: Option<u32>,
}

impl StreamNode {
    fn is_listening_input(&self) -> bool {
        self.media_class.as_deref() == Some("Stream/Input/Audio")
            && self.state.as_deref() == Some("running")
            && !self.stream_monitor
            && !self.browser_tag
            && self.app_name.as_deref() != Some(BROWSER_APP_NAME)
    }

    fn is_browser_playback(&self, is_browser_pid: &impl Fn(u32) -> bool) -> bool {
        if self.media_class.as_deref() != Some("Stream/Output/Audio") {
            return false;
        }
        if self.browser_tag || self.app_name.as_deref() == Some(BROWSER_APP_NAME) {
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
            if let Some(tag) = props.get("chariox.browser") {
                entry.browser_tag = matches!(tag, serde_json::Value::Bool(true))
                    || tag.as_str() == Some("1")
                    || tag.as_str() == Some("true")
                    || tag.as_i64() == Some(1);
            }
            if let Some(mon) = props.get("stream.monitor") {
                entry.stream_monitor = matches!(mon, serde_json::Value::Bool(true))
                    || mon.as_str() == Some("true")
                    || mon.as_str() == Some("1");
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

fn load_persisted(path: &Path) -> Option<PersistedQuiet> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn save_persisted(path: &Path, ids: &BTreeSet<u32>) {
    if ids.is_empty() {
        let _ = std::fs::remove_file(path);
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let payload = PersistedQuiet {
        ids: ids.iter().copied().collect(),
    };
    if let Ok(bytes) = serde_json::to_vec(&payload) {
        let _ = std::fs::write(path, bytes);
    }
}

struct QuietSession<'a> {
    sound: &'a Sound,
    state_path: &'a Path,
    muted_by_us: BTreeSet<u32>,
    /// Browser stream IDs observed already muted before we quieted playback: never unmuted by us.
    user_muted: BTreeSet<u32>,
    /// True once we muted at least one Browser stream in the current listening episode, so a
    /// replacement `chariox-browser` stream that inherits WirePlumber's remembered mute is also
    /// restored when listening ends.
    quieted_in_episode: bool,
    /// True after startup found a leftover crash-recovery file until we have lifted any
    /// WirePlumber-remembered mute on a newly spawned `chariox-browser` stream.
    pending_startup_browser_unmute: bool,
}

impl<'a> QuietSession<'a> {
    async fn start(sound: &'a Sound, state_path: &'a Path, call_active: bool) -> Self {
        let mut session = Self {
            sound,
            state_path,
            muted_by_us: BTreeSet::new(),
            user_muted: BTreeSet::new(),
            quieted_in_episode: false,
            pending_startup_browser_unmute: false,
        };
        if let Some(leftover) = load_persisted(state_path) {
            if !call_active {
                for id in leftover.ids {
                    let _ = sound.change(&["set-mute", &id.to_string(), "0"]).await;
                }
                session.pending_startup_browser_unmute = true;
                let _ = std::fs::remove_file(state_path);
            } else {
                // Wait until the active/ringing call finishes before lifting leftover mutes.
                session.pending_startup_browser_unmute = true;
            }
        }
        session
    }

    async fn reconcile(
        &mut self,
        graph: &StreamGraph,
        call_active: bool,
        is_browser_pid: &impl Fn(u32) -> bool,
    ) {
        let browser_ids = graph.browser_playback_ids(is_browser_pid);

        if self.pending_startup_browser_unmute && !call_active {
            if let Some(leftover) = load_persisted(self.state_path) {
                for id in leftover.ids {
                    let _ = self.sound.change(&["set-mute", &id.to_string(), "0"]).await;
                }
                let _ = std::fs::remove_file(self.state_path);
            }
            if !browser_ids.is_empty() {
                for &id in &browser_ids {
                    if let Ok((_, true)) = self.sound.volume(id).await {
                        let _ = self.sound.change(&["set-mute", &id.to_string(), "0"]).await;
                    }
                }
                self.pending_startup_browser_unmute = false;
            }
        }

        let should_quiet = !call_active && graph.has_listening_input();
        if should_quiet {
            // Once listening starts, we own the quiet state directly; clear startup flag.
            self.pending_startup_browser_unmute = false;
            let live: BTreeSet<u32> = browser_ids.iter().copied().collect();
            self.user_muted.retain(|id| live.contains(id));
            let before_len = self.muted_by_us.len();
            self.muted_by_us.retain(|id| live.contains(id));
            if self.muted_by_us.len() != before_len {
                save_persisted(self.state_path, &self.muted_by_us);
            }
            for id in browser_ids {
                if self.muted_by_us.contains(&id) || self.user_muted.contains(&id) {
                    continue;
                }
                match self.sound.volume(id).await {
                    Ok((_, false)) => {
                        self.muted_by_us.insert(id);
                        self.quieted_in_episode = true;
                        save_persisted(self.state_path, &self.muted_by_us);
                        if self
                            .sound
                            .change(&["set-mute", &id.to_string(), "1"])
                            .await
                            .is_err()
                        {
                            self.muted_by_us.remove(&id);
                            save_persisted(self.state_path, &self.muted_by_us);
                        }
                    }
                    Ok((_, true)) if self.quieted_in_episode => {
                        // Replacement Browser stream during an active quiet episode may have
                        // inherited WirePlumber's remembered mute from our mute above; track it
                        // so listening end restores it.
                        self.muted_by_us.insert(id);
                        save_persisted(self.state_path, &self.muted_by_us);
                    }
                    Ok((_, true)) => {
                        // Already muted by the person before we quieted playback: leave untouched.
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
        self.quieted_in_episode = false;
        if self.muted_by_us.is_empty() {
            return;
        }
        let ids: Vec<u32> = std::mem::take(&mut self.muted_by_us).into_iter().collect();
        for id in ids {
            let _ = self.sound.change(&["set-mute", &id.to_string(), "0"]).await;
        }
        save_persisted(self.state_path, &self.muted_by_us);
    }
}

/// Runs one PipeWire monitor session until `pw-dump --monitor` ends; exported for unit tests.
pub(super) async fn run_once(
    sound: &Sound,
    state_path: &Path,
    call_active: &mut tokio::sync::watch::Receiver<bool>,
    is_browser_pid: impl Fn(u32) -> bool,
) {
    let mut session = QuietSession::start(sound, state_path, *call_active.borrow()).await;
    let Some(mut printed) = sound.monitor() else {
        return;
    };
    let mut framer = SoundMonitorFramer::default();
    let mut graph = StreamGraph::default();
    let mut chunk = [0u8; 4096];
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
                            session.reconcile(&graph, *call_active.borrow(), &is_browser_pid).await;
                        }
                    }
                }
            }
            changed = call_active.changed() => {
                if changed.is_err() {
                    break;
                }
                session.reconcile(&graph, *call_active.borrow(), &is_browser_pid).await;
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
    settings_dir: PathBuf,
    mut call_active: tokio::sync::watch::Receiver<bool>,
) {
    use notify::{EventKind, RecursiveMode, Watcher as _};
    let Some(runtime_dir) = runtime_dir else {
        return;
    };
    let state_path = settings_dir.join(QUIET_STATE_FILE);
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
    loop {
        while socket_changes.try_recv().is_ok() {}
        match Sound::find(Some(runtime_dir), tool_path, call, None) {
            Ok(sound) => {
                let started = tokio::time::Instant::now();
                run_once(
                    &sound,
                    &state_path,
                    &mut call_active,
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

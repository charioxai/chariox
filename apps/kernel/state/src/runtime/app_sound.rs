// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1764: what an App plays for a person. One list per person: the App hands over its songs or stations once, and
//! the machine goes from one to the next, also when the App's window and its worker are gone. This file holds the list
//! and its rules; `state/app_sound_runtime.rs` moves the browser host that makes the sound.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, LazyLock, Mutex, MutexGuard, PoisonError,
    },
    time::{Duration, Instant},
};
use tokio::sync::watch;

pub const MAX_ITEMS: usize = 500;
const MAX_ID_BYTES: usize = 256;
const MAX_TEXT_CHARS: usize = 200;
const MAX_PATH_BYTES: usize = 4096;
/// A sound that ran and stopped on its own is tried again after these waits, then given up.
const RETRIES: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
];
/// Only a sound that ran this long gets all its tries again: one that breaks off at once is given up.
const STEADY: Duration = Duration::from_secs(30);
/// Why a sound is paused when the screen it is meant for has no Chariox open.
const NO_SCREEN: &str = "no_screen";
/// A locked screen offers to go on with a paused or failed sound for this long.
const OFFERED_ON_LOCK_SCREEN: Duration = Duration::from_secs(10 * 60);
/// The page moves the position with the clock itself; only a larger difference is a change.
const DRIFT_MS: u64 = 1_500;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum SoundSource {
    /// A file of a folder the person gave this App.
    Song {
        grant_id: String,
        path: String,
    },
    Station {
        url: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoundItem {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub line: String,
    pub source: SoundSource,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SoundList {
    pub items: Vec<SoundItem>,
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub position_ms: u64,
    #[serde(default)]
    pub volume: Option<f64>,
}

impl SoundList {
    pub fn check(&self) -> Result<(), &'static str> {
        if self.items.is_empty() || self.items.len() > MAX_ITEMS {
            return Err("a list has 1 to 500 songs or stations");
        }
        if self.index >= self.items.len() {
            return Err("index is not in the list");
        }
        if self.volume.is_some_and(|volume| !is_volume(volume)) {
            return Err("volume goes from 0 to 1");
        }
        for item in &self.items {
            if item.id.is_empty() || item.id.len() > MAX_ID_BYTES {
                return Err("id has 1 to 256 bytes");
            }
            if item.title.trim().is_empty()
                || item.title.chars().count() > MAX_TEXT_CHARS
                || item.line.chars().count() > MAX_TEXT_CHARS
            {
                return Err("title is needed; title and line have at most 200 characters");
            }
            match &item.source {
                SoundSource::Song { path, .. } => {
                    if path.len() > MAX_PATH_BYTES || file_type(path).is_none() {
                        return Err("a song is an mp3, m4a, flac, ogg, opus or wav file");
                    }
                }
                SoundSource::Station { url } => {
                    station_url(url)?;
                }
            }
        }
        Ok(())
    }
}

pub fn is_volume(value: f64) -> bool {
    (0.0..=1.0).contains(&value)
}

pub fn file_type(path: &str) -> Option<&'static str> {
    let ending = path.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ending.as_str() {
        "mp3" => "audio/mpeg",
        "m4a" | "m4b" | "mp4" => "audio/mp4",
        "flac" => "audio/flac",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        _ => return None,
    })
}

/// Only a secure address without a name and password. Where it leads is checked when it plays.
pub fn station_url(raw: &str) -> Result<url::Url, &'static str> {
    const WRONG: &str = "a station needs a secure address (https)";
    let url = url::Url::parse(raw).map_err(|_| WRONG)?;
    if raw.len() > 8 * 1024
        || url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(WRONG);
    }
    Ok(url)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundState {
    Starting,
    Playing,
    Waiting,
    Paused,
    Ended,
    Failed,
    Stopped,
}

impl SoundState {
    pub fn runs(self) -> bool {
        matches!(self, Self::Starting | Self::Playing | Self::Waiting)
    }
}

/// What the browser host reports.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct HostSound {
    pub state: SoundState,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub position_ms: u64,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub signal: u64,
}

impl HostSound {
    pub fn failed(reason: &str) -> Self {
        Self {
            state: SoundState::Failed,
            reason: Some(reason.into()),
            position_ms: 0,
            duration_ms: None,
            signal: 0,
        }
    }
}

/// What the task that follows a sound does next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    Watch,
    /// The next song, under a count of its own: what was meant for the one before does not reach it.
    Start(u64),
    Retry(Duration),
    Finished,
    /// The person or another App did something else meanwhile; a newer task has it.
    Superseded,
}

/// What a locked screen says of a failed sound: what happened and why, in one short line. The App says what else helps.
fn why_it_failed(reason: Option<&str>) -> &'static str {
    match reason {
        Some("connection_lost") => "Stopped: no connection",
        Some("file_missing") => "Not played: file is gone",
        Some("cannot_play") => "Not played: bad format",
        Some("browser_stopped") => "Stopped: sound failed",
        _ => "Not played: no answer",
    }
}

/// Where a sound is heard: on this machine's own speaker, or on one screen elsewhere that has Chariox open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub person: String,
    pub screen: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Begin {
    pub item: SoundItem,
    pub installation: String,
    pub position_ms: u64,
    pub volume: f64,
    /// A screen elsewhere hears it, not this machine's speaker.
    pub listener: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnLockScreen {
    pub user: String,
    pub installation: String,
    pub title: String,
    pub line: String,
    pub playing: bool,
}

#[derive(Debug)]
struct Session {
    installation: String,
    place: Place,
    items: Vec<SoundItem>,
    index: usize,
    volume: f64,
    state: SoundState,
    reason: Option<String>,
    position_ms: u64,
    at: Instant,
    duration_ms: Option<u64>,
    /// Where the person moved this song to last.
    sought: Option<u64>,
    /// Counts what was asked; a task of an older count ends.
    run: u64,
    /// This item has sounded: what stops now is worth another try.
    sounded: bool,
    /// Since when it sounds without a break.
    steady: Option<Instant>,
    retries: usize,
    /// Songs in a row that could not play.
    skipped: usize,
    /// Paused for a call only: goes on after it.
    held: bool,
}

impl Session {
    fn position(&self, now: Instant) -> u64 {
        let position = if self.state == SoundState::Playing {
            self.position_ms + now.saturating_duration_since(self.at).as_millis() as u64
        } else {
            self.position_ms
        };
        self.duration_ms.map_or(position, |end| position.min(end))
    }

    fn set(&mut self, state: SoundState, reason: Option<String>) {
        self.position_ms = self.position(Instant::now());
        self.at = Instant::now();
        self.state = state;
        self.reason = reason;
    }

    /// How much longer a locked screen offers to go on with it.
    fn offered_for(&self, now: Instant) -> Option<Duration> {
        matches!(self.state, SoundState::Paused | SoundState::Failed)
            .then(|| OFFERED_ON_LOCK_SCREEN.checked_sub(now.saturating_duration_since(self.at)))
            .flatten()
            .filter(|left| !left.is_zero())
    }

    fn at_item(&mut self, index: usize) {
        self.index = index;
        self.position_ms = 0;
        self.at = Instant::now();
        self.duration_ms = None;
        self.sought = None;
        self.sounded = false;
        self.steady = None;
        self.retries = 0;
        self.state = SoundState::Starting;
        self.reason = None;
    }

    fn begins(&mut self) -> u64 {
        self.run = next_run();
        self.run
    }

    fn station(&self) -> bool {
        matches!(self.items[self.index].source, SoundSource::Station { .. })
    }
}

#[derive(Default)]
struct Inner {
    sessions: BTreeMap<String, Session>,
    in_call: bool,
    /// The screen each person used last: `None` is this machine's own.
    used: BTreeMap<String, Option<String>>,
    /// The calls of Apps that go on now, by operation, with the screen they were pressed on.
    presses: BTreeMap<String, Place>,
    /// The screens elsewhere that can play, the newest last.
    listeners: Vec<Listener>,
}

struct Listener {
    id: u64,
    place: Place,
    /// Optional per-tab name (from `sessionStorage`) so a reloaded Cloud page with a fresh
    /// connection id keeps its sound on the new connection instead of timing out.
    tab: Option<String>,
    /// False once it went away: it counts for a moment longer, as it may only load again.
    open: bool,
}

impl Inner {
    fn is_open(&self, place: &Place) -> bool {
        place.screen.is_none() || self.listeners.iter().any(|open| open.place == *place)
    }
}

/// Later is larger, also after a restart of the machine's program: the browser host leaves out what is older than
/// the newest it was told, in whatever order the two arrive.
fn next_run() -> u64 {
    static RUNS: LazyLock<AtomicU64> =
        LazyLock::new(|| AtomicU64::new(crate::session::unix_epoch_ms()));
    RUNS.fetch_add(1, Ordering::Relaxed)
}

/// Which way `Next` and `Previous` go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Next,
    Previous,
}

/// A song that ran longer than this starts again on Previous, as on every player.
const RESTART_AFTER_MS: u64 = 3_000;

#[derive(Clone)]
pub struct AppSounds {
    inner: Arc<Mutex<Inner>>,
    changes: Arc<watch::Sender<u64>>,
    turns: Arc<tokio::sync::Mutex<()>>,
}

impl Default for AppSounds {
    fn default() -> Self {
        Self {
            inner: Arc::default(),
            changes: Arc::new(watch::Sender::new(1)),
            turns: Arc::default(),
        }
    }
}

impl AppSounds {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn changed(&self) {
        self.changes.send_modify(|revision| *revision += 1);
    }

    pub fn revision(&self) -> u64 {
        *self.changes.borrow()
    }

    /// Returns once something changed after `since`, or when `wait` is over.
    pub async fn wait_change(&self, since: u64, wait: Duration) {
        let mut changes = self.changes.subscribe();
        let _ = tokio::time::timeout(wait, changes.wait_for(|revision| *revision > since)).await;
    }

    /// A press in an App, until its call is answered and the guard dropped.
    pub fn pressed(&self, operation: &str, place: Place) -> Press {
        self.lock().presses.insert(operation.into(), place);
        Press {
            sounds: self.clone(),
            operation: operation.into(),
        }
    }

    /// The App asks for these calls. An agent's is none of them: its sound is heard where the person was last.
    pub fn asked_by(&self, callers: &[Value]) {
        let pressed = {
            let inner = self.lock();
            callers.iter().rev().find_map(|caller| {
                let operation = caller["operation_id"].as_str()?;
                inner.presses.get(operation).cloned()
            })
        };
        if let Some(place) = pressed {
            self.used(place);
        }
    }

    /// The person did something there: what starts next is heard there. What cannot play, as a terminal on another
    /// computer, changes nothing.
    pub fn used(&self, place: Place) {
        let mut inner = self.lock();
        if inner.is_open(&place) {
            inner.used.insert(place.person, place.screen);
        }
    }

    /// Where the person was last. Once that screen is closed for good, where their sound is now; with none, the newest
    /// of theirs that can play now, or this machine's own speaker.
    pub fn place(&self, person: &str) -> Place {
        let inner = self.lock();
        let at = |screen| Place {
            person: person.into(),
            screen,
        };
        let last = at(inner.used.get(person).cloned().flatten());
        if inner.is_open(&last) {
            return last;
        }
        // Another screen that opens or connects again takes nothing away: only the person moves a sound.
        let stays = inner.sessions.values().find(|session| {
            session.place.person == person
                && (session.state.runs() || session.state == SoundState::Paused)
                && inner.is_open(&session.place)
        });
        if let Some(session) = stays {
            return session.place.clone();
        }
        inner
            .listeners
            .iter()
            .rev()
            .find(|listener| listener.open && listener.place.person == person)
            .map_or_else(|| at(None), |listener| listener.place.clone())
    }

    /// A screen elsewhere can play from now on, until `leaves`. When the same tab of the same
    /// person connects again after reload with a fresh connection id (as a Cloud page does), what
    /// played on that tab moves to the new connection instead of pausing after grace. If another
    /// still-open connection already holds that tab id, the newcomer does not steal playback while
    /// the original stays open; if the original feed is in the middle of tearing down for a
    /// reload, `leaves` hands playback over as soon as it closes.
    pub fn listens(&self, place: Place, tab: Option<String>) -> u64 {
        let id = next_run();
        {
            let mut inner = self.lock();
            if let (Some(tab_id), Some(_)) = (tab.as_deref(), place.screen.as_ref()) {
                let already_open_elsewhere = inner.listeners.iter().any(|existing| {
                    existing.open
                        && existing.place.person == place.person
                        && existing.tab.as_deref() == Some(tab_id)
                        && existing.place != place
                });
                if !already_open_elsewhere {
                    let previous: Vec<Place> = inner
                        .listeners
                        .iter()
                        .filter(|existing| {
                            !existing.open
                                && existing.place.person == place.person
                                && existing.tab.as_deref() == Some(tab_id)
                                && existing.place != place
                        })
                        .map(|existing| existing.place.clone())
                        .collect();
                    move_place(&mut inner, &previous, &place);
                }
            }
            inner.listeners.push(Listener {
                id,
                place,
                tab,
                open: true,
            });
        }
        self.changed();
        id
    }

    pub fn leaves(&self, id: u64) {
        {
            let mut inner = self.lock();
            let mut left = None;
            for listener in &mut inner.listeners {
                if listener.id == id {
                    listener.open = false;
                    left = Some((listener.place.clone(), listener.tab.clone()));
                }
            }
            if let Some((old_place, Some(tab_id))) = left {
                if old_place.screen.is_some() {
                    let still_open_same_place = inner
                        .listeners
                        .iter()
                        .any(|listener| listener.open && listener.place == old_place);
                    if !still_open_same_place {
                        let replacement = inner
                            .listeners
                            .iter()
                            .rev()
                            .find(|listener| {
                                listener.open
                                    && listener.place.person == old_place.person
                                    && listener.tab.as_deref() == Some(tab_id.as_str())
                                    && listener.place != old_place
                            })
                            .map(|listener| listener.place.clone());
                        if let Some(replacement) = replacement {
                            move_place(&mut inner, &[old_place], &replacement);
                        }
                    }
                }
            }
        }
        self.changed();
    }

    /// The person whose sound this listener is to play now. Of two windows of one screen only the newer one plays.
    pub fn hears(&self, id: u64) -> Option<String> {
        let inner = self.lock();
        let place = &inner.listeners.iter().find(|open| open.id == id)?.place;
        let newest = inner
            .listeners
            .iter()
            .rev()
            .find(|listener| listener.open && listener.place == *place)?;
        let plays = inner.sessions.iter().find(|(_, session)| {
            session.place == *place
                && matches!(session.state, SoundState::Playing | SoundState::Waiting)
        })?;
        (newest.id == id).then(|| plays.0.clone())
    }

    /// What this place shows on its locked screen, with whose App it is. A call's own screen comes first: nothing
    /// is shown during one.
    pub fn on_lock_screen(&self, place: &Place, now: Instant) -> Option<OnLockScreen> {
        let inner = self.lock();
        if inner.in_call {
            return None;
        }
        let (user, session) = inner
            .sessions
            .iter()
            .find(|(_, session)| session.place == *place)?;
        let playing = session.state.runs();
        if !playing && session.offered_for(now).is_none() {
            return None;
        }
        let item = &session.items[session.index];
        Some(OnLockScreen {
            user: user.clone(),
            installation: session.installation.clone(),
            title: item.title.clone(),
            line: if session.state == SoundState::Failed {
                why_it_failed(session.reason.as_deref()).into()
            } else {
                item.line.clone()
            },
            playing,
        })
    }

    /// How long until a paused or failed sound leaves the locked screens; `None` when none is shown there.
    pub fn lock_screen_changes_in(&self, now: Instant) -> Option<Duration> {
        let inner = self.lock();
        inner
            .sessions
            .values()
            .filter_map(|session| session.offered_for(now))
            .min()
    }

    /// This listener did not come back. Pauses what runs for a screen that is not open any more: the runs to tell
    /// the host.
    pub fn gone(&self, id: u64) -> Vec<(String, u64)> {
        let paused: Vec<_> = {
            let mut inner = self.lock();
            inner.listeners.retain(|listener| listener.id != id);
            let gone: Vec<_> = inner
                .sessions
                .iter()
                .filter(|(_, session)| session.state.runs() && !inner.is_open(&session.place))
                .map(|(user, _)| user.clone())
                .collect();
            gone.into_iter()
                .filter_map(|user| {
                    let session = inner.sessions.get_mut(&user)?;
                    session.set(SoundState::Paused, Some(NO_SCREEN.into()));
                    let run = session.begins();
                    Some((user, run))
                })
                .collect()
        };
        if !paused.is_empty() {
            self.changed();
        }
        paused
    }

    /// A new list. `None`: it begins after the call that goes on now.
    pub fn play(
        &self,
        user: &str,
        installation: &str,
        place: Place,
        list: SoundList,
    ) -> Option<u64> {
        let run = {
            let mut inner = self.lock();
            let (run, held) = (next_run(), inner.in_call);
            let volume = list
                .volume
                .or_else(|| {
                    let before = inner.sessions.get(user)?;
                    (before.installation == installation).then_some(before.volume)
                })
                .unwrap_or(1.0);
            let mut session = Session {
                installation: installation.into(),
                place,
                items: list.items,
                index: 0,
                volume,
                state: SoundState::Starting,
                reason: None,
                position_ms: 0,
                at: Instant::now(),
                duration_ms: None,
                sought: None,
                run,
                sounded: false,
                steady: None,
                retries: 0,
                skipped: 0,
                held,
            };
            session.at_item(list.index);
            session.position_ms = list.position_ms;
            if held {
                session.set(SoundState::Paused, Some("in_call".into()));
            }
            inner.sessions.insert(user.into(), session);
            (!held).then_some(run)
        };
        self.changed();
        run
    }

    fn change<T>(
        &self,
        user: &str,
        installation: &str,
        change: impl FnOnce(&mut Session, bool) -> T,
    ) -> Option<T> {
        let result = {
            let mut inner = self.lock();
            let in_call = inner.in_call;
            let session = inner
                .sessions
                .get_mut(user)
                .filter(|session| session.installation == installation)?;
            change(session, in_call)
        };
        self.changed();
        Some(result)
    }

    /// The run to tell the host, or `Some(None)`: it plays nothing now. `None`: this App plays nothing.
    pub fn pause(&self, user: &str, installation: &str) -> Option<Option<u64>> {
        self.change(user, installation, |session, _| {
            session.held = false;
            if !session.state.runs() {
                session.reason = session
                    .reason
                    .take()
                    .filter(|_| session.state != SoundState::Paused);
                return None;
            }
            session.set(SoundState::Paused, None);
            Some(session.begins())
        })
    }

    /// The task to start. `Some(None)`: it runs there already, or it goes on after the call.
    pub fn resume(&self, user: &str, installation: &str, place: Place) -> Option<Option<u64>> {
        self.change(user, installation, |session, in_call| {
            let moves = session.place != place;
            session.place = place;
            if session.state.runs() && !moves {
                return None;
            }
            if session.state == SoundState::Ended {
                session.at_item(0);
            }
            if in_call {
                session.held = true;
                session.set(SoundState::Paused, Some("in_call".into()));
                return None;
            }
            session.skipped = 0;
            session.retries = 0;
            session.set(SoundState::Starting, None);
            Some(session.begins())
        })
    }

    pub fn step(
        &self,
        user: &str,
        installation: &str,
        place: Place,
        direction: Direction,
    ) -> Option<Option<u64>> {
        self.change(user, installation, |session, in_call| {
            session.place = place;
            let last = session.items.len() - 1;
            let restart = session.position(Instant::now()) > RESTART_AFTER_MS && !session.station();
            // A list of stations goes round, a list of songs has a first and a last one.
            let index = match (direction, session.station()) {
                (Direction::Next, true) => (session.index + 1) % session.items.len(),
                (Direction::Next, false) => (session.index + 1).min(last),
                (Direction::Previous, true) => session.index.checked_sub(1).unwrap_or(last),
                (Direction::Previous, false) if restart => session.index,
                (Direction::Previous, false) => session.index.saturating_sub(1),
            };
            session.at_item(index);
            session.skipped = 0;
            let run = session.begins();
            if in_call {
                session.held = true;
                session.set(SoundState::Paused, Some("in_call".into()));
                return None;
            }
            Some(run)
        })
    }

    pub fn volume(&self, user: &str, installation: &str, volume: f64) -> Option<Option<u64>> {
        self.change(user, installation, |session, _| {
            session.volume = volume;
            session.state.runs().then_some(session.run)
        })
    }

    /// How loud `run` is by now; `None` once something else was asked.
    pub fn volume_of(&self, user: &str, run: u64) -> Option<f64> {
        let inner = self.lock();
        let session = inner.sessions.get(user).filter(|s| s.run == run)?;
        Some(session.volume)
    }

    /// Commands to the host that share a run go one after the other: its lane does not order them.
    pub async fn turn(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.turns.lock().await
    }

    /// The volume of a run, when it was changed while its sound was still on the way to the host.
    pub fn volume_since(&self, user: &str, run: u64, sent: f64) -> Option<f64> {
        self.lock()
            .sessions
            .get(user)
            .filter(|session| session.run == run && session.volume != sent)
            .map(|session| session.volume)
    }

    /// The run whose song moves in the host. `Some(Ok(None))`: it begins there on resume.
    pub fn seek(
        &self,
        user: &str,
        installation: &str,
        position_ms: u64,
    ) -> Option<Result<Option<u64>, &'static str>> {
        self.change(user, installation, |session, _| {
            if session.station() {
                return Err("a station has no position");
            }
            session.position_ms = session
                .duration_ms
                .map_or(position_ms, |end| position_ms.min(end));
            session.at = Instant::now();
            session.sought = Some(position_ms);
            if session.state == SoundState::Ended {
                session.state = SoundState::Paused; // back from the end: Play goes on there
            }
            let moves = matches!(session.state, SoundState::Playing | SoundState::Waiting);
            Ok(moves.then_some(session.run))
        })
    }

    /// Whether this is still where the person wants the song of `run`.
    pub fn seeks(&self, user: &str, run: u64, position_ms: u64) -> bool {
        self.lock()
            .sessions
            .get(user)
            .is_some_and(|s| s.run == run && s.sought == Some(position_ms))
    }

    /// The person took `folder` back: stops the session if the current song comes from it;
    /// otherwise keeps playing and drops any queued songs from `folder`.
    pub fn drop_folder(&self, user: &str, installation: &str, folder: &str) -> Option<u64> {
        let is_from = |item: &SoundItem| matches!(&item.source, SoundSource::Song { grant_id, .. } if grant_id == folder);
        let (stopped, changed) = {
            let mut inner = self.lock();
            let session = inner
                .sessions
                .get_mut(user)
                .filter(|session| session.installation == installation)?;
            if is_from(&session.items[session.index]) {
                inner.sessions.remove(user);
                (Some(next_run()), true)
            } else {
                let current = session.index;
                let mut new_index = current;
                let mut removed = false;
                let mut kept = Vec::with_capacity(session.items.len());
                for (idx, item) in session.items.drain(..).enumerate() {
                    if is_from(&item) {
                        removed = true;
                        if idx < current {
                            new_index -= 1;
                        }
                    } else {
                        kept.push(item);
                    }
                }
                session.items = kept;
                session.index = new_index;
                session.skipped = session.skipped.min(session.items.len());
                (None, removed)
            }
        };
        if changed {
            self.changed();
        }
        stopped
    }

    /// Ends what this App plays. The run to tell the host, which may still hold a paused song.
    pub fn stop(&self, user: &str, installation: &str) -> Option<u64> {
        let run = {
            let mut inner = self.lock();
            match inner.sessions.get(user) {
                Some(session) if session.installation == installation => {}
                _ => return None,
            }
            inner.sessions.remove(user);
            next_run()
        };
        self.changed();
        Some(run)
    }

    /// A call began or ended. Returns whose sound to pause, or the tasks to start.
    pub fn call(&self, in_call: bool) -> CallChange {
        let change = {
            let mut inner = self.lock();
            if inner.in_call == in_call {
                return CallChange::default();
            }
            inner.in_call = in_call;
            let mut change = CallChange::default();
            for (user, session) in &mut inner.sessions {
                if in_call && session.state.runs() {
                    session.held = true;
                    session.set(SoundState::Paused, Some("in_call".into()));
                    change.pause.push((user.clone(), session.begins()));
                } else if !in_call && std::mem::take(&mut session.held) {
                    session.set(SoundState::Starting, None);
                    change.start.push((user.clone(), session.begins()));
                }
            }
            change
        };
        self.changed();
        change
    }

    /// What the task of `run` starts now; `None` once something else was asked, or when its screen is not open.
    pub fn begin(&self, user: &str, run: u64) -> Option<Begin> {
        {
            let mut inner = self.lock();
            let session = inner.sessions.get(user).filter(|s| s.run == run)?;
            if inner.is_open(&session.place) {
                return Some(Begin {
                    item: session.items[session.index].clone(),
                    installation: session.installation.clone(),
                    position_ms: session.position_ms,
                    volume: session.volume,
                    listener: session.place.screen.is_some(),
                });
            }
            inner
                .sessions
                .get_mut(user)?
                .set(SoundState::Paused, Some(NO_SCREEN.into()));
        }
        self.changed();
        None
    }

    pub fn told(&self, user: &str, run: u64, told: HostSound) -> Next {
        let (next, changed) = {
            let mut inner = self.lock();
            let Some(session) = inner.sessions.get_mut(user).filter(|s| s.run == run) else {
                return Next::Superseded;
            };
            let seen = |s: &Session| (s.state, s.reason.clone(), s.index, s.duration_ms);
            let (before, position) = (seen(session), session.position(Instant::now()));
            let next = follow(session, told);
            let moved = session.position(Instant::now()).abs_diff(position) > DRIFT_MS;
            (next, moved || before != seen(session))
        };
        // The host answers every ten seconds, also when nothing happened: nobody is woken for that.
        if changed {
            self.changed();
        }
        next
    }

    /// Whether the sound of this App is still on its way.
    pub fn starts(&self, user: &str, installation: &str) -> bool {
        self.lock()
            .sessions
            .get(user)
            .is_some_and(|s| s.installation == installation && s.state == SoundState::Starting)
    }

    /// What a sound that began in the host too late has to hear: nothing when a newer one runs.
    pub fn quiet(&self, user: &str) -> Option<(&'static str, u64)> {
        match self.lock().sessions.get(user) {
            Some(session) if session.state.runs() => None,
            Some(session) if session.state == SoundState::Failed => Some(("stop", session.run)),
            Some(session) => Some(("pause", session.run)),
            None => Some(("stop", next_run())),
        }
    }

    pub fn status(&self, user: &str, installation: &str) -> Value {
        let revision = self.revision();
        let inner = self.lock();
        let Some(session) = inner
            .sessions
            .get(user)
            .filter(|session| session.installation == installation)
        else {
            return json!({ "revision": revision, "state": SoundState::Stopped, "inCall": inner.in_call });
        };
        let item = &session.items[session.index];
        json!({
            "revision": revision,
            "state": session.state,
            "reason": session.reason,
            "item": { "id": item.id, "title": item.title, "line": item.line,
                "kind": if session.station() { "station" } else { "song" } },
            "index": session.index,
            "count": session.items.len(),
            "positionMs": session.position(Instant::now()),
            "durationMs": session.duration_ms,
            "volume": session.volume,
            "inCall": inner.in_call,
        })
    }
}

pub struct Press {
    sounds: AppSounds,
    operation: String,
}

impl Drop for Press {
    fn drop(&mut self) {
        self.sounds.lock().presses.remove(&self.operation);
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct CallChange {
    pub pause: Vec<(String, u64)>,
    pub start: Vec<(String, u64)>,
}

fn move_place(inner: &mut Inner, from: &[Place], to: &Place) {
    if from.is_empty() {
        return;
    }
    for session in inner.sessions.values_mut() {
        if from.contains(&session.place) {
            session.place = to.clone();
        }
    }
    if inner
        .used
        .get(&to.person)
        .is_some_and(|used| from.iter().any(|old| old.screen == *used))
    {
        inner.used.insert(to.person.clone(), to.screen.clone());
    }
}

fn follow(session: &mut Session, told: HostSound) -> Next {
    let runs = told.state.runs();
    if runs || told.state == SoundState::Paused {
        session.position_ms = told.position_ms;
        session.at = Instant::now();
        session.duration_ms = told.duration_ms.or(session.duration_ms);
    }
    match told.state {
        SoundState::Starting | SoundState::Playing | SoundState::Waiting => {
            if told.state == SoundState::Playing {
                session.sounded = true;
                session.steady.get_or_insert_with(Instant::now);
                session.skipped = 0;
            }
            session.state = told.state;
            session.reason = None;
            Next::Watch
        }
        SoundState::Paused => {
            session.state = SoundState::Paused;
            session.reason = None;
            Next::Finished
        }
        SoundState::Ended => {
            if session.station() {
                return again(session, "connection_lost".into());
            }
            if session.index + 1 < session.items.len() {
                session.at_item(session.index + 1);
                return Next::Start(session.begins());
            }
            session.set(SoundState::Ended, None);
            Next::Finished
        }
        SoundState::Failed | SoundState::Stopped => {
            let reason = told.reason.unwrap_or_else(|| "browser_stopped".into());
            if reason == "browser_stopped" || (session.station() && session.sounded) {
                return again(session, reason);
            }
            session.skipped += 1;
            if session.station()
                || session.index + 1 >= session.items.len()
                || session.skipped >= session.items.len()
            {
                session.set(SoundState::Failed, Some(reason));
                return Next::Finished;
            }
            // One song that cannot play does not end the music.
            session.at_item(session.index + 1);
            Next::Start(session.begins())
        }
    }
}

fn again(session: &mut Session, reason: String) -> Next {
    if session
        .steady
        .take()
        .is_some_and(|since| since.elapsed() >= STEADY)
    {
        session.retries = 0;
    }
    let Some(wait) = RETRIES.get(session.retries).copied() else {
        session.set(SoundState::Failed, Some(reason));
        return Next::Finished;
    };
    session.retries += 1;
    session.set(SoundState::Waiting, Some(reason));
    Next::Retry(wait)
}

#[cfg(test)]
#[path = "app_sound_tests.rs"]
mod tests;

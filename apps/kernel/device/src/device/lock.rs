// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Device screen lock (Row 1013 / plan 3c): Chariox PIN lock and Linux desktop shell lock
//! observation. While locked, the kernel refuses agent inference and data requests from the
//! device's own screen, including across browser reloads.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use crate::device_interface::ScreenUse;
use crate::error::DaemonError;
use crate::local::{DevicePin, LockCommand, LockState};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine as _;
use rand::RngCore as _;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use zeroize::Zeroizing;

const PIN_MIN_LEN: usize = 4;
const PIN_MAX_LEN: usize = 12;
const MIN_AUTO_LOCK_SECS: u64 = 15;
const MAX_AUTO_LOCK_SECS: u64 = 86_400;
const MAX_RECORDED_SCREEN_THUMBPRINTS: usize = 64;

const ARGON2_MEMORY_KIB: u32 = 19 * 1024;
const ARGON2_ITERATIONS: u32 = 2;
const ARGON2_PARALLELISM: u32 = 1;
const PIN_HASH_LEN: usize = 32;
const PIN_SALT_LEN: usize = 16;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedLockRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pin_salt_b64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pin_hash_b64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pin_length: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auto_lock_secs: Option<u64>,
    #[serde(default)]
    chariox_locked: bool,
    /// `None`: the person was not asked yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    talk_while_locked: Option<bool>,
    /// Opt-in "Hey phone" while locked. `None` / `Some(false)` means off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hey_phone_while_locked: Option<bool>,
    /// The screen's current conversation. A default proposal has no focus to persist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    focused_agent: Option<crate::local::LockTalkAgent>,
    #[serde(default)]
    screen_thumbprints: BTreeSet<String>,
}

impl PersistedLockRecord {
    fn pin_configured(&self) -> bool {
        self.pin_salt_b64.is_some() && self.pin_hash_b64.is_some()
    }
}

#[derive(Debug)]
struct LockRuntime {
    persisted: PersistedLockRecord,
    shell_locked: bool,
    screen_blanked: bool,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    screen_use: ScreenUse,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    call_active: bool,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    talk_in_progress: bool,
    /// Whether the machine has a panel, a device pack's screen or a desktop login. `None` until the kernel has looked.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    own_screen: Option<bool>,
    failed_attempts: u32,
    locked_until_ms: Option<u64>,
    locked_since_ms: Option<u64>,
    /// Plain pause reason while "Hey phone" is turned on but cannot listen.
    hey_phone_status: Option<String>,
    /// When the last lock ended. A lock can begin and end while the auto-lock loop looks elsewhere.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    unlocked_at: Option<tokio::time::Instant>,
}

impl LockRuntime {
    /// Notes the end of a lock, once neither Chariox nor the shell holds it.
    fn note_unlocked(&mut self) {
        if self.persisted.chariox_locked || self.shell_locked {
            return;
        }
        #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
        if self.locked_since_ms.is_some() {
            self.unlocked_at = Some(tokio::time::Instant::now());
        }
        self.locked_since_ms = None;
    }

    /// Whether nobody uses the screen, so the auto-lock time runs. A screen whose use is unknown counts as unused: it
    /// must lock rather than stay open. A machine without a kiosk session counts from its dark screen only; there the
    /// app's own page counts the time without input.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    fn unused(&self) -> bool {
        !self.call_active
            && !self.talk_in_progress
            && (self.screen_blanked
                || matches!(self.screen_use, ScreenUse::Idle { .. } | ScreenUse::Unknown))
    }

    /// Whether this machine has a screen on which a person can open the lock again. A server has none, and a lock
    /// there would only refuse the machine's own requests.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    fn has_screen(&self) -> bool {
        self.own_screen == Some(true) || self.screen_use != ScreenUse::NoKiosk
    }
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TalkStopSource {
    #[default]
    Button,
    Power,
    DarkScreen,
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
impl TalkStopSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Button => "button",
            Self::Power => "power",
            Self::DarkScreen => "dark_screen",
        }
    }
}

/// Single watched state for kiosk / UI talk key presses and stops (`cal1` 1023255):
/// - `newest_press` (`N`): monotonic `CLOCK_BOOTTIME` ms of the newest double-press or tap; never cleared.
/// - `ended_up_to` (`E`): monotonic `CLOCK_BOOTTIME` ms; every talk with start `S <= E` has ended.
/// - `end_source`: source of the latest advancement of `ended_up_to`.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TalkKeySignal {
    pub newest_press: Option<u64>,
    pub ended_up_to: u64,
    pub end_source: TalkStopSource,
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
impl TalkKeySignal {
    /// Returns a pending new press `N` strictly newer than `last_taken` and not already ended (`N > E`).
    pub fn pending_press(&self, last_taken: u64) -> Option<u64> {
        self.newest_press
            .filter(|&n| n > last_taken && n > self.ended_up_to)
    }

    /// True when a talk started at `started_ms` (`S`) has been ended by `E >= S`.
    pub fn ended_talk(&self, started_ms: u64) -> bool {
        self.ended_up_to >= started_ms
    }
}

/// Monotonic ownership token for the lock/unlocked Talk display slot.
/// Only the owner whose token is currently active may update or clear `talk`, so "Hey phone" can
/// never clear a Talk shown by double press or a tap (no timers, no stale flags).
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TalkDisplayToken(u64);

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
fn is_talk_in_progress(talk: Option<&crate::local::LockTalk>) -> bool {
    talk.is_some_and(|talk| {
        matches!(
            talk.state,
            crate::local::LockTalkState::Listening
                | crate::local::LockTalkState::Understanding
                | crate::local::LockTalkState::Heard
                | crate::local::LockTalkState::Thinking
                | crate::local::LockTalkState::Answering
        )
    })
}

struct LockInner {
    state_path: PathBuf,
    spoken_turns: super::spoken_turns::SpokenTurns,
    /// Turns on the locked phone whose speaker passed the owner-voice check (or ran on a phone without a PIN).
    /// They carry unlocked conversation rights for mail, SMS, calls and Apps while Vault and payments stay person-only.
    voice_unlocked_turns: Mutex<std::collections::HashSet<String>>,
    runtime: Mutex<LockRuntime>,
    /// Held while the state is written, so that the file always ends with the newest state.
    saving: Mutex<()>,
    policy_changes: tokio::sync::watch::Sender<u64>,
    hey_phone_changes: tokio::sync::watch::Sender<u64>,
    lock_changes: tokio::sync::watch::Sender<bool>,
    pin_wait_cancelled: tokio::sync::watch::Sender<u64>,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    talk_signal: tokio::sync::watch::Sender<TalkKeySignal>,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    taken_talk_press: std::sync::atomic::AtomicU64,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    last_talk_started_ms: std::sync::atomic::AtomicU64,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    talk: Mutex<(u64, Option<crate::local::LockTalk>)>,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    next_talk_owner: std::sync::atomic::AtomicU64,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    last_talk_ended_at: Mutex<Option<std::time::Instant>>,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    lock_after_dark_talk_stop: std::sync::atomic::AtomicBool,
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    talk_started_seq: std::sync::atomic::AtomicU64,
}

#[derive(Clone)]
pub struct LockController(Arc<LockInner>);

impl LockController {
    pub fn new(state_path: PathBuf) -> Self {
        let persisted = load_persisted(&state_path);
        let initially_locked = persisted.chariox_locked;
        let (policy_changes, _) = tokio::sync::watch::channel(0u64);
        let (hey_phone_changes, _) = tokio::sync::watch::channel(0u64);
        let (lock_changes, _) = tokio::sync::watch::channel(initially_locked);
        let (pin_wait_cancelled, _) = tokio::sync::watch::channel(0u64);
        Self(Arc::new(LockInner {
            spoken_turns: super::spoken_turns::SpokenTurns::load(
                state_path.with_file_name("spoken-turns"),
            ),
            voice_unlocked_turns: Mutex::new(std::collections::HashSet::new()),
            state_path,
            runtime: Mutex::new(LockRuntime {
                persisted,
                shell_locked: false,
                screen_blanked: false,
                #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
                screen_use: ScreenUse::default(),
                #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
                call_active: false,
                #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
                talk_in_progress: false,
                #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
                own_screen: None,
                failed_attempts: 0,
                locked_until_ms: None,
                locked_since_ms: initially_locked.then(crate::session::unix_epoch_ms),
                hey_phone_status: None,
                #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
                unlocked_at: None,
            }),
            saving: Mutex::new(()),
            policy_changes,
            hey_phone_changes,
            lock_changes,
            pin_wait_cancelled,
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            talk_signal: tokio::sync::watch::channel(TalkKeySignal::default()).0,
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            taken_talk_press: std::sync::atomic::AtomicU64::new(0),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            last_talk_started_ms: std::sync::atomic::AtomicU64::new(0),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            talk: Mutex::new((0, None)),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            next_talk_owner: std::sync::atomic::AtomicU64::new(1),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            last_talk_ended_at: Mutex::new(None),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            lock_after_dark_talk_stop: std::sync::atomic::AtomicBool::new(false),
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            talk_started_seq: std::sync::atomic::AtomicU64::new(0),
        }))
    }

    pub fn spoken_turns(&self) -> &super::spoken_turns::SpokenTurns {
        &self.0.spoken_turns
    }

    /// Marks a prompt turn started after owner-voice verification (or on a phone without a PIN) so that
    /// conversation keeps full unlocked rights (mail, SMS, calls, Apps) while Vault and payments stay person-only.
    pub fn mark_voice_unlocked_turn(&self, prompt_id: &str) {
        let mut turns = self
            .0
            .voice_unlocked_turns
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if turns.len() >= 1_024 {
            turns.clear();
        }
        turns.insert(prompt_id.to_owned());
    }

    pub fn is_voice_unlocked_turn(&self, prompt_id: &str) -> bool {
        self.0
            .voice_unlocked_turns
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(prompt_id)
    }

    pub fn hey_phone_while_locked(&self) -> bool {
        self.lock_runtime().persisted.hey_phone_while_locked == Some(true)
    }

    pub fn set_hey_phone_status(&self, status: Option<String>) -> bool {
        let mut guard = self.lock_runtime();
        if guard.hey_phone_status == status {
            false
        } else {
            guard.hey_phone_status = status;
            true
        }
    }

    /// Single watched channel for talk key presses (`newest_press`) and ends (`ended_up_to`, `end_source`).
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn subscribe_talk_signal(&self) -> tokio::sync::watch::Receiver<TalkKeySignal> {
        self.0.talk_signal.subscribe()
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn talk_signal(&self) -> TalkKeySignal {
        *self.0.talk_signal.borrow()
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn taken_talk_press(&self) -> u64 {
        self.0
            .taken_talk_press
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Records that `listen_to_presses` has taken key/tap press `pressed_ms` so it is no longer pending.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn note_talk_press_taken(&self, pressed_ms: u64) {
        self.0
            .taken_talk_press
            .fetch_max(pressed_ms, std::sync::atomic::Ordering::SeqCst);
        self.0
            .last_talk_started_ms
            .fetch_max(pressed_ms, std::sync::atomic::Ordering::SeqCst);
    }

    /// Allocates a strictly monotonic `CLOCK_BOOTTIME` ms start number `S` for a talk that did not
    /// come from a key press (e.g. `"Hey phone"`), above any prior press or stop watermark.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn begin_unkeyed_talk_start_ms(&self) -> u64 {
        let sig = *self.0.talk_signal.borrow();
        let prev_started = self
            .0
            .last_talk_started_ms
            .load(std::sync::atomic::Ordering::SeqCst);
        let floor = sig
            .newest_press
            .unwrap_or(0)
            .max(sig.ended_up_to)
            .max(prev_started);
        let started = crate::device_interface::since_boot_ms()
            .unwrap_or(1)
            .max(floor.saturating_add(1));
        self.0
            .last_talk_started_ms
            .fetch_max(started, std::sync::atomic::Ordering::SeqCst);
        started
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    fn start_talk_from_tap(&self) -> u64 {
        let floor = self
            .0
            .last_talk_started_ms
            .load(std::sync::atomic::Ordering::SeqCst);
        let now_ms = crate::device_interface::since_boot_ms().unwrap_or(1);
        let mut started = 0u64;
        self.0.talk_signal.send_modify(|sig| {
            let next_n = now_ms
                .max(sig.newest_press.unwrap_or(0).saturating_add(1))
                .max(sig.ended_up_to.saturating_add(1))
                .max(floor.saturating_add(1));
            sig.newest_press = Some(next_n);
            started = next_n;
        });
        self.0
            .last_talk_started_ms
            .fetch_max(started, std::sync::atomic::Ordering::SeqCst);
        started
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    fn record_talk_stop(&self, source: TalkStopSource) {
        let floor = self
            .0
            .last_talk_started_ms
            .load(std::sync::atomic::Ordering::SeqCst);
        let now_ms = crate::device_interface::since_boot_ms().unwrap_or(1);
        self.0.talk_signal.send_modify(|sig| {
            let next_e = now_ms
                .max(sig.ended_up_to.saturating_add(1))
                .max(sig.newest_press.unwrap_or(0))
                .max(floor);
            sig.ended_up_to = next_e;
            sig.end_source = source;
        });
        *self
            .0
            .last_talk_ended_at
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(std::time::Instant::now());
        crate::logging::info_with_fields(
            "voice.press_to_talk",
            "talk stop received",
            serde_json::json!({ "source": source.as_str() }),
        );
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn stop_talk_from_power(&self) {
        self.record_talk_stop(TalkStopSource::Power);
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn talk_in_progress(&self) -> bool {
        is_talk_in_progress(self.talk().as_ref())
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(in crate::device) fn take_lock_after_dark_talk_stop(&self) -> bool {
        self.0
            .lock_after_dark_talk_stop
            .swap(false, std::sync::atomic::Ordering::AcqRel)
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(in crate::device) fn talk_started_seq(&self) -> u64 {
        self.0
            .talk_started_seq
            .load(std::sync::atomic::Ordering::Acquire)
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    fn handle_dark_screen_talk_stop(&self) {
        let had_press = self
            .0
            .talk_signal
            .borrow()
            .pending_press(self.taken_talk_press())
            .is_some();
        if had_press || self.talk().is_some() {
            if !self.is_locked() {
                self.0
                    .lock_after_dark_talk_stop
                    .store(true, std::sync::atomic::Ordering::Release);
            }
            self.apply_kiosk_talk_state(None, true, None);
        }
    }

    /// Seeds initial `N` and `E` seen in `chariox-kiosk-screen.json` at kernel startup before
    /// attaching `notify`, so old pre-restart presses or stops never fire spuriously (F2).
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(crate) fn seed_kiosk_talk_state(&self, pressed_ms: Option<u64>, stop_ms: Option<u64>) {
        let seed_e = stop_ms.unwrap_or(0).max(pressed_ms.unwrap_or(0));
        self.0.talk_signal.send_if_modified(|sig| {
            let mut changed = false;
            if let Some(n) = pressed_ms {
                if sig.newest_press.is_none_or(|prev| n > prev) {
                    sig.newest_press = Some(n);
                    changed = true;
                }
            }
            if seed_e > sig.ended_up_to {
                sig.ended_up_to = seed_e;
                changed = true;
            }
            changed
        });
        if let Some(n) = pressed_ms {
            self.0
                .taken_talk_press
                .fetch_max(n, std::sync::atomic::Ordering::SeqCst);
            self.0
                .last_talk_started_ms
                .fetch_max(n, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Atomically applies one reading of `chariox-kiosk-screen.json` to `talk_signal`.
    /// `newest_press` (`N`) and `ended_up_to` (`E`) advance independently and monotonically;
    /// `None`/`null` never ends anything and never clobbers a newer press (`cal1` 1023255).
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(crate) fn apply_kiosk_talk_state(
        &self,
        pressed_ms: Option<u64>,
        went_dark: bool,
        stop_ms: Option<u64>,
    ) {
        let floor = self
            .0
            .last_talk_started_ms
            .load(std::sync::atomic::Ordering::SeqCst);
        let mut stopped_source: Option<TalkStopSource> = None;
        let mut new_press = false;
        self.0.talk_signal.send_if_modified(|sig| {
            let mut changed = false;
            if let Some(n) = pressed_ms {
                if sig.newest_press.is_none_or(|prev| n > prev) {
                    sig.newest_press = Some(n);
                    new_press = true;
                    changed = true;
                }
            }
            let mut next_e = sig.ended_up_to;
            let mut next_source = None;
            if let Some(e) = stop_ms {
                if e > next_e {
                    next_e = e;
                    next_source = Some(if went_dark {
                        TalkStopSource::DarkScreen
                    } else {
                        TalkStopSource::Power
                    });
                }
            }
            if went_dark && next_source.is_none() {
                let dark_e = crate::device_interface::since_boot_ms()
                    .unwrap_or(1)
                    .max(sig.ended_up_to.saturating_add(1))
                    .max(sig.newest_press.unwrap_or(0))
                    .max(floor);
                next_e = dark_e;
                next_source = Some(TalkStopSource::DarkScreen);
            }
            if let Some(src) = next_source {
                sig.ended_up_to = next_e;
                sig.end_source = src;
                stopped_source = Some(src);
                changed = true;
            }
            changed
        });
        if new_press {
            self.0
                .talk_started_seq
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        if let Some(source) = stopped_source {
            *self
                .0
                .last_talk_ended_at
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(std::time::Instant::now());
            crate::logging::info_with_fields(
                "voice.press_to_talk",
                "talk stop received",
                serde_json::json!({ "source": source.as_str() }),
            );
        }
    }

    /// True while Talk is active, an un-taken Talk press is pending, or Talk ended within `grace`.
    /// Prevents double-press Talk from accidentally locking the screen while letting a later
    /// short power press lock cleanly once Talk has been taken/ended and the grace period elapses.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn talk_active_or_just_ended(&self, grace: std::time::Duration) -> bool {
        if self.talk().is_some() {
            return true;
        }
        let sig = *self.0.talk_signal.borrow();
        if sig.pending_press(self.taken_talk_press()).is_some() {
            return true;
        }
        self.0
            .last_talk_ended_at
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_some_and(|ended_at| ended_at.elapsed() < grace)
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn talk(&self) -> Option<crate::local::LockTalk> {
        self.0
            .talk
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .1
            .clone()
    }

    /// Claims monotonic ownership of the Talk display slot; any earlier owner's updates or clears
    /// immediately become structural no-ops.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn claim_talk_display(&self) -> TalkDisplayToken {
        let id = self
            .0
            .next_talk_owner
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut known = self
            .0
            .talk
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        known.0 = id;
        TalkDisplayToken(id)
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn owns_talk_display(&self, owner: TalkDisplayToken) -> bool {
        self.0
            .talk
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .0
            == owner.0
    }

    /// Runs `action` while holding the Talk display ownership lock ONLY if `owner` is still the
    /// active display owner, so checking ownership and writing external kiosk state happen in one
    /// atomic step without racing a newer claim.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn with_talk_owner(&self, owner: TalkDisplayToken, action: impl FnOnce() -> bool) -> bool {
        let known = self
            .0
            .talk
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if known.0 != owner.0 {
            return false;
        }
        action()
    }

    /// Updates or clears the Talk display ONLY if `owner` is still the active display owner.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn set_talk_for(
        &self,
        owner: TalkDisplayToken,
        talk: Option<crate::local::LockTalk>,
    ) -> bool {
        let mut known = self
            .0
            .talk
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if known.0 != owner.0 {
            return false;
        }
        let started = known.1.is_none() && talk.is_some();
        let ended = known.1.is_some() && talk.is_none();
        let changed = known.1 != talk;
        known.1 = talk;
        // Update `runtime.talk_in_progress` while still holding `self.0.talk` so concurrent
        // `set_talk_for` callers serialize strictly and can never invert the flag (`cal1` small #3).
        {
            let mut runtime = self.lock_runtime();
            runtime.talk_in_progress = is_talk_in_progress(known.1.as_ref());
        }
        drop(known);
        if started {
            self.0
                .talk_started_seq
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        if ended {
            *self
                .0
                .last_talk_ended_at
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(std::time::Instant::now());
        }
        changed
    }

    /// The agent focused on this device's own screen.
    pub fn talk_to(&self) -> Option<crate::local::LockTalkAgent> {
        self.lock_runtime().persisted.focused_agent.clone()
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn talks_while_locked(&self) -> bool {
        self.lock_runtime().persisted.talk_while_locked == Some(true)
    }

    /// Returns whether the lock screen has something new to show.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn set_talk(&self, talk: Option<crate::local::LockTalk>) -> bool {
        let owner = self.claim_talk_display();
        self.set_talk_for(owner, talk)
    }

    /// Clears a lock-screen Talk card on unlock without stealing `talk_owner` from an active
    /// `Listening` session (Row 3150: unlocking while listening keeps the session and words alive).
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    fn clear_talk_on_unlock(&self) {
        let mut known = self
            .0
            .talk
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if known
            .1
            .as_ref()
            .is_some_and(|talk| talk.state == crate::local::LockTalkState::Listening)
        {
            return;
        }
        let ended = known.1.take().is_some();
        {
            let mut runtime = self.lock_runtime();
            runtime.talk_in_progress = is_talk_in_progress(known.1.as_ref());
        }
        drop(known);
        if ended {
            *self
                .0
                .last_talk_ended_at
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(std::time::Instant::now());
        }
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn subscribe_policy_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.0.policy_changes.subscribe()
    }

    pub fn subscribe_hey_phone_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.0.hey_phone_changes.subscribe()
    }

    pub fn subscribe_lock_changes(&self) -> tokio::sync::watch::Receiver<bool> {
        self.0.lock_changes.subscribe()
    }

    pub fn subscribe_pin_wait_cancelled(&self) -> tokio::sync::watch::Receiver<u64> {
        self.0.pin_wait_cancelled.subscribe()
    }

    pub fn cancel_pin_wait(&self) {
        self.0
            .pin_wait_cancelled
            .send_modify(|seq| *seq = seq.wrapping_add(1));
    }

    fn notify_state_change(&self) {
        let locked = self.is_locked();
        self.0.lock_changes.send_if_modified(|current| {
            if *current == locked {
                false
            } else {
                *current = locked;
                true
            }
        });
        self.0
            .policy_changes
            .send_modify(|seq| *seq = seq.wrapping_add(1));
    }

    pub fn is_locked(&self) -> bool {
        let guard = self.lock_runtime();
        guard.persisted.chariox_locked || guard.shell_locked
    }

    pub fn locked_since_ms(&self) -> Option<u64> {
        self.lock_runtime().locked_since_ms
    }

    pub fn is_pin_configured(&self) -> bool {
        self.lock_runtime().persisted.pin_configured()
    }

    /// What a refused request of the locked screen says.
    pub fn locked_message(&self) -> &'static str {
        if self.lock_runtime().persisted.pin_configured() {
            "This device is locked. Enter your PIN to unlock."
        } else {
            "This device is locked. Swipe up on its screen to unlock."
        }
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn is_screen_blanked(&self) -> bool {
        self.lock_runtime().screen_blanked
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn auto_lock_secs(&self) -> Option<u64> {
        self.lock_runtime().persisted.auto_lock_secs
    }

    pub fn record_screen_thumbprint(&self, thumbprint: &str) {
        let trimmed = thumbprint.trim();
        if trimmed.is_empty() {
            return;
        }
        {
            let mut guard = self.lock_runtime();
            if guard.persisted.screen_thumbprints.contains(trimmed) {
                return;
            }
            while guard.persisted.screen_thumbprints.len() >= MAX_RECORDED_SCREEN_THUMBPRINTS {
                let Some(first) = guard.persisted.screen_thumbprints.iter().next().cloned() else {
                    break;
                };
                guard.persisted.screen_thumbprints.remove(&first);
            }
            guard
                .persisted
                .screen_thumbprints
                .insert(trimmed.to_owned());
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let controller = self.clone();
            handle.spawn_blocking(move || {
                let _ = controller.save();
            });
        } else {
            let _ = self.save();
        }
    }

    pub fn is_screen_thumbprint(&self, thumbprint: &str) -> bool {
        self.lock_runtime()
            .persisted
            .screen_thumbprints
            .contains(thumbprint.trim())
    }

    pub fn snapshot(&self) -> LockState {
        let now_ms = crate::session::unix_epoch_ms();
        let guard = self.lock_runtime();
        snapshot_from(&guard, now_ms)
    }

    pub fn set_shell_observation(
        &self,
        shell_locked: Option<bool>,
        screen_blanked: Option<bool>,
    ) -> bool {
        self.set_shell_observation_from_probe(shell_locked, screen_blanked, None)
    }

    pub(in crate::device) fn set_shell_observation_from_probe(
        &self,
        shell_locked: Option<bool>,
        screen_blanked: Option<bool>,
        talk_seq_before_probe: Option<u64>,
    ) -> bool {
        #[cfg(any(not(target_os = "linux"), chariox_device_unsupported))]
        let _ = talk_seq_before_probe;
        let mut guard = self.lock_runtime();
        let mut changed = false;
        if let Some(locked) = shell_locked {
            if guard.shell_locked != locked {
                let was_locked = guard.persisted.chariox_locked || guard.shell_locked;
                guard.shell_locked = locked;
                let now_locked = guard.persisted.chariox_locked || guard.shell_locked;
                if now_locked && !was_locked {
                    guard.locked_since_ms = Some(crate::session::unix_epoch_ms());
                }
                guard.note_unlocked();
                changed = true;
            }
        }
        #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
        let mut went_dark = false;
        #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
        let kiosk_file_active = matches!(
            guard.screen_use,
            ScreenUse::InUse { .. } | ScreenUse::Idle { .. }
        );
        if let Some(blanked) = screen_blanked {
            if guard.screen_blanked != blanked {
                #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
                {
                    went_dark = blanked && !guard.screen_blanked;
                }
                guard.screen_blanked = blanked;
                changed = true;
            }
        }
        drop(guard);
        #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
        {
            // When the kiosk screen state file is active, watch_kiosk_screen_state already
            // reports dark transitions synchronously; a slower hardware/D-Bus probe must not
            // kill a Talk started by a double-press on a lit locked phone. On non-kiosk hosts,
            // bind each probe to the Talk generation that existed before the probe started.
            let probe_matches_talk =
                talk_seq_before_probe.is_none_or(|before| self.talk_started_seq() == before);
            if went_dark && !kiosk_file_active && probe_matches_talk {
                self.handle_dark_screen_talk_stop();
            }
        }
        #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
        if changed && !self.is_locked() {
            self.clear_talk_on_unlock();
        }
        if changed {
            self.notify_state_change();
        }
        changed
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    fn set_screen_use(&self, screen_use: ScreenUse) {
        let known = &mut self.lock_runtime().screen_use;
        // A kiosk session that ran here and whose file is gone cannot say that the screen is in use.
        *known = match screen_use {
            ScreenUse::NoKiosk if *known != ScreenUse::NoKiosk => ScreenUse::Unknown,
            seen => seen,
        };
    }

    /// Takes in whether the machine has a screen; `None` when logind could not say, which keeps the last answer.
    /// A lock saved on a machine that turns out to have no screen is released at the first look, as nobody could
    /// swipe it open there. One with a PIN stays: the PIN opens it from anywhere. Returns whether it released a lock.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub async fn set_own_screen(&self, seen: Option<bool>) -> bool {
        let to_save = {
            let mut guard = self.lock_runtime();
            let first_look = guard.own_screen.is_none();
            guard.own_screen = Some(seen.or(guard.own_screen).unwrap_or(false));
            if !first_look
                || guard.has_screen()
                || guard.persisted.pin_configured()
                || !guard.persisted.chariox_locked
            {
                return false;
            }
            guard.persisted.chariox_locked = false;
            if !guard.shell_locked {
                guard.locked_since_ms = None;
            }
            guard.persisted.clone()
        };
        let path = self.0.state_path.clone();
        let _ = tokio::task::spawn_blocking(move || save_persisted(&path, &to_save)).await;
        self.notify_state_change();
        true
    }

    /// Whether the person uses Chariox on this machine's own screen, as on a phone.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn has_own_screen(&self) -> bool {
        self.lock_runtime().screen_use != ScreenUse::NoKiosk
    }

    #[cfg(all(
        any(test, feature = "test-support"),
        target_os = "linux",
        not(chariox_device_unsupported)
    ))]
    pub fn set_own_screen_for_test(&self) {
        self.set_screen_use(ScreenUse::Idle { uses: 1 });
    }

    /// An open phone call keeps the device from locking itself, however long it takes.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn set_call_active(&self, active: bool) {
        let changed = {
            let mut guard = self.lock_runtime();
            std::mem::replace(&mut guard.call_active, active) != active
        };
        if changed {
            self.notify_state_change();
        }
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub async fn lock_from_auto_timer(&self) -> bool {
        if self.talk_in_progress() {
            return false;
        }
        {
            let mut guard = self.lock_runtime();
            if !guard.unused() || guard.persisted.chariox_locked {
                return false;
            }
            guard.persisted.chariox_locked = true;
            guard
                .locked_since_ms
                .get_or_insert_with(crate::session::unix_epoch_ms);
        }
        let _ = self.persist().await;
        self.notify_state_change();
        true
    }

    /// Engages Chariox's screen lock immediately on a hardware power-button short press or logind
    /// `PrepareForSleep(true)` transition, whether or not a PIN is configured. No-op when already
    /// locked, and on a machine without a screen.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub async fn lock_from_power_or_sleep(&self) -> bool {
        {
            let mut guard = self.lock_runtime();
            if guard.persisted.chariox_locked || !guard.has_screen() {
                return false;
            }
            guard.persisted.chariox_locked = true;
            guard
                .locked_since_ms
                .get_or_insert_with(crate::session::unix_epoch_ms);
        }
        let _ = self.persist().await;
        self.notify_state_change();
        true
    }

    pub async fn run_command(
        &self,
        command: LockCommand,
        shell_locked_refresh: Option<(bool, bool)>,
        lock_shell_fallback: impl std::future::Future<Output = bool>,
    ) -> Result<LockState, DaemonError> {
        if let Some((shell_locked, screen_blanked)) = shell_locked_refresh {
            self.set_shell_observation(Some(shell_locked), Some(screen_blanked));
        }
        match command {
            // The router moves the sound; the lock itself stays as it is.
            LockCommand::Status | LockCommand::PauseSound | LockCommand::ResumeSound => {
                Ok(self.snapshot())
            }
            LockCommand::Talk { on } => {
                if !on {
                    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
                    let waiting_for_pin = self.talk().is_some_and(|talk| {
                        talk.state == crate::local::LockTalkState::WaitsForUnlock
                    });
                    #[cfg(any(not(target_os = "linux"), chariox_device_unsupported))]
                    let waiting_for_pin = false;
                    self.cancel_pin_wait();
                    if !waiting_for_pin {
                        #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
                        self.record_talk_stop(TalkStopSource::Button);
                    }
                } else {
                    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
                    let _ = self.start_talk_from_tap();
                }
                Ok(self.snapshot())
            }
            LockCommand::TalkTo { agent } => {
                {
                    let mut guard = self.lock_runtime();
                    if guard.persisted.chariox_locked || guard.shell_locked {
                        return Err(DaemonError::MachineRequest {
                            code: "device_locked".into(),
                            message: "Unlock the phone to change focus.".into(),
                        });
                    }
                    if guard.persisted.focused_agent == agent {
                        drop(guard);
                        return Ok(self.snapshot());
                    }
                    guard.persisted.focused_agent = agent;
                }
                self.persist().await?;
                self.notify_state_change();
                Ok(self.snapshot())
            }
            LockCommand::SetTalkWhileLocked { on } => {
                {
                    let mut guard = self.lock_runtime();
                    guard.persisted.talk_while_locked = Some(on);
                }
                self.persist().await?;
                self.notify_state_change();
                Ok(self.snapshot())
            }
            LockCommand::SetHeyPhoneWhileLocked { on } => {
                {
                    let mut guard = self.lock_runtime();
                    guard.persisted.hey_phone_while_locked = Some(on);
                    if !on {
                        guard.hey_phone_status = None;
                    }
                }
                self.persist().await?;
                self.0
                    .hey_phone_changes
                    .send_modify(|seq| *seq = seq.wrapping_add(1));
                self.notify_state_change();
                Ok(self.snapshot())
            }
            LockCommand::Lock => {
                {
                    let mut guard = self.lock_runtime();
                    guard.persisted.chariox_locked = true;
                    guard
                        .locked_since_ms
                        .get_or_insert_with(crate::session::unix_epoch_ms);
                }
                self.persist().await?;
                self.notify_state_change();
                // Best-effort also lock desktop shell if running, without failing if absent.
                if lock_shell_fallback.await {
                    self.set_shell_observation(Some(true), None);
                }
                Ok(self.snapshot())
            }
            LockCommand::Unlock { pin } => {
                let now_ms = crate::session::unix_epoch_ms();
                let pin_creds = {
                    let guard = self.lock_runtime();
                    if guard.persisted.pin_configured() {
                        check_backoff(&guard, now_ms)?;
                        Some((
                            guard.persisted.pin_salt_b64.clone().unwrap_or_default(),
                            guard.persisted.pin_hash_b64.clone().unwrap_or_default(),
                        ))
                    } else {
                        None
                    }
                };
                if let Some((salt_b64, hash_b64)) = pin_creds {
                    let matched = verify_pin_async(pin, salt_b64, hash_b64).await?;
                    if !matched {
                        return Err(self.record_wrong_pin());
                    }
                }
                let (changed, shell_locked, pin_configured) = {
                    let mut guard = self.lock_runtime();
                    let pin_configured = guard.persisted.pin_configured();
                    let changed = guard.persisted.chariox_locked || pin_configured;
                    guard.persisted.chariox_locked = false;
                    guard.note_unlocked();
                    guard.failed_attempts = 0;
                    guard.locked_until_ms = None;
                    (changed, guard.shell_locked, pin_configured)
                };
                if changed {
                    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
                    if !shell_locked {
                        self.clear_talk_on_unlock();
                    }
                    self.persist().await?;
                    self.notify_state_change();
                }
                if shell_locked && !pin_configured {
                    return Err(DaemonError::MachineRequest {
                        code: "shell_lock_active".into(),
                        message: "This device is locked by the phone shell. Unlock it on the device screen.".into(),
                    });
                }
                Ok(self.snapshot())
            }
            LockCommand::SetPin {
                current_pin,
                new_pin,
            } => {
                validate_pin_format(&new_pin)?;
                let now_ms = crate::session::unix_epoch_ms();
                let existing = {
                    let guard = self.lock_runtime();
                    if guard.persisted.pin_configured() {
                        check_backoff(&guard, now_ms)?;
                        Some((
                            guard.persisted.pin_salt_b64.clone().unwrap_or_default(),
                            guard.persisted.pin_hash_b64.clone().unwrap_or_default(),
                        ))
                    } else {
                        None
                    }
                };
                if let Some((salt_b64, hash_b64)) = existing {
                    let Some(current) = current_pin else {
                        return Err(DaemonError::MachineRequest {
                            code: "current_pin_required".into(),
                            message: "Enter your current PIN to change it.".into(),
                        });
                    };
                    if !verify_pin_async(current, salt_b64, hash_b64).await? {
                        return Err(self.record_wrong_pin());
                    }
                }
                let new_pin_len = new_pin.expose_secret().len().min(u8::MAX as usize) as u8;
                let (new_salt_b64, new_hash_b64) = hash_pin_async(new_pin).await?;
                {
                    let mut guard = self.lock_runtime();
                    guard.persisted.pin_salt_b64 = Some(new_salt_b64);
                    guard.persisted.pin_hash_b64 = Some(new_hash_b64);
                    guard.persisted.pin_length = Some(new_pin_len);
                    guard.failed_attempts = 0;
                    guard.locked_until_ms = None;
                }
                self.persist().await?;
                self.notify_state_change();
                Ok(self.snapshot())
            }
            LockCommand::ClearPin { current_pin } => {
                let now_ms = crate::session::unix_epoch_ms();
                let (salt_b64, hash_b64) = {
                    let guard = self.lock_runtime();
                    if !guard.persisted.pin_configured() {
                        return Ok(snapshot_from(&guard, now_ms));
                    }
                    check_backoff(&guard, now_ms)?;
                    (
                        guard.persisted.pin_salt_b64.clone().unwrap_or_default(),
                        guard.persisted.pin_hash_b64.clone().unwrap_or_default(),
                    )
                };
                if !verify_pin_async(current_pin, salt_b64, hash_b64).await? {
                    return Err(self.record_wrong_pin());
                }
                {
                    let mut guard = self.lock_runtime();
                    guard.persisted.pin_salt_b64 = None;
                    guard.persisted.pin_hash_b64 = None;
                    guard.persisted.pin_length = None;
                    guard.persisted.chariox_locked = false;
                    guard.note_unlocked();
                    guard.failed_attempts = 0;
                    guard.locked_until_ms = None;
                }
                #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
                if !self.is_locked() {
                    self.clear_talk_on_unlock();
                }
                self.persist().await?;
                self.notify_state_change();
                Ok(self.snapshot())
            }
            LockCommand::SetAutoLock { seconds } => {
                let normalized = match seconds {
                    None | Some(0) => None,
                    Some(secs) if (MIN_AUTO_LOCK_SECS..=MAX_AUTO_LOCK_SECS).contains(&secs) => {
                        Some(secs)
                    }
                    Some(_) => {
                        return Err(DaemonError::MachineRequest {
                            code: "invalid_auto_lock_timeout".into(),
                            message: format!(
                                "Auto-lock timeout must be between {MIN_AUTO_LOCK_SECS} and {MAX_AUTO_LOCK_SECS} seconds, or omitted to disable."
                            ),
                        });
                    }
                };
                {
                    let mut guard = self.lock_runtime();
                    guard.persisted.auto_lock_secs = normalized;
                }
                self.persist().await?;
                self.notify_state_change();
                Ok(self.snapshot())
            }
        }
    }

    /// Checks the PIN of the person at this device for something other than the lock itself. Wrong
    /// tries count together with those of the lock screen.
    pub async fn confirm_pin(&self, pin: DevicePin) -> Result<(), DaemonError> {
        let (salt_b64, hash_b64) = {
            let guard = self.lock_runtime();
            check_backoff(&guard, crate::session::unix_epoch_ms())?;
            let (Some(salt), Some(hash)) = (
                guard.persisted.pin_salt_b64.clone(),
                guard.persisted.pin_hash_b64.clone(),
            ) else {
                return Err(DaemonError::MachineRequest {
                    code: "pin_not_set".into(),
                    message: "Set a PIN for the lock screen first.".into(),
                });
            };
            (salt, hash)
        };
        if !verify_pin_async(pin, salt_b64, hash_b64).await? {
            return Err(self.record_wrong_pin());
        }
        let mut guard = self.lock_runtime();
        guard.failed_attempts = 0;
        guard.locked_until_ms = None;
        Ok(())
    }

    fn record_wrong_pin(&self) -> DaemonError {
        let now_ms = crate::session::unix_epoch_ms();
        let mut guard = self.lock_runtime();
        guard.failed_attempts = guard.failed_attempts.saturating_add(1);
        let delay_ms = backoff_ms_for_attempts(guard.failed_attempts);
        if delay_ms > 0 {
            guard.locked_until_ms = Some(now_ms.saturating_add(delay_ms));
            let wait_secs = delay_ms.div_ceil(1000);
            return DaemonError::MachineRequest {
                code: "pin_rate_limited".into(),
                message: format!(
                    "Incorrect PIN. Too many attempts; wait {wait_secs} seconds and try again."
                ),
            };
        }
        DaemonError::MachineRequest {
            code: "pin_incorrect".into(),
            message: "Incorrect PIN. Try again.".into(),
        }
    }

    /// Writes the state as it is when the write begins, not as it was when it was asked for.
    fn save(&self) -> Result<(), DaemonError> {
        let _saving = self.0.saving.lock().unwrap_or_else(PoisonError::into_inner);
        let record = self.lock_runtime().persisted.clone();
        save_persisted(&self.0.state_path, &record)
    }

    async fn persist(&self) -> Result<(), DaemonError> {
        let controller = self.clone();
        tokio::task::spawn_blocking(move || controller.save())
            .await
            .map_err(|error| DaemonError::MachineRequest {
                code: "lock_state_failed".into(),
                message: format!("Could not save device lock state: {error}"),
            })?
    }

    fn lock_runtime(&self) -> std::sync::MutexGuard<'_, LockRuntime> {
        self.0
            .runtime
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn snapshot_from(guard: &LockRuntime, now_ms: u64) -> LockState {
    let retry_after_ms = guard
        .locked_until_ms
        .and_then(|until| until.checked_sub(now_ms))
        .filter(|remaining| *remaining > 0);
    let chariox_locked = guard.persisted.chariox_locked;
    let shell_locked = guard.shell_locked;
    LockState {
        pin_configured: guard.persisted.pin_configured(),
        pin_length: guard
            .persisted
            .pin_configured()
            .then_some(guard.persisted.pin_length)
            .flatten(),
        locked: chariox_locked || shell_locked,
        chariox_locked,
        shell_locked,
        screen_blanked: guard.screen_blanked,
        auto_lock_secs: guard.persisted.auto_lock_secs,
        failed_attempts: guard.failed_attempts,
        retry_after_ms,
        enforced_for_client: false,
        notifications: Vec::new(),
        do_not_disturb: false,
        cards: Vec::new(),
        sound: None,
        talk: None,
        talk_to: None,
        talk_while_locked: guard.persisted.talk_while_locked,
        hey_phone_while_locked: guard.persisted.hey_phone_while_locked,
        hey_phone_status: guard.hey_phone_status.clone(),
    }
}

fn check_backoff(guard: &LockRuntime, now_ms: u64) -> Result<(), DaemonError> {
    if let Some(until) = guard.locked_until_ms {
        if let Some(remaining) = until.checked_sub(now_ms).filter(|ms| *ms > 0) {
            let wait_secs = remaining.div_ceil(1000);
            return Err(DaemonError::MachineRequest {
                code: "pin_rate_limited".into(),
                message: format!("Too many wrong PINs. Wait {wait_secs} seconds and try again."),
            });
        }
    }
    Ok(())
}

fn backoff_ms_for_attempts(attempts: u32) -> u64 {
    match attempts {
        0..=2 => 0,
        3 => 5_000,
        4 => 15_000,
        5 => 30_000,
        _ => 60_000,
    }
}

fn validate_pin_format(pin: &DevicePin) -> Result<(), DaemonError> {
    let text = pin.expose_secret();
    if text.len() < PIN_MIN_LEN
        || text.len() > PIN_MAX_LEN
        || !text.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(DaemonError::MachineRequest {
            code: "pin_invalid".into(),
            message: format!(
                "Choose a numeric PIN between {PIN_MIN_LEN} and {PIN_MAX_LEN} digits."
            ),
        });
    }
    Ok(())
}

fn derive_pin_hash(pin: &str, salt: &[u8]) -> Result<Zeroizing<[u8; PIN_HASH_LEN]>, DaemonError> {
    let params = Params::new(
        ARGON2_MEMORY_KIB,
        ARGON2_ITERATIONS,
        ARGON2_PARALLELISM,
        Some(PIN_HASH_LEN),
    )
    .map_err(|error| DaemonError::MachineRequest {
        code: "lock_state_failed".into(),
        message: format!("PIN hashing parameters failed: {error}"),
    })?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = Zeroizing::new([0u8; PIN_HASH_LEN]);
    argon2
        .hash_password_into(pin.as_bytes(), salt, out.as_mut())
        .map_err(|error| DaemonError::MachineRequest {
            code: "lock_state_failed".into(),
            message: format!("Could not hash PIN: {error}"),
        })?;
    Ok(out)
}

async fn hash_pin_async(pin: DevicePin) -> Result<(String, String), DaemonError> {
    tokio::task::spawn_blocking(move || {
        let mut salt = [0u8; PIN_SALT_LEN];
        rand::rngs::OsRng.fill_bytes(&mut salt);
        let digest = derive_pin_hash(pin.expose_secret(), &salt)?;
        let engine = base64::engine::general_purpose::STANDARD;
        Ok((engine.encode(salt), engine.encode(digest.as_ref())))
    })
    .await
    .map_err(|error| DaemonError::MachineRequest {
        code: "lock_state_failed".into(),
        message: format!("PIN hashing task failed: {error}"),
    })?
}

async fn verify_pin_async(
    pin: DevicePin,
    salt_b64: String,
    expected_hash_b64: String,
) -> Result<bool, DaemonError> {
    tokio::task::spawn_blocking(move || {
        let engine = base64::engine::general_purpose::STANDARD;
        let Ok(salt) = engine.decode(salt_b64.as_bytes()) else {
            return Ok(false);
        };
        let Ok(expected) = engine.decode(expected_hash_b64.as_bytes()) else {
            return Ok(false);
        };
        let derived = derive_pin_hash(pin.expose_secret(), &salt)?;
        Ok(constant_time_eq(derived.as_ref(), &expected))
    })
    .await
    .map_err(|error| DaemonError::MachineRequest {
        code: "lock_state_failed".into(),
        message: format!("PIN verification task failed: {error}"),
    })?
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&a, &b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    std::hint::black_box(diff) == 0
}

fn load_persisted(path: &Path) -> PersistedLockRecord {
    let Ok(bytes) = std::fs::read(path) else {
        return PersistedLockRecord::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn save_persisted(path: &Path, record: &PersistedLockRecord) -> Result<(), DaemonError> {
    let Some(parent) = path.parent() else {
        return Err(DaemonError::MachineRequest {
            code: "lock_state_failed".into(),
            message: "Device lock state path has no parent directory.".into(),
        });
    };
    std::fs::create_dir_all(parent).map_err(|error| DaemonError::MachineRequest {
        code: "lock_state_failed".into(),
        message: format!("Could not create device lock state directory: {error}"),
    })?;
    let bytes = serde_json::to_vec_pretty(record).map_err(|error| DaemonError::MachineRequest {
        code: "lock_state_failed".into(),
        message: format!("Could not serialize device lock state: {error}"),
    })?;
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    std::fs::write(&tmp, &bytes).map_err(|error| DaemonError::MachineRequest {
        code: "lock_state_failed".into(),
        message: format!("Could not write device lock state: {error}"),
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).map_err(|error| DaemonError::MachineRequest {
        code: "lock_state_failed".into(),
        message: format!("Could not finalize device lock state: {error}"),
    })?;
    Ok(())
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub fn reconcile_auto_lock_deadline(
    unused_since: Option<tokio::time::Instant>,
    is_locked: bool,
    auto_lock_secs: Option<u64>,
) -> Option<tokio::time::Instant> {
    if is_locked {
        return None;
    }
    let since = unused_since?;
    let secs = auto_lock_secs?;
    Some(since + std::time::Duration::from_secs(secs))
}

/// Since when nobody has used the unlocked screen. Every use, and every hold that ends, starts the full time again.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[derive(Default)]
struct UnusedSince {
    since: Option<tokio::time::Instant>,
    screen_use: ScreenUse,
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
impl UnusedSince {
    fn follow(&mut self, controller: &LockController) -> Option<tokio::time::Instant> {
        let (unused, screen_use, unlocked_at) = {
            let guard = controller.lock_runtime();
            let locked = guard.persisted.chariox_locked || guard.shell_locked;
            (
                !locked && guard.unused(),
                guard.screen_use,
                guard.unlocked_at,
            )
        };
        if !unused || screen_use != self.screen_use {
            self.since = None;
        }
        self.screen_use = screen_use;
        if unused {
            let since = self.since.unwrap_or_else(tokio::time::Instant::now);
            self.since = Some(unlocked_at.map_or(since, |unlocked| since.max(unlocked)));
        }
        self.since
    }
}

// Only the Linux device module (`device/mod.rs`) has the buses this needs; see src/lib.rs.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub mod linux {
    use super::super::{
        display, log_debug, log_info, signals, uncached, Bus, DeviceEnvironment, Tell, LOGIND,
    };
    use super::{LockController, ScreenUse};
    use std::path::Path;
    use zbus::zvariant::OwnedObjectPath;
    use zbus::Connection;

    pub const SCREENSAVER: (&str, &str) = ("org.gnome.ScreenSaver", "ScreenSaver");

    pub static LOGIND_WATCHED: [signals::Watched; 1] = [signals::Watched {
        service: (LOGIND, "logind"),
        objects: signals::Place::Under("/org/freedesktop/login1"),
        properties: &[(
            "org.freedesktop.login1.Session",
            &["LockedHint", "Active", "Type"],
        )],
        levels: &[],
        signals: &[
            ("org.freedesktop.login1.Session", "Lock"),
            ("org.freedesktop.login1.Session", "Unlock"),
            ("org.freedesktop.login1.Manager", "SessionNew"),
            ("org.freedesktop.login1.Manager", "SessionRemoved"),
            ("org.freedesktop.login1.Manager", "PrepareForSleep"),
        ],
        object_manager: None,
    }];

    pub static SCREENSAVER_WATCHED: [signals::Watched; 1] = [signals::Watched {
        service: SCREENSAVER,
        objects: signals::Place::At("/org/gnome/ScreenSaver"),
        properties: &[],
        levels: &[],
        signals: &[("org.gnome.ScreenSaver", "ActiveChanged")],
        object_manager: None,
    }];

    #[zbus::proxy(
        interface = "org.freedesktop.login1.Manager",
        default_service = "org.freedesktop.login1",
        default_path = "/org/freedesktop/login1"
    )]
    trait LoginManager {
        fn list_sessions(
            &self,
        ) -> zbus::Result<Vec<(String, u32, String, String, OwnedObjectPath)>>;

        #[zbus(signal)]
        fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
    }

    #[zbus::proxy(
        interface = "org.freedesktop.login1.Session",
        default_service = "org.freedesktop.login1"
    )]
    trait LoginSession {
        #[zbus(property)]
        fn active(&self) -> zbus::Result<bool>;
        #[zbus(property)]
        fn class(&self) -> zbus::Result<String>;
        #[zbus(property, name = "Type")]
        fn session_type(&self) -> zbus::Result<String>;
        #[zbus(property)]
        fn locked_hint(&self) -> zbus::Result<bool>;
        fn lock(&self) -> zbus::Result<()>;
    }

    #[zbus::proxy(
        interface = "org.gnome.ScreenSaver",
        default_service = "org.gnome.ScreenSaver",
        default_path = "/org/gnome/ScreenSaver"
    )]
    trait ScreenSaver {
        fn get_active(&self) -> zbus::Result<bool>;
        fn lock(&self) -> zbus::Result<()>;
    }

    fn current_uid() -> u32 {
        // SAFETY: geteuid has no preconditions and returns the effective user ID of the kernel.
        unsafe { libc::geteuid() }
    }

    async fn find_user_session(system: &Connection) -> Option<OwnedObjectPath> {
        let uid = current_uid();
        let manager = uncached(LoginManagerProxy::builder(system)).await.ok()?;
        let sessions = manager.list_sessions().await.ok()?;
        let mut own_fallback = None;
        let mut seat_active = None;
        for (_, session_uid, _, seat, path) in sessions {
            if seat.is_empty() {
                continue;
            }
            let Ok(builder) = LoginSessionProxy::builder(system).path(path.clone()) else {
                continue;
            };
            let Ok(session) = uncached(builder).await else {
                continue;
            };
            let class = session.class().await.unwrap_or_default();
            if class != "user" {
                continue;
            }
            let active = session.active().await.unwrap_or(false);
            if session_uid == uid {
                if active {
                    return Some(path);
                }
                if own_fallback.is_none() {
                    own_fallback = Some(path);
                }
            } else if active && seat_active.is_none() {
                seat_active = Some(path);
            }
        }
        own_fallback.or(seat_active)
    }

    /// Whether a person is logged in to a desktop on a seat of this machine; a text login has no lock screen.
    /// `None` when logind cannot say.
    async fn has_desktop_login(system: &Connection) -> Option<bool> {
        let manager = uncached(LoginManagerProxy::builder(system)).await.ok()?;
        for (_, _, _, seat, path) in manager.list_sessions().await.ok()? {
            if seat.is_empty() {
                continue;
            }
            let Ok(builder) = LoginSessionProxy::builder(system).path(path) else {
                continue;
            };
            let Ok(session) = uncached(builder).await else {
                continue;
            };
            let session_type = session.session_type().await.unwrap_or_default();
            if matches!(session_type.as_str(), "x11" | "wayland" | "mir")
                && session.class().await.is_ok_and(|class| class == "user")
            {
                return Some(true);
            }
        }
        Some(false)
    }

    /// Whether a monitor can be attached to this machine at all. A managed machine may run a desktop without one, on
    /// which nobody could open the lock.
    fn has_display_output(drm_dir: &Path) -> bool {
        std::fs::read_dir(drm_dir).is_ok_and(|entries| {
            entries
                .flatten()
                .any(|entry| entry.path().join("status").exists())
        })
    }

    /// Whether this machine has a screen besides a kiosk session's: `None` when that cannot be told.
    async fn has_own_screen(
        system: Option<&Connection>,
        environment: &DeviceEnvironment,
    ) -> Option<bool> {
        if environment.screen_state().events().is_some()
            || display::Panel::find(&environment.backlight_dir).is_some()
        {
            return Some(true);
        }
        if !has_display_output(&environment.drm_dir) {
            return Some(false);
        }
        has_desktop_login(system?).await
    }

    /// The kiosk session's screen state file (the generic [`crate::device_interface::Lock`] implementation).
    #[cfg(any(test, feature = "test-support"))]
    pub fn read_kiosk_screen_blanked(runtime_dir: Option<&Path>) -> bool {
        crate::device_interface::KioskScreenFile::read_blanked(runtime_dir)
    }

    pub async fn probe_shell_and_screen(
        system: Option<&Connection>,
        session: Option<&Connection>,
        backlight_dir: &Path,
        screen: std::sync::Arc<dyn crate::device_interface::Lock>,
    ) -> (bool, bool) {
        let mut shell_locked = false;
        if let Some(system) = system {
            if let Some(path) = find_user_session(system).await {
                if let Ok(builder) = LoginSessionProxy::builder(system).path(path) {
                    if let Ok(proxy) = uncached(builder).await {
                        if let Ok(locked) = proxy.locked_hint().await {
                            shell_locked |= locked;
                        }
                    }
                }
            }
        }
        if let Some(session) = session {
            if let Ok(proxy) = uncached(ScreenSaverProxy::builder(session)).await {
                if let Ok(active) = proxy.get_active().await {
                    shell_locked |= active;
                }
            }
        }
        let backlight_path = backlight_dir.to_path_buf();
        let screen_blanked = tokio::task::spawn_blocking(move || {
            let panel_off = display::Panel::find(&backlight_path)
                .map(|panel| panel.is_screen_off())
                .unwrap_or(false);
            // The device's lock service: its pack's program, else the kiosk session's state file.
            panel_off || screen.screen().is_ok_and(|state| state.blanked)
        })
        .await
        .unwrap_or(false);
        (shell_locked, screen_blanked)
    }

    pub async fn lock_desktop_shell(
        system: Option<&Connection>,
        session: Option<&Connection>,
    ) -> bool {
        if let Some(session) = session {
            if let Ok(proxy) = uncached(ScreenSaverProxy::builder(session)).await {
                if proxy.lock().await.is_ok() {
                    return true;
                }
            }
        }
        if let Some(system) = system {
            if let Some(path) = find_user_session(system).await {
                if let Ok(builder) = LoginSessionProxy::builder(system).path(path) {
                    if let Ok(proxy) = uncached(builder).await {
                        if proxy.lock().await.is_ok() {
                            return proxy.locked_hint().await.unwrap_or(false);
                        }
                    }
                }
            }
        }
        false
    }

    const EV_KEY: u16 = 1;
    const KEY_POWER: u16 = 116;
    /// `<linux/input.h>`: `_IOW('E', 0xa0, int)` — stamp evdev events on `CLOCK_MONOTONIC`.
    const EVIOCSCLOCKID: libc::Ioctl = 0x4004_45a0 as libc::Ioctl;
    pub const POWER_SHORT_PRESS_MAX: std::time::Duration = std::time::Duration::from_millis(1500);
    /// Matches `TALK_SECOND_PRESS_SECS = 0.35` in `kiosk_screen.py` (row 2429 / row 3218 F1).
    pub const POWER_DOUBLE_PRESS_WINDOW: std::time::Duration =
        std::time::Duration::from_millis(350);
    pub(super) const TALK_END_LOCK_GRACE: std::time::Duration = POWER_DOUBLE_PRESS_WINDOW;
    pub const POWER_KEY_TALK_GRACE: std::time::Duration = std::time::Duration::from_millis(1500);

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum PowerKeyEvent {
        Press,
        Release,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum PowerKeyOutcome {
        None,
        /// A short single press completed on an awake, non-talking screen; lock after
        /// `POWER_DOUBLE_PRESS_WINDOW` unless a second press cancels it.
        PendingLock,
        /// A second press arrived within `POWER_DOUBLE_PRESS_WINDOW`, cancelling any pending lock.
        DoublePress,
    }

    #[derive(Debug, Default)]
    pub struct PowerKeyTracker {
        pressed_at: Option<(std::time::Duration, bool, bool)>,
        pending_release_at: Option<std::time::Duration>,
        suppress_release: bool,
        origin: Option<std::time::Instant>,
    }

    impl PowerKeyTracker {
        /// Records a `KEY_POWER` press or release alongside whether the screen was already blanked.
        /// Returns `true` when a short press (< 1.5 s) completes from an awake screen so long-press
        /// poweroff holds and wake-from-black presses do not trigger an unwanted lock transition.
        pub fn on_event(
            &mut self,
            event: PowerKeyEvent,
            at: std::time::Instant,
            screen_blanked: bool,
        ) -> bool {
            self.on_event_with_talk(event, at, screen_blanked, false)
        }

        /// Same as [`Self::on_event`], also suppressing lock transitions while Talk is active or
        /// within its post-end grace window.
        pub fn on_event_with_talk(
            &mut self,
            event: PowerKeyEvent,
            at: std::time::Instant,
            screen_blanked: bool,
            talking: bool,
        ) -> bool {
            let origin = *self.origin.get_or_insert(at);
            let elapsed = at.saturating_duration_since(origin);
            matches!(
                self.on_power_event(event, elapsed, screen_blanked, talking),
                PowerKeyOutcome::PendingLock
            )
        }

        /// Monotonic-timestamp power-key tracker used by `watch_power_key_device` (row 2429):
        /// distinguishes single-press lock, double-press talk (cancels pending lock), and
        /// single-press stop-talk (never locks).
        pub fn on_power_event(
            &mut self,
            event: PowerKeyEvent,
            at: std::time::Duration,
            screen_blanked: bool,
            talking: bool,
        ) -> PowerKeyOutcome {
            match event {
                PowerKeyEvent::Press => {
                    if let Some(release_at) = self.pending_release_at.take() {
                        if at >= release_at
                            && at.saturating_sub(release_at) <= POWER_DOUBLE_PRESS_WINDOW
                        {
                            self.pressed_at = None;
                            self.suppress_release = true;
                            return PowerKeyOutcome::DoublePress;
                        }
                    }
                    self.suppress_release = false;
                    self.pressed_at = Some((at, screen_blanked, talking));
                    PowerKeyOutcome::None
                }
                PowerKeyEvent::Release => {
                    if self.suppress_release {
                        self.suppress_release = false;
                        self.pressed_at = None;
                        return PowerKeyOutcome::None;
                    }
                    let Some((down_at, was_blanked, was_talking)) = self.pressed_at.take() else {
                        return PowerKeyOutcome::None;
                    };
                    if at.saturating_sub(down_at) >= POWER_SHORT_PRESS_MAX {
                        return PowerKeyOutcome::None;
                    }
                    if was_blanked || was_talking || talking {
                        return PowerKeyOutcome::None;
                    }
                    self.pending_release_at = Some(at);
                    PowerKeyOutcome::PendingLock
                }
            }
        }
    }

    /// Parses a Linux sysfs `/sys/class/input/eventN/device/capabilities/key` bitmask line and
    /// reports whether bit `KEY_POWER` (116) is advertised.
    pub fn key_capabilities_has_power_key(hex_mask: &str, bits_per_word: usize) -> bool {
        if bits_per_word == 0 {
            return false;
        }
        let target_bit = usize::from(KEY_POWER);
        let word_from_right = target_bit / bits_per_word;
        let bit_in_word = target_bit % bits_per_word;
        let words: Vec<&str> = hex_mask.split_whitespace().collect();
        let Some(idx) = words.len().checked_sub(1 + word_from_right) else {
            return false;
        };
        let Ok(word) = u128::from_str_radix(words[idx], 16) else {
            return false;
        };
        ((word >> bit_in_word) & 1) == 1
    }

    /// Parses one raw Linux `struct input_event` buffer and returns a `KEY_POWER` press or release.
    pub fn parse_input_event_power_key(bytes: &[u8]) -> Option<PowerKeyEvent> {
        parse_input_event_power_key_with_time(bytes).map(|(ev, _)| ev)
    }

    /// Parses one raw Linux `struct input_event` buffer into `(event, timestamp)`.
    pub fn parse_input_event_power_key_with_time(
        bytes: &[u8],
    ) -> Option<(PowerKeyEvent, Option<std::time::Duration>)> {
        let timeval_len = std::mem::size_of::<libc::timeval>();
        let event_len = std::mem::size_of::<libc::input_event>();
        if bytes.len() < event_len || timeval_len + 8 > bytes.len() {
            return None;
        }
        let ev_type = u16::from_ne_bytes([bytes[timeval_len], bytes[timeval_len + 1]]);
        let code = u16::from_ne_bytes([bytes[timeval_len + 2], bytes[timeval_len + 3]]);
        let value = i32::from_ne_bytes([
            bytes[timeval_len + 4],
            bytes[timeval_len + 5],
            bytes[timeval_len + 6],
            bytes[timeval_len + 7],
        ]);
        if ev_type != EV_KEY || code != KEY_POWER {
            return None;
        }
        let event = match value {
            1 => PowerKeyEvent::Press,
            0 => PowerKeyEvent::Release,
            _ => return None,
        };
        let mut tv = std::mem::MaybeUninit::<libc::timeval>::uninit();
        // SAFETY: `bytes.len() >= timeval_len` was checked above and `timeval` is POD.
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                tv.as_mut_ptr().cast::<u8>(),
                timeval_len,
            );
        }
        // SAFETY: all bytes of `tv` were just initialized.
        let tv = unsafe { tv.assume_init() };
        let timestamp = (tv.tv_sec >= 0 && tv.tv_usec >= 0).then(|| {
            std::time::Duration::new(tv.tv_sec as u64, (tv.tv_usec as u32).saturating_mul(1000))
        });
        Some((event, timestamp))
    }

    pub fn discover_power_key_devices_in(
        sys_input_dir: &Path,
        dev_input_dir: &Path,
    ) -> Vec<std::path::PathBuf> {
        let bits_per_word = std::mem::size_of::<libc::c_ulong>() * 8;
        let Ok(entries) = std::fs::read_dir(sys_input_dir) else {
            return Vec::new();
        };
        let mut paths = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.starts_with("event") {
                continue;
            }
            let dev_name = std::fs::read_to_string(entry.path().join("device/name"))
                .map(|text| text.trim().to_owned())
                .unwrap_or_default();
            let cap_text = std::fs::read_to_string(entry.path().join("device/capabilities/key"))
                .unwrap_or_default();
            if dev_name == "pm8941_pwrkey"
                || key_capabilities_has_power_key(&cap_text, bits_per_word)
            {
                let dev_path = dev_input_dir.join(name_str);
                if dev_path.exists() {
                    paths.push(dev_path);
                }
            }
        }
        paths.sort();
        paths
    }

    pub(super) async fn watch_power_key_device(
        path: std::path::PathBuf,
        controller: LockController,
        tell: Tell,
        mut retry_rx: tokio::sync::watch::Receiver<u64>,
    ) {
        use std::io::Read as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        use std::time::Duration;
        use tokio::io::unix::AsyncFd;

        const INITIAL_RETRY: Duration = Duration::from_millis(500);
        const MAX_RETRY: Duration = Duration::from_secs(10);

        let mut retry_delay = INITIAL_RETRY;
        loop {
            let file = match std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&path)
            {
                Ok(file) => {
                    retry_delay = INITIAL_RETRY;
                    file
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound
                    ) =>
                {
                    tokio::select! {
                        _ = tokio::time::sleep(retry_delay) => {
                            retry_delay = (retry_delay * 2).min(MAX_RETRY);
                        }
                        changed = retry_rx.changed() => {
                            if changed.is_err() {
                                return;
                            }
                            retry_delay = INITIAL_RETRY;
                        }
                    }
                    continue;
                }
                Err(_) => return,
            };
            use std::os::fd::AsRawFd as _;
            let clock_id: libc::c_int = libc::CLOCK_MONOTONIC;
            // SAFETY: EVIOCSCLOCKID reads a single `int` clock id and mutates only kernel fd state.
            let monotonic_clock =
                unsafe { libc::ioctl(file.as_raw_fd(), EVIOCSCLOCKID, &clock_id) } == 0;
            let Ok(async_fd) = AsyncFd::new(file) else {
                return;
            };
            let event_len = std::mem::size_of::<libc::input_event>();
            let mut buf = vec![0u8; event_len];
            let mut filled = 0usize;
            let mut tracker = PowerKeyTracker::default();
            let fallback_origin = std::time::Instant::now();
            let mut pending_lock_deadline: Option<tokio::time::Instant> = None;
            let mut talk_signal_rx = controller.subscribe_talk_signal();
            let mut seen_press = talk_signal_rx.borrow_and_update().newest_press.unwrap_or(0);
            loop {
                tokio::select! {
                    biased;
                    changed = talk_signal_rx.changed(), if pending_lock_deadline.is_some() => {
                        if changed.is_ok() {
                            let sig = *talk_signal_rx.borrow_and_update();
                            if let Some(n) = sig.pending_press(seen_press) {
                                seen_press = n;
                                pending_lock_deadline = None;
                            }
                        }
                    }
                    readable = async_fd.readable() => {
                        let Ok(mut guard) = readable else {
                            break;
                        };
                        match guard.try_io(|inner| inner.get_ref().read(&mut buf[filled..])) {
                            Ok(Ok(0)) => break,
                            Ok(Ok(n)) => {
                                filled += n;
                                if filled == event_len {
                                    filled = 0;
                                    if let Some((ev, ev_time)) = parse_input_event_power_key_with_time(&buf) {
                                        let at = if monotonic_clock {
                                            ev_time.unwrap_or_else(|| fallback_origin.elapsed())
                                        } else {
                                            fallback_origin.elapsed()
                                        };
                                        let outcome = tracker.on_power_event(
                                            ev,
                                            at,
                                            controller.is_screen_blanked(),
                                            controller.talk_active_or_just_ended(TALK_END_LOCK_GRACE),
                                        );
                                        match outcome {
                                            PowerKeyOutcome::PendingLock if !controller.is_locked() => {
                                                if controller.has_own_screen() {
                                                    seen_press = talk_signal_rx
                                                        .borrow_and_update()
                                                        .newest_press
                                                        .unwrap_or(0);
                                                    pending_lock_deadline = Some(
                                                        tokio::time::Instant::now()
                                                            + POWER_DOUBLE_PRESS_WINDOW,
                                                    );
                                                } else if controller
                                                    .lock_from_power_or_sleep()
                                                    .await
                                                {
                                                    log_info(
                                                        "device locked by power button",
                                                        serde_json::json!({ "device": path.display().to_string() }),
                                                    );
                                                    tell.changed();
                                                }
                                            }
                                            PowerKeyOutcome::DoublePress => {
                                                pending_lock_deadline = None;
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                            }
                            Ok(Err(err)) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                            Ok(Err(_)) => break,
                            Err(_would_block) => continue,
                        }
                    }
                    _ = async {
                        match pending_lock_deadline {
                            Some(deadline) => tokio::time::sleep_until(deadline).await,
                            None => std::future::pending::<()>().await,
                        }
                    } => {
                        pending_lock_deadline = None;
                        if !controller.talk_active_or_just_ended(TALK_END_LOCK_GRACE)
                            && controller.lock_from_power_or_sleep().await
                        {
                            log_info(
                                "device locked by power button",
                                serde_json::json!({ "device": path.display().to_string() }),
                            );
                            tell.changed();
                        }
                    }
                }
            }
            tokio::time::sleep(INITIAL_RETRY).await;
        }
    }

    async fn watch_power_key(
        environment: &DeviceEnvironment,
        controller: &LockController,
        tell: Tell,
        mut retry_rx: tokio::sync::watch::Receiver<u64>,
    ) {
        const INITIAL_RETRY: std::time::Duration = std::time::Duration::from_secs(1);
        const MAX_RETRY: std::time::Duration = std::time::Duration::from_secs(10);
        let mut retry_delay = INITIAL_RETRY;
        let devices = loop {
            let classes = environment.input_class_dir.clone();
            let devices = environment.input_dir.clone();
            let found = tokio::task::spawn_blocking(move || {
                discover_power_key_devices_in(&classes, &devices)
            })
            .await
            .unwrap_or_default();
            if !found.is_empty() {
                break found;
            }
            tokio::select! {
                _ = tokio::time::sleep(retry_delay) => {
                    retry_delay = (retry_delay * 2).min(MAX_RETRY);
                }
                changed = retry_rx.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    retry_delay = INITIAL_RETRY;
                }
            }
        };
        // Drive device watchers directly without detached spawns so aborting
        // watch_shell_lock on unfollow cancels every watcher and closes every fd.
        let _ = futures_util::future::join_all(devices.into_iter().map(|path| {
            watch_power_key_device(path, controller.clone(), tell.clone(), retry_rx.clone())
        }))
        .await;
    }

    async fn watch_prepare_for_sleep(
        environment: &DeviceEnvironment,
        buses: &crate::device::BusPool,
        controller: &LockController,
        tell: Tell,
    ) {
        use futures_util::StreamExt as _;
        const RETRY_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
        loop {
            let Ok(system) = buses.connect_watch(environment, Bus::System).await else {
                tokio::time::sleep(RETRY_WAIT).await;
                continue;
            };
            let Ok(manager) = uncached(LoginManagerProxy::builder(&system)).await else {
                tokio::time::sleep(RETRY_WAIT).await;
                continue;
            };
            let Ok(mut stream) = manager.receive_prepare_for_sleep().await else {
                tokio::time::sleep(RETRY_WAIT).await;
                continue;
            };
            while let Some(signal) = stream.next().await {
                if let Ok(args) = signal.args() {
                    if *args.start() && controller.lock_from_power_or_sleep().await {
                        log_debug(
                            "device locked by logind PrepareForSleep",
                            serde_json::json!({ "going_to_sleep": true }),
                        );
                        tell.changed();
                    }
                }
            }
            tokio::time::sleep(RETRY_WAIT).await;
        }
    }

    /// Follows the screen state: the kiosk state file of the generic implementation, or the events of a device
    /// pack's lock program.
    async fn watch_screen_state(
        screen: std::sync::Arc<dyn crate::device_interface::Lock>,
        runtime_dir: Option<&Path>,
        tell: &Tell,
        controller: &super::LockController,
    ) {
        if let Some(client) = screen.events() {
            // The kiosk session still says whether the screen is in use.
            tokio::join!(
                watch_pack_screen_events(client, tell),
                watch_kiosk_screen_state(runtime_dir, tell, controller)
            );
            return;
        }
        let Some(file) = screen.watched_file() else {
            return;
        };
        let Some(dir) = file.parent() else {
            return;
        };
        watch_kiosk_screen_state(Some(dir), tell, controller).await;
    }

    async fn watch_pack_screen_events(client: crate::device_interface::PackClient, tell: &Tell) {
        loop {
            let said = tell.clone();
            let events = client.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(stream) = events.subscribe() {
                    said.changed();
                    for _ in stream {
                        said.changed();
                    }
                }
            })
            .await;
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    }

    async fn watch_kiosk_screen_state(
        runtime_dir: Option<&Path>,
        tell: &Tell,
        controller: &super::LockController,
    ) {
        use notify::{EventKind, RecursiveMode, Watcher as _};
        let Some(dir) = runtime_dir.filter(|path| path.is_dir()) else {
            return;
        };
        let said = tell.clone();
        let (presses, state_dir) = (controller.clone(), dir.to_path_buf());
        // Seed initial N, E, and blanked from the file BEFORE attaching notify so pre-restart
        // stops/presses never fire spuriously, then read once more right AFTER attaching notify
        // so a press written in between is never lost (F2, cal1 1023255).
        let (init_n, init_blanked, init_e) =
            crate::device_interface::KioskScreenFile::read_talk_state(&state_dir);
        presses.seed_kiosk_talk_state(init_n, init_e);
        let last_blanked = std::sync::Mutex::new(init_blanked);
        let read_press = std::sync::Arc::new(move || {
            let (pressed_ms, blanked, stop_ms) =
                crate::device_interface::KioskScreenFile::read_talk_state(&state_dir);
            let went_dark = {
                let mut prev = last_blanked
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let dark = blanked && !*prev;
                *prev = blanked;
                dark
            };
            presses.apply_kiosk_talk_state(pressed_ms, went_dark, stop_ms);
        });
        let read_on_event = std::sync::Arc::clone(&read_press);
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let relevant =
                match event {
                    Ok(ev) if matches!(ev.kind, EventKind::Access(_)) => false,
                    Ok(ev) => {
                        ev.paths.is_empty()
                            || ev.paths.iter().any(|path| {
                                path.file_name().and_then(|name| name.to_str()).is_some_and(
                                    |name| name == crate::device_interface::KIOSK_SCREEN_STATE_FILE,
                                )
                            })
                    }
                    Err(_) => true,
                };
            if relevant {
                read_on_event();
                said.changed();
            }
        });
        let watching = watcher.and_then(|mut watcher| {
            watcher.watch(dir, RecursiveMode::NonRecursive)?;
            Ok(watcher)
        });
        if let Ok(_watcher) = watching {
            read_press();
            tell.changed();
            std::future::pending::<()>().await;
        }
    }

    /// Ends when the kiosk session `pid`, which last said the screen is in use, is gone: its file cannot say so.
    async fn kiosk_session_ended(pid: Option<u32>) {
        use std::os::fd::{FromRawFd as _, OwnedFd};
        let Some(pid) = pid else {
            return std::future::pending().await;
        };
        // SAFETY: pidfd_open takes a pid and flags, touches no memory, and returns a new descriptor or -1.
        let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
        let Ok(raw @ 0..) = i32::try_from(raw) else {
            return;
        };
        // SAFETY: the kernel just returned this descriptor to us and nobody else owns it.
        let session = unsafe { OwnedFd::from_raw_fd(raw) };
        if let Ok(session) = tokio::io::unix::AsyncFd::new(session) {
            let _ = session.readable().await;
        }
    }

    pub(in crate::device) async fn watch_shell_lock(
        environment: &DeviceEnvironment,
        buses: &crate::device::BusPool,
        controller: &LockController,
        tell: Tell,
    ) {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
        let (power_retry_tx, power_retry_rx) = tokio::sync::watch::channel(0u64);
        let notify_logind = Tell::from_sender(tx.clone());
        let notify_screensaver = Tell::from_sender(tx.clone());
        let notify_backlight = Tell::from_sender(tx.clone());
        let notify_kiosk_screen = Tell::from_sender(tx);
        let power_tell = tell.clone();
        let sleep_tell = tell.clone();
        let logind_watch = async move {
            signals::tell_changes(
                environment,
                buses,
                Bus::System,
                &LOGIND_WATCHED,
                &notify_logind,
            )
            .await;
        };
        let screensaver_watch = async move {
            signals::tell_changes(
                environment,
                buses,
                Bus::Session,
                &SCREENSAVER_WATCHED,
                &notify_screensaver,
            )
            .await;
        };
        let backlight_watch = async move {
            display::follow(&environment.backlight_dir, &notify_backlight).await;
        };
        let kiosk_screen_watch = async move {
            watch_screen_state(
                environment.screen_state(),
                environment.runtime_dir.as_deref(),
                &notify_kiosk_screen,
                controller,
            )
            .await;
        };
        let power_key_watch = watch_power_key(environment, controller, power_tell, power_retry_rx);
        let sleep_watch = watch_prepare_for_sleep(environment, buses, controller, sleep_tell);

        let react = async move {
            let mut unused_since = super::UnusedSince::default();
            let mut auto_lock_deadline: Option<tokio::time::Instant> = None;
            let mut kiosk_in_use: Option<u32> = None;
            let mut kiosk_ended: Option<u32> = None;
            let mut policy_rx = controller.subscribe_policy_changes();
            let mut initialized = false;
            loop {
                let mut should_probe_hardware = true;
                if !initialized {
                    initialized = true;
                } else {
                    let unused_long_enough = async move {
                        match auto_lock_deadline {
                            Some(deadline) => tokio::time::sleep_until(deadline).await,
                            None => std::future::pending().await,
                        }
                    };
                    tokio::select! {
                        _ = unused_long_enough => {
                            // A lock may have ended since this deadline was set: then the time runs from there.
                            auto_lock_deadline = super::reconcile_auto_lock_deadline(
                                unused_since.follow(controller),
                                controller.is_locked(),
                                controller.auto_lock_secs(),
                            );
                            if auto_lock_deadline
                                .is_some_and(|deadline| deadline <= tokio::time::Instant::now())
                            {
                                auto_lock_deadline = None;
                                if controller.lock_from_auto_timer().await {
                                    tell.changed();
                                }
                            }
                            continue;
                        }
                        _ = kiosk_session_ended(kiosk_in_use) => {
                            kiosk_ended = kiosk_in_use.take();
                        }
                        msg = rx.recv() => {
                            if msg.is_none() {
                                break;
                            }
                            power_retry_tx.send_modify(|seq| *seq = seq.wrapping_add(1));
                        }
                        changed = policy_rx.changed() => {
                            if changed.is_err() {
                                break;
                            }
                            should_probe_hardware = false;
                        }
                    }
                }
                if should_probe_hardware {
                    let system = buses
                        .connect_rpc(environment, Bus::System, environment.waits.call)
                        .await
                        .ok();
                    let session = buses
                        .connect_rpc(environment, Bus::Session, environment.waits.call)
                        .await
                        .ok();
                    let screen_use = crate::device_interface::KioskScreenFile::read_use(
                        environment.runtime_dir.as_deref(),
                    );
                    kiosk_in_use = match screen_use {
                        ScreenUse::InUse { pid, .. } if kiosk_ended != Some(pid) => Some(pid),
                        _ => None,
                    };
                    controller.set_screen_use(match screen_use {
                        ScreenUse::InUse { .. } if kiosk_in_use.is_none() => ScreenUse::Unknown,
                        known => known,
                    });
                    let talk_seq_before_probe = controller.talk_started_seq();
                    let (shell_locked, screen_blanked) = probe_shell_and_screen(
                        system.as_ref(),
                        session.as_ref(),
                        &environment.backlight_dir,
                        environment.screen_state(),
                    )
                    .await;
                    if controller.set_shell_observation_from_probe(
                        Some(shell_locked),
                        Some(screen_blanked),
                        Some(talk_seq_before_probe),
                    ) {
                        log_debug(
                            "device lock observation changed",
                            serde_json::json!({
                                "shell_locked": shell_locked,
                                "screen_blanked": screen_blanked,
                            }),
                        );
                        tell.changed();
                    }
                    if controller.take_lock_after_dark_talk_stop()
                        && controller.lock_from_power_or_sleep().await
                    {
                        log_info(
                            "device locked after dark screen ended talk",
                            serde_json::json!({}),
                        );
                        tell.changed();
                    }
                    let own_screen = has_own_screen(system.as_ref(), environment).await;
                    if controller.set_own_screen(own_screen).await {
                        log_info(
                            "saved device lock released: this machine has no screen to open it on",
                            serde_json::json!({}),
                        );
                        tell.changed();
                    }
                }
                auto_lock_deadline = super::reconcile_auto_lock_deadline(
                    unused_since.follow(controller),
                    controller.is_locked(),
                    controller.auto_lock_secs(),
                );
            }
        };

        tokio::join!(
            logind_watch,
            screensaver_watch,
            backlight_watch,
            kiosk_screen_watch,
            power_key_watch,
            sleep_watch,
            react
        );
    }
}

#[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
mod row_1409_talk_stop_tests {
    use super::*;
    use crate::local::{LockTalk, LockTalkState};
    use crate::test_support::TestTempDir;

    #[tokio::test]
    async fn cancelling_pin_pad_keeps_conversation_open_while_stop_ends_hey_phone_turn() {
        let dir = TestTempDir::new("chariox-row1409-talk-stop");
        let lock = LockController::new(dir.path().join("lock.json"));
        let mut signal = lock.subscribe_talk_signal();
        let mut pin_cancel = lock.subscribe_pin_wait_cancelled();

        // Start a talk turn, then enter WaitsForUnlock (PIN pad open).
        lock.run_command(LockCommand::Talk { on: true }, None, async { false })
            .await
            .unwrap();
        let started_ms = signal
            .borrow_and_update()
            .pending_press(0)
            .expect("tap starts talk");
        lock.set_talk(Some(LockTalk::new(LockTalkState::WaitsForUnlock)));
        let _ = *pin_cancel.borrow_and_update();

        // Closing the PIN pad (Talk { on: false } during WaitsForUnlock) cancels the held PIN wait
        // WITHOUT advancing ended_up_to, so the agent can speak its short refusal.
        lock.run_command(LockCommand::Talk { on: false }, None, async { false })
            .await
            .unwrap();
        assert!(pin_cancel.has_changed().unwrap());
        assert!(
            !signal.borrow().ended_talk(started_ms),
            "closing PIN pad must not advance ended_up_to"
        );

        // Once back in normal listening (even for "Hey phone" started via begin_unkeyed_talk_start_ms),
        // Talk { on: false } advances ended_up_to >= wake_start_ms immediately.
        lock.set_talk(Some(LockTalk::new(LockTalkState::Listening)));
        let wake_start_ms = lock.begin_unkeyed_talk_start_ms();
        let _ = *signal.borrow_and_update();
        lock.run_command(LockCommand::Talk { on: false }, None, async { false })
            .await
            .unwrap();
        let sig = *signal.borrow_and_update();
        assert!(
            sig.ended_talk(wake_start_ms),
            "stopping a Hey phone turn must advance ended_up_to >= S"
        );
        assert_eq!(sig.end_source, TalkStopSource::Button);
    }

    #[tokio::test]
    async fn row_2557_talk_stop_event_distinguishes_button_power_and_dark_screen() {
        let dir = TestTempDir::new("chariox-row2557-talk-stop-source");
        let lock = LockController::new(dir.path().join("lock.json"));
        let mut signal = lock.subscribe_talk_signal();
        let _ = *signal.borrow_and_update();

        // 1. UI button tap -> Button
        let s1 = lock.begin_unkeyed_talk_start_ms();
        lock.set_talk(Some(LockTalk::new(LockTalkState::Listening)));
        lock.run_command(LockCommand::Talk { on: false }, None, async { false })
            .await
            .unwrap();
        let sig = *signal.borrow_and_update();
        assert!(sig.ended_talk(s1));
        assert_eq!(sig.end_source, TalkStopSource::Button);

        // 2. Explicit power stop -> Power
        let s2 = lock.begin_unkeyed_talk_start_ms();
        lock.set_talk(Some(LockTalk::new(LockTalkState::Answering)));
        lock.stop_talk_from_power();
        let sig = *signal.borrow_and_update();
        assert!(sig.ended_talk(s2));
        assert_eq!(sig.end_source, TalkStopSource::Power);

        // 3. Screen goes dark during Hey phone / Answering -> DarkScreen
        let s3 = lock.begin_unkeyed_talk_start_ms();
        lock.set_talk(Some(LockTalk::new(LockTalkState::Answering)));
        lock.apply_kiosk_talk_state(None, true, None);
        let sig = *signal.borrow_and_update();
        assert!(sig.ended_talk(s3));
        assert_eq!(sig.end_source, TalkStopSource::DarkScreen);

        // 4. KioskScreenFile wake-talk & talk_stop_ms roundtrip
        let runtime = TestTempDir::new("chariox-row2557-kiosk-state");
        assert!(crate::device_interface::KioskScreenFile::request_wake_talk(
            Some(runtime.path())
        ));
        let wake_text = std::fs::read_to_string(
            runtime
                .path()
                .join(crate::device_interface::KIOSK_WAKE_TALK_FILE),
        )
        .unwrap();
        assert!(wake_text.contains("wake_talk_ms"));
        let pid = std::process::id();
        std::fs::write(
            runtime
                .path()
                .join(crate::device_interface::KIOSK_SCREEN_STATE_FILE),
            format!(r#"{{"screen_blanked":false,"pid":{pid},"talk_pressed_ms":null,"talk_stop_ms":9876}}"#),
        )
        .unwrap();
        assert_eq!(
            crate::device_interface::KioskScreenFile::read_talk_state(runtime.path()),
            (None, false, Some(9876))
        );
    }

    #[tokio::test]
    async fn row_2536_taking_press_allows_short_power_key_lock_after_grace_with_hey_phone_off() {
        let dir = TestTempDir::new("chariox-row2536-power-key-after-talk");
        let lock = LockController::new(dir.path().join("lock.json"));
        assert!(
            !lock.hey_phone_while_locked(),
            "test exercises the Hey phone disabled path"
        );

        // Talk press starts, is taken by listen_to_presses, then ends and clears show_talk(None).
        let pressed_ms = 42_000_u64;
        lock.apply_kiosk_talk_state(Some(pressed_ms), false, None);
        let grace = std::time::Duration::from_millis(25);
        assert!(
            lock.talk_active_or_just_ended(grace),
            "untaken press keeps talk_active_or_just_ended true"
        );
        lock.note_talk_press_taken(pressed_ms);
        lock.set_talk(Some(LockTalk::new(LockTalkState::Listening)));
        lock.set_talk(None);

        // Inside the grace window, short power press is still suppressed.
        let mut tracker = linux::PowerKeyTracker::default();
        let t0 = std::time::Instant::now();
        assert!(!tracker.on_event_with_talk(
            linux::PowerKeyEvent::Press,
            t0,
            false,
            lock.talk_active_or_just_ended(grace),
        ));
        assert!(!tracker.on_event_with_talk(
            linux::PowerKeyEvent::Release,
            t0 + std::time::Duration::from_millis(5),
            false,
            lock.talk_active_or_just_ended(grace),
        ));

        // After the grace window elapses, the next short power press cleanly locks the screen.
        tokio::time::sleep(grace + std::time::Duration::from_millis(15)).await;
        assert!(!lock.talk_active_or_just_ended(grace));
        let t1 = std::time::Instant::now();
        assert!(!tracker.on_event_with_talk(
            linux::PowerKeyEvent::Press,
            t1,
            false,
            lock.talk_active_or_just_ended(grace),
        ));
        assert!(tracker.on_event_with_talk(
            linux::PowerKeyEvent::Release,
            t1 + std::time::Duration::from_millis(120),
            false,
            lock.talk_active_or_just_ended(grace),
        ));
    }

    #[test]
    fn part2_talk_key_signal_handles_same_read_start_and_end_and_end1_plus_start2() {
        let dir = TestTempDir::new("chariox-part2-talk-signal");
        let lock = LockController::new(dir.path().join("lock.json"));

        // 1. Start and its own end in ONE reading (N <= E) -> NOT pending (mic must not open).
        lock.apply_kiosk_talk_state(Some(5_000), false, Some(5_000));
        let sig = lock.talk_signal();
        assert_eq!(sig.pending_press(0), None, "N <= E must not open mic");
        assert!(sig.ended_talk(5_000));

        // 2. Talk 1 starts at N1=5100, then End 1 (E1=5200) + Start 2 (N2=5300) arrive in ONE reading!
        lock.apply_kiosk_talk_state(Some(5_100), false, Some(5_000));
        assert_eq!(lock.talk_signal().pending_press(0), Some(5_100));
        lock.note_talk_press_taken(5_100);
        lock.apply_kiosk_talk_state(Some(5_300), false, Some(5_200));
        let sig = lock.talk_signal();
        assert!(sig.ended_talk(5_100), "E1=5200 must end Talk 1 (S=5100)");
        assert_eq!(
            sig.pending_press(5_100),
            Some(5_300),
            "N2=5300 > E1=5200 must start Talk 2 in the same reading"
        );
        assert!(
            !sig.ended_talk(5_300),
            "E1=5200 must NOT end Talk 2 (S=5300)"
        );

        // 3. Seeded kernel restart with old E=9000 does not swallow first new press N=9100.
        let lock2 = LockController::new(dir.path().join("lock2.json"));
        lock2.seed_kiosk_talk_state(Some(8_000), Some(9_000));
        assert_eq!(lock2.talk_signal().pending_press(0), None);
        lock2.apply_kiosk_talk_state(Some(9_100), false, Some(9_000));
        assert_eq!(
            lock2.talk_signal().pending_press(lock2.taken_talk_press()),
            Some(9_100)
        );
    }

    #[tokio::test]
    async fn row_3150_auto_lock_never_locks_while_talk_is_listening_or_answering() {
        let dir = TestTempDir::new("chariox-row3150-no-autolock-talk");
        let lock = LockController::new(dir.path().join("lock.json"));
        lock.set_own_screen_for_test();
        assert!(!lock.is_locked());

        for state in [
            LockTalkState::Listening,
            LockTalkState::Understanding,
            LockTalkState::Thinking,
            LockTalkState::Answering,
        ] {
            lock.set_talk(Some(LockTalk::new(state)));
            assert!(
                !lock.lock_from_auto_timer().await,
                "auto-lock timer must never lock the phone while talk state is {state:?}"
            );
            assert!(!lock.is_locked());
        }

        // Once talk finishes and clears, auto-lock works again as before.
        lock.set_talk(None);
        assert!(
            lock.lock_from_auto_timer().await,
            "auto-lock must resume once talk has ended"
        );
        assert!(lock.is_locked());
    }

    #[test]
    fn row_3150_talk_display_token_prevents_other_owner_from_clearing() {
        let dir = TestTempDir::new("chariox-row3150-talk-owner");
        let lock = LockController::new(dir.path().join("lock.json"));

        // Owner A ("Hey phone") claims display and shows Listening.
        let hey_phone_owner = lock.claim_talk_display();
        assert!(lock.set_talk_for(
            hey_phone_owner,
            Some(LockTalk::new(LockTalkState::Listening))
        ));
        assert_eq!(lock.talk().map(|t| t.state), Some(LockTalkState::Listening));

        // Owner B (double press) takes over display.
        let press_owner = lock.claim_talk_display();
        assert!(!lock.owns_talk_display(hey_phone_owner));
        assert!(lock.owns_talk_display(press_owner));
        assert!(lock.set_talk_for(
            press_owner,
            Some(LockTalk {
                words: "Check calendar".to_owned(),
                ..LockTalk::new(LockTalkState::Listening)
            })
        ));

        // Stale clear or overwrite from Owner A ("Hey phone") is a structural no-op.
        assert!(!lock.set_talk_for(hey_phone_owner, None));
        assert!(!lock.set_talk_for(hey_phone_owner, Some(LockTalk::new(LockTalkState::Failed))));
        assert_eq!(
            lock.talk().as_ref().map(|t| t.words.as_str()),
            Some("Check calendar")
        );

        // Only Owner B can clear its own talk.
        assert!(lock.set_talk_for(press_owner, None));
        assert!(lock.talk().is_none());

        // Atomic check-and-write under the same lock (`with_talk_owner`, orch21 Point 4):
        // stale owner's callback never runs; active owner's callback runs while holding the lock.
        let mut stale_ran = false;
        assert!(!lock.with_talk_owner(hey_phone_owner, || {
            stale_ran = true;
            true
        }));
        assert!(!stale_ran);
        let mut active_ran = false;
        assert!(lock.with_talk_owner(press_owner, || {
            active_ran = true;
            true
        }));
        assert!(active_ran);
    }

    /// cal1 1028655 #1: through the REAL `watch_power_key_device` loop:
    /// 1) N1 taken on locked phone and never ended by E, then unlocked -> a single short Power
    ///    press MUST still lock (stale N1 must not cancel `pending_lock_deadline`).
    /// 2) A NEW press N2 arriving after `pending_lock_deadline` is set MUST still cancel the lock.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    #[tokio::test]
    async fn cal1_1028655_watch_power_key_device_stale_press_does_not_cancel_lock_while_new_press_does(
    ) {
        use std::ffi::CString;
        use std::io::Write as _;
        use std::os::unix::ffi::OsStrExt as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        use std::time::Duration;

        let dir = TestTempDir::new("chariox-cal1-1028655-power-loop");
        let fifo = dir.path().join("power-key.fifo");
        let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: `c_fifo` is a valid NUL-terminated path inside our private TestTempDir.
        assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
        let mut writer = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo)
            .unwrap();

        let lock = LockController::new(dir.path().join("lock.json"));
        lock.set_own_screen_for_test();
        lock.run_command(
            LockCommand::SetPin {
                current_pin: None,
                new_pin: DevicePin::new("1234"),
            },
            None,
            async { false },
        )
        .await
        .unwrap();
        lock.run_command(LockCommand::Lock, None, async { false })
            .await
            .unwrap();
        assert!(lock.is_locked());

        let (tell_tx, _tell_rx) = tokio::sync::mpsc::channel(4);
        let (_retry_tx, retry_rx) = tokio::sync::watch::channel(0u64);
        let watcher = tokio::spawn(linux::watch_power_key_device(
            fifo.clone(),
            lock.clone(),
            super::super::Tell::from_sender(tell_tx),
            retry_rx,
        ));
        tokio::time::sleep(Duration::from_millis(60)).await;

        let write_power_ev = |w: &mut std::fs::File, value: i32| {
            let tv_len = std::mem::size_of::<libc::timeval>();
            let mut bytes = vec![0u8; std::mem::size_of::<libc::input_event>()];
            bytes[tv_len..tv_len + 2].copy_from_slice(&1u16.to_ne_bytes()); // EV_KEY
            bytes[tv_len + 2..tv_len + 4].copy_from_slice(&116u16.to_ne_bytes()); // KEY_POWER
            bytes[tv_len + 4..tv_len + 8].copy_from_slice(&value.to_ne_bytes());
            w.write_all(&bytes).unwrap();
            w.flush().unwrap();
        };

        // 1. Double press N1 on locked phone, taken, answer ends by itself (no E written), then
        //    user unlocks with PIN and waits past TALK_END_LOCK_GRACE.
        lock.apply_kiosk_talk_state(Some(5_000), false, None);
        lock.note_talk_press_taken(5_000);
        lock.run_command(
            LockCommand::Unlock {
                pin: DevicePin::new("1234"),
            },
            None,
            async { false },
        )
        .await
        .unwrap();
        assert!(!lock.is_locked());
        tokio::time::sleep(linux::TALK_END_LOCK_GRACE + Duration::from_millis(50)).await;

        // One short Power press on the open phone MUST lock after POWER_DOUBLE_PRESS_WINDOW.
        write_power_ev(&mut writer, 1);
        tokio::time::sleep(Duration::from_millis(40)).await;
        write_power_ev(&mut writer, 0);
        let lock_deadline = std::time::Instant::now()
            + linux::POWER_DOUBLE_PRESS_WINDOW
            + Duration::from_millis(400);
        while std::time::Instant::now() < lock_deadline {
            if lock.is_locked() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            lock.is_locked(),
            "stale N1 taken before unlock must NOT cancel PendingLock on a later short Power press"
        );

        // 2. Unlock again; send a short Power press, then send a NEW N2 before the window ends ->
        //    the new press MUST cancel PendingLock so the phone stays unlocked.
        lock.run_command(
            LockCommand::Unlock {
                pin: DevicePin::new("1234"),
            },
            None,
            async { false },
        )
        .await
        .unwrap();
        assert!(!lock.is_locked());
        tokio::time::sleep(Duration::from_millis(50)).await;

        write_power_ev(&mut writer, 1);
        tokio::time::sleep(Duration::from_millis(40)).await;
        write_power_ev(&mut writer, 0);
        tokio::time::sleep(Duration::from_millis(50)).await;
        lock.apply_kiosk_talk_state(Some(6_000), false, None);
        tokio::time::sleep(linux::POWER_DOUBLE_PRESS_WINDOW + Duration::from_millis(150)).await;
        assert!(
            !lock.is_locked(),
            "a NEW press N2 after PendingLock starts must still cancel the pending lock"
        );

        watcher.abort();
    }

    #[tokio::test]
    async fn row_3370_cleared_talk_press_while_listening_does_not_stop_talk() {
        let dir = TestTempDir::new("chariox-row3370-listening");
        let lock = LockController::new(dir.path().join("lock.json"));
        let mut signal = lock.subscribe_talk_signal();
        let _ = *signal.borrow_and_update();

        // Unlocked Talk begins listening.
        lock.apply_kiosk_talk_state(Some(100), false, None);
        lock.set_talk(Some(LockTalk::new(LockTalkState::Listening)));
        let seen_ended = signal.borrow_and_update().ended_up_to;

        // Clearing talk_pressed_ms without Power (talk_stop_ms) and without DarkScreen (went_dark)
        // must NOT emit a stop event while listening.
        lock.apply_kiosk_talk_state(None, false, None);
        assert_eq!(
            signal.borrow_and_update().ended_up_to,
            seen_ended,
            "clearing talk_pressed_ms while listening must not be treated as a Power press"
        );

        // Real stop sources still stop listening as today: Power, Stop button, DarkScreen.
        lock.stop_talk_from_power();
        let sig = *signal.borrow_and_update();
        assert!(sig.ended_up_to > seen_ended);
        assert_eq!(sig.end_source, TalkStopSource::Power);

        lock.set_talk(Some(LockTalk::new(LockTalkState::Listening)));
        let seen_ended = signal.borrow_and_update().ended_up_to;
        lock.run_command(LockCommand::Talk { on: false }, None, async { false })
            .await
            .unwrap();
        let sig = *signal.borrow_and_update();
        assert!(sig.ended_up_to > seen_ended);
        assert_eq!(sig.end_source, TalkStopSource::Button);

        lock.set_talk(Some(LockTalk::new(LockTalkState::Listening)));
        let seen_ended = signal.borrow_and_update().ended_up_to;
        lock.apply_kiosk_talk_state(None, true, None);
        let sig = *signal.borrow_and_update();
        assert!(sig.ended_up_to > seen_ended);
        assert_eq!(sig.end_source, TalkStopSource::DarkScreen);
    }

    #[tokio::test]
    async fn row_3370_cleared_talk_press_after_question_sent_does_not_stop_thinking_or_speaking() {
        let dir = TestTempDir::new("chariox-row3370-after-question");
        let lock = LockController::new(dir.path().join("lock.json"));
        let mut signal = lock.subscribe_talk_signal();
        let _ = *signal.borrow_and_update();

        for (idx, state) in [LockTalkState::Thinking, LockTalkState::Answering]
            .into_iter()
            .enumerate()
        {
            let press = 200 + (idx as u64) * 10;
            lock.apply_kiosk_talk_state(Some(press), false, None);
            lock.set_talk(Some(LockTalk::new(state)));
            let seen_ended = signal.borrow_and_update().ended_up_to;

            // Page losing its listening sign (or clearing talk_pressed_ms) after the question was
            // sent must NOT abort thinking or the spoken answer.
            lock.apply_kiosk_talk_state(None, false, None);
            assert_eq!(
                signal.borrow_and_update().ended_up_to,
                seen_ended,
                "clearing talk_pressed_ms during {state:?} must not emit TalkStopSource::Power"
            );

            // Real stop sources still stop thinking / speaking cleanly.
            lock.stop_talk_from_power();
            let sig = *signal.borrow_and_update();
            assert!(sig.ended_up_to > seen_ended);
            assert_eq!(sig.end_source, TalkStopSource::Power);

            lock.set_talk(Some(LockTalk::new(state)));
            let seen_ended = signal.borrow_and_update().ended_up_to;
            lock.run_command(LockCommand::Talk { on: false }, None, async { false })
                .await
                .unwrap();
            let sig = *signal.borrow_and_update();
            assert!(sig.ended_up_to > seen_ended);
            assert_eq!(sig.end_source, TalkStopSource::Button);

            lock.set_talk(Some(LockTalk::new(state)));
            let seen_ended = signal.borrow_and_update().ended_up_to;
            lock.apply_kiosk_talk_state(None, true, None);
            let sig = *signal.borrow_and_update();
            assert!(sig.ended_up_to > seen_ended);
            assert_eq!(sig.end_source, TalkStopSource::DarkScreen);
        }
    }

    #[tokio::test]
    async fn row_3370_dark_screen_stops_active_or_terminal_talk_even_with_stale_press_and_locks() {
        let dir = TestTempDir::new("chariox-row3370-dark-stale-lock");
        let lock = LockController::new(dir.path().join("lock.json"));
        lock.set_own_screen(Some(true)).await;
        let mut signal = lock.subscribe_talk_signal();
        let _ = *signal.borrow_and_update();

        // Case (b): automatic dark screen via set_shell_observation(None, Some(true)) stops Talk and requests lock.
        lock.apply_kiosk_talk_state(Some(600), false, None);
        lock.set_talk(Some(LockTalk::new(LockTalkState::Answering)));
        let seen_ended = signal.borrow_and_update().ended_up_to;
        assert!(lock.set_shell_observation(None, Some(true)));
        let sig = *signal.borrow_and_update();
        assert!(
            sig.ended_up_to > seen_ended && sig.ended_talk(600),
            "automatic screen_blanked=true must emit DarkScreen while Talk is active"
        );
        assert_eq!(sig.end_source, TalkStopSource::DarkScreen);
        assert!(lock.take_lock_after_dark_talk_stop());
        assert!(lock.lock_from_power_or_sleep().await);
        assert!(lock.is_locked());
    }

    #[tokio::test]
    async fn row_3370_late_blank_observation_after_lit_locked_double_press_does_not_stop_talk() {
        let dir = TestTempDir::new("chariox-row3370-late-probe");
        let lock = LockController::new(dir.path().join("lock.json"));
        lock.set_own_screen_for_test();
        assert!(lock.lock_from_power_or_sleep().await);
        assert!(lock.is_locked());
        // Lit, locked phone (screen_blanked=false, kiosk state file active).
        let _ = lock.set_shell_observation(Some(true), Some(false));
        let mut signal = lock.subscribe_talk_signal();
        let _ = *signal.borrow_and_update();

        // Press 1 of double-press blanks the screen; press 2 within 0.35 s wakes and starts Talk.
        lock.apply_kiosk_talk_state(None, true, None);
        lock.apply_kiosk_talk_state(Some(900), false, None);
        lock.set_talk(Some(LockTalk::new(LockTalkState::Listening)));
        let seen_ended = signal.borrow_and_update().ended_up_to;

        // Late hardware/D-Bus probe from press 1 (or reading panel backlight still off) reports
        // screen_blanked=true after press 2: Talk must go on uninterrupted.
        let _ = lock.set_shell_observation(Some(true), Some(true));
        assert_eq!(
            signal.borrow_and_update().ended_up_to,
            seen_ended,
            "late blank observation while kiosk file is active must not emit DarkScreen"
        );

        // Non-kiosk host: a probe started BEFORE a new Talk press must not kill the new Talk,
        // whereas a fresh probe started AFTER the Talk began still stops it on dark screen.
        let dir2 = TestTempDir::new("chariox-row3370-late-probe-nonkiosk");
        let non_kiosk = LockController::new(dir2.path().join("lock.json"));
        non_kiosk.set_own_screen(Some(true)).await;
        let _ = non_kiosk.set_shell_observation(Some(false), Some(false));
        let mut sig2 = non_kiosk.subscribe_talk_signal();
        let _ = *sig2.borrow_and_update();

        let seq_before_press = non_kiosk.talk_started_seq();
        non_kiosk.apply_kiosk_talk_state(Some(950), false, None);
        non_kiosk.set_talk(Some(LockTalk::new(LockTalkState::Listening)));
        let seen_ended2 = sig2.borrow_and_update().ended_up_to;
        let _ = non_kiosk.set_shell_observation_from_probe(
            Some(false),
            Some(true),
            Some(seq_before_press),
        );
        assert_eq!(
            sig2.borrow_and_update().ended_up_to,
            seen_ended2,
            "stale probe begun before Talk started must not emit DarkScreen"
        );

        // Reset blanked -> false, then a fresh probe begun AFTER Talk started reports true -> stops Talk.
        let _ = non_kiosk.set_shell_observation(Some(false), Some(false));
        let seq_during_talk = non_kiosk.talk_started_seq();
        let _ = non_kiosk.set_shell_observation_from_probe(
            Some(false),
            Some(true),
            Some(seq_during_talk),
        );
        let sig = *sig2.borrow_and_update();
        assert!(sig.ended_up_to > seen_ended2);
        assert_eq!(sig.end_source, TalkStopSource::DarkScreen);
    }
}

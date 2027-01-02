// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Admission (OF-01..OF-05): a heavy command waits for room instead of growing
//! into a full machine. A command whose last run peaked above the light bar is
//! held before it grows when the pool has no room for that peak; an unknown
//! command growing into a tight pool is paused before anything is stopped.
//! Waiting commands start by themselves, in turn across owners, once their
//! room is free. Light commands never wait.
use super::*;
#[cfg(target_os = "macos")]
use crate::runtime::bounded_process::BoundedCommandExt as _;
use crate::runtime::kernel_access::process::{inspect, ProcessIdentity};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Instant;

mod receiving_volume;
pub use receiving_volume::ReceivingVolume;

/// Commands that stay under this never wait (OF-03); small pools scale it.
const MAX_LIGHT: u64 = 512 * MIB;
/// Room a paused command of unknown peak needs before it continues.
const MAX_GROWTH_ROOM: u64 = 1024 * MIB;
/// Last-resort disk reserve; large volumes must not stop work gigabytes early.
const DISK_FLOOR: u64 = 512 * MIB;
/// Slower than this a command is not growing (or writing).
pub const GROWING: u64 = MIB;
/// A start needs a moment to show in the samples.
const SETTLE: Duration = Duration::from_secs(1);
/// A paused command continues with room for this long at its pre-pause rate.
const AHEAD: u64 = 2;
/// A stopped filler needs a moment to give its space back before the next
/// one is judged.
const FILLER_SETTLE: Duration = Duration::from_secs(2);
/// Miguel 11-24: 5 s to full. A volume that its free space says is within this many seconds
/// of full at the rate it is losing room is short of room now, whatever its floor: a
/// runaway copy fills gigabytes in seconds (docs/PROCESS_RESOURCES.md).
pub const FILL_HORIZON_SECONDS: u64 = 5;
/// Miguel 11-24: 128 MiB/s. An agent command writing this fast is a runaway (the memory
/// runaway rate): within the fill horizon the fastest of them is stopped, and no slower
/// writer is.
const RUNAWAY_WRITE: u64 = 128 * MIB;
/// A volume's free space is compared over this long to tell how fast it is
/// being used up, and over at least `FREE_LOSS_MIN`.
const FREE_WINDOW: Duration = Duration::from_secs(2);
const FREE_LOSS_MIN: Duration = Duration::from_millis(100);
const REMEMBERED: usize = 4096;
/// Paused commands keep their memory. When memory stays short this long
/// without the pool gaining room, the largest paused command ends.
const STALL: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitReason {
    Memory,
    Disk,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Wait {
    /// Stopped before it grew: it waits for room for its expected peak.
    Held(WaitReason),
    /// Stopped while growing into a tight pool or a full disk.
    Paused(WaitReason),
}
impl Wait {
    pub fn reason(self) -> WaitReason {
        match self {
            Wait::Held(reason) | Wait::Paused(reason) => reason,
        }
    }
}

/// The largest memory and the bytes written by one run of a command.
#[derive(Clone, Default, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Peak {
    pub memory: u64,
    pub writes: u64,
    /// Where the run's output went: a path on the volume that received the
    /// most of its writes, and how much it received there. `None` while no
    /// run showed it, since the working directory says nothing about it (a
    /// checkout on one volume can build into another).
    #[serde(default)]
    pub volume: Option<ReceivingVolume>,
    #[serde(default)]
    pub volume_writes: u64,
    /// The exact command line (numbers kept) of the run that reached it: a
    /// peak decides alone only for that line, since `-j16` and `-j1` share
    /// the normalized key.
    #[serde(default)]
    pub exact: u64,
}

/// What the kernel recognises a command by: its normalized argv and cwd,
/// hashed. The line is what clients show.
#[derive(Clone)]
pub struct Seen {
    pid: u32,
    pub key: String,
    /// The same command line without normalizing its numbers.
    pub exact: u64,
    pub line: String,
    pub cwd: Option<PathBuf>,
    /// Raw identity of the running program at recognition time (on Linux `/proc/<pid>/cmdline`,
    /// on macOS Darwin's `PROC_PIDUNIQIDENTIFIERINFO` `(p_uniqueid, p_idversion)`), so an in-place
    /// `exec` on the same PID triggers re-recognition without re-hashing or spawning `ps` on
    /// unchanged samples.
    program: Option<Vec<u8>>,
}

/// Admission's view of one command (the top of a subtree under the root).
#[derive(Default)]
pub struct Entry {
    arrived: u64,
    pub wait: Option<Wait>,
    /// It started with room for its expected peak, or grew past the light
    /// bar unknown: from now on only a pause can stop its growth.
    admitted: bool,
    /// The user started it now: it never waits again.
    forced: bool,
    /// It may wait for room: set when it starts, by who started it, and
    /// never changed after (a person's own terminal command never waits).
    holdable: bool,
    /// The watch has stopped its subtree (`SIGSTOP`).
    pub stopped: bool,
    /// A continued command needs a sample interval before pressure judges its growth again.
    resumed_at: Option<Instant>,
    pub seen: Option<Seen>,
    expected: Option<Peak>,
    /// Typical bytes per second before the pause; never sampled while stopped.
    paused_rate: u64,
    peak: Peak,
    resident: u64,
    writes: u64,
    pub position: u32,
    pub need: u64,
    pub free: u64,
    /// When it began to wait (Unix ms), for the row clients show.
    pub since_ms: u64,
    /// Its known peak is larger than the whole pool: it is ended, not held.
    refused: Option<u64>,
    /// It is the process filling a nearly full disk: it is ended, not held.
    filling: Option<Filling>,
    /// Real memory exhaustion paused or stopped it: that policy alone ends
    /// the wait, and these lines are what the command, its agent and its pane
    /// are told in place of the generic wait lines.
    pub exhaustion: Option<ExhaustionNote>,
    /// The system's count of OS out-of-memory kills when it arrived. When the
    /// count has grown by the time it ends, the OS may have killed it: the
    /// peak it reached is where it was cut off, not a size to start it from.
    /// `None` when unknown (arrived before a hot reload, or not Linux).
    os_oom_kills: Option<u64>,
}

/// What an exhaustion pause tells, now and when it ends.
#[derive(Clone, Debug)]
pub struct ExhaustionNote {
    pub paused: String,
    pub resumed: String,
}

/// What a disk-full stop tells the stopped command and its agent.
pub struct Filling {
    pub free: u64,
    pub floor: u64,
    pub rate: u64,
    pub written: u64,
    pub deleted_open: u64,
    /// Seconds until the volume is full at the rate it fills, when that
    /// rather than the floor made it short.
    pub full_in: Option<u64>,
}
impl Entry {
    /// The OS's out-of-memory killer killed something since this run began, so
    /// the peak it reached may be where it was cut off, not what it needs.
    fn os_may_have_cut_it_off(&self) -> bool {
        self.os_oom_kills
            .zip(os_oom_kills())
            .is_some_and(|(arrived, now)| now > arrived)
    }

    /// It waits from now on, for the reason `wait` names.
    fn wait_for(&mut self, wait: Wait) {
        if self.wait.is_none() {
            self.since_ms = crate::session::unix_epoch_ms();
        }
        self.wait = Some(wait);
    }

    /// The job this entry followed is a command of its own from now on: it
    /// takes the whole accounting, and the shell starts over as a launcher.
    fn hand_job_over(&mut self, arrived: u64) -> Entry {
        std::mem::replace(
            self,
            Entry {
                arrived,
                holdable: self.holdable,
                // Admission must still continue the launcher after the job takes its wait.
                stopped: self.stopped,
                ..Entry::default()
            },
        )
    }

    /// One log line for a decision admission took on this command: what it
    /// did, to which command, and why, with the numbers it judged by.
    pub fn decision(
        &self,
        pid: u32,
        decision: &str,
        reason: WaitReason,
        why: &str,
        numbers: serde_json::Value,
    ) {
        let line = self.seen.as_ref().map_or_else(
            || format!("pid {pid}"),
            |seen| seen.line.chars().take(200).collect(),
        );
        let mut fields = serde_json::json!({
            "decision": decision,
            "reason": reason,
            "pid": pid,
            "command": line,
            "why": why,
            "resident_bytes": self.resident,
            "expected_peak_bytes": self.expected.as_ref().map(|peak| peak.memory),
        });
        if let (Some(fields), Some(numbers)) = (fields.as_object_mut(), numbers.as_object()) {
            fields.extend(numbers.clone());
        }
        crate::logging::info_with_fields(
            "process_resources.admission",
            format!("admission {decision} ({reason:?}): {line}: {why}"),
            fields,
        );
    }

    /// It runs again.
    fn stop_waiting(&mut self) {
        self.wait = None;
    }

    /// The exhaustion policy keeps its own pauses: the generic rules neither
    /// release, number, continue nor end them.
    fn exhausted(&self) -> bool {
        self.exhaustion.is_some()
    }

    pub fn continued(&mut self) {
        self.stopped = false;
        self.resumed_at = Some(Instant::now());
    }

    fn settling(&self) -> bool {
        self.wait.is_none()
            && (self.stopped || self.resumed_at.is_some_and(|at| at.elapsed() < SETTLE))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn admitted_with_prediction(&self) -> (bool, bool) {
        (self.admitted, self.expected.is_some())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn predicted(pid: u32, peak: Peak, admitted: bool, cwd: &Path) -> Self {
        Self {
            admitted,
            holdable: true,
            expected: Some(peak),
            seen: Some(Seen {
                pid,
                key: format!("test-{pid}"),
                exact: 0,
                line: "child".into(),
                cwd: Some(cwd.into()),
                program: None,
            }),
            ..Self::default()
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn holdable(&self) -> bool {
        self.holdable
    }

    /// The volume its last run wrote most to: the one it waits for. Where the
    /// output goes is unknown until a run showed it, and then it is not
    /// held: a destructive disk stop requires observed growth anyway.
    fn disk(&self, room: &Room) -> Option<Disk> {
        room.disk_protection
            .then(|| self.predicted_disk(room.volume))
            .flatten()
            .filter(|disk| disk.below_floor())
    }

    pub fn predicted_disk(&self, volume: &Volume) -> Option<Disk> {
        let expected = self.expected.as_ref()?;
        // Numeric output paths can share the memory key. Only the exact
        // command that wrote here tells us its receiving volume.
        if self.seen.as_ref()?.exact != expected.exact {
            return None;
        }
        expected.volume.as_ref()?.disk(volume)
    }

    /// Writes it still has ahead toward its expected peak on that volume;
    /// only a heavy writer counts.
    fn writes_ahead(&self, room: &Room) -> u64 {
        self.expected
            .as_ref()
            .filter(|peak| peak.volume.is_some() && peak.volume_writes >= room.light)
            .map_or(0, |peak| peak.volume_writes.saturating_sub(self.writes))
    }

    /// Memory it still has ahead toward its expected peak; only a heavy
    /// command counts.
    fn memory_ahead(&self, room: &Room) -> u64 {
        self.expected
            .as_ref()
            .filter(|peak| peak.memory >= room.light)
            .map_or(0, |peak| peak.memory.saturating_sub(self.resident))
    }

    /// Start now: the user admits it whatever the room.
    pub fn force(&mut self) -> bool {
        if self.wait.is_none() {
            return false;
        }
        if let Some(wait) = self.wait {
            self.decision(
                self.seen.as_ref().map_or(0, |seen| seen.pid),
                "started",
                wait.reason(),
                "the person started it now, whatever the room",
                serde_json::json!({}),
            );
        }
        self.stop_waiting();
        self.forced = true;
        self.admitted = true;
        true
    }
}

/// A command the previous kernel program's admission had stopped (or was
/// resuming) when it handed its processes over, or that the person started
/// now: the next program keeps it waiting and controllable, resumes it when
/// room frees, and never makes a forced one wait again.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HeldCommand {
    pub identity: crate::runtime::kernel_access::process::ProcessIdentity,
    pub wait: Option<Wait>,
    pub admitted: bool,
    pub forced: bool,
    pub stopped: bool,
    pub paused_rate: u64,
    pub peak: Peak,
    pub arrived: u64,
    pub since_ms: u64,
}

impl HeldCommand {
    /// What a hot reload must carry for `pid`: a command admission has
    /// stopped, or has resumed but not yet continued, or that Start now
    /// admitted for good.
    pub fn of(pid: u32, entry: &Entry) -> Option<Self> {
        if entry.wait.is_none() && !entry.stopped && !entry.forced {
            return None;
        }
        Some(Self {
            identity: inspect(pid).ok()?.0,
            wait: entry.wait,
            admitted: entry.admitted,
            forced: entry.forced,
            stopped: entry.stopped,
            paused_rate: entry.paused_rate,
            peak: entry.peak.clone(),
            arrived: entry.arrived,
            since_ms: entry.since_ms,
        })
    }

    /// Admission's view of the command in the program that adopts it: as
    /// stopped as it was, so that whatever resumes it also continues the
    /// process.
    fn into_entry(self) -> Entry {
        Entry {
            arrived: self.arrived,
            wait: self.wait,
            admitted: self.admitted,
            forced: self.forced,
            holdable: true,
            stopped: self.stopped,
            paused_rate: self.paused_rate,
            peak: self.peak,
            since_ms: self.since_ms,
            ..Entry::default()
        }
    }
}

/// What the previous program handed over, until the watch of the adopted
/// process registers the command it names.
static ADOPTED: std::sync::Mutex<BTreeMap<u32, HeldCommand>> =
    std::sync::Mutex::new(BTreeMap::new());

/// Remembers the previous program's waiting commands and Start now overrides.
/// Their watches start after this, for the processes the handover names.
pub fn adopt_admission(held: Vec<HeldCommand>) {
    ADOPTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .extend(held.into_iter().map(|held| (held.identity.pid, held)));
}

/// The handed-over command at `pid`, unless the PID now names another process.
fn take_adopted(pid: u32) -> Option<HeldCommand> {
    let held = ADOPTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&pid)?;
    inspect(pid)
        .is_ok_and(|(current, _)| sampling::same_birth(&current, &held.identity))
        .then_some(held)
}

/// Whether the previous program handed over the command that is `identity`.
/// Its parent shell ran several jobs, whoever is left of them now.
pub fn handed_over(identity: &ProcessIdentity) -> bool {
    ADOPTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&identity.pid)
        .is_some_and(|held| sampling::same_birth(identity, &held.identity))
}

/// The machine-wide part of admission, under the pool.
pub struct Ledger {
    arrivals: u64,
    resumed_at: BTreeMap<u8, Instant>,
    /// When a command was last stopped for filling the disk.
    filler_at: Option<Instant>,
    /// The free bytes of each volume a command works in or sends output to, over the
    /// last seconds: how fast the volume is really being filled.
    free_seen: BTreeMap<u64, VecDeque<(Instant, u64)>>,
    /// The owner whose command started last for each reason: the next one in
    /// line is the following owner's.
    served: BTreeMap<u8, String>,
    /// Since when a command has been paused for memory, and the room the pool
    /// had then.
    stall: Option<(Instant, u64)>,
    pub stall_window: Duration,
    pub peaks: Peaks,
}

enum PauseDecision {
    Paused(Arc<Mutex<Observation>>),
    Settling,
    Unavailable,
}

/// The volume holding a path: which one it is, its free bytes and its size.
#[derive(Clone, Copy, Debug)]
pub struct Space {
    pub id: u64,
    pub free: u64,
    pub total: u64,
}
pub type Volume = dyn Fn(&Path) -> Option<Space> + Send + Sync;

/// What one pass needs from the pool.
pub struct Room<'a> {
    /// Memory left under the pressure line.
    pub memory: u64,
    pub memory_protection: bool,
    pub disk_protection: bool,
    /// What the pool keeps for the machine: memory below it is short.
    pub margin: u64,
    /// Bytes per second everything that runs grows by: memory below it is
    /// short too, since it would be gone in a second.
    pub growing: u64,
    /// The machine or its bounding cgroup is short of physical memory.
    pub pressured: bool,
    /// The machine's free memory, not the pool's ceiling, set `memory`.
    pub host_bound: bool,
    pub light: u64,
    pub growth_room: u64,
    /// The whole pool: what a command can never exceed, however long it waits.
    pub capacity: u64,
    pub volume: &'a Volume,
    /// Remaining binary predictions cover the whole domain. Descendant entries
    /// reserve only growth beyond them, independently for each resource.
    pub launches: &'a BTreeMap<String, super::launch::Reservation>,
    pub launch_memory: BTreeMap<String, u64>,
}

impl Room<'_> {
    /// Memory is short: pause the newest growing command.
    pub fn tight(&self) -> bool {
        self.memory_protection && self.pressured && self.memory < self.margin.max(self.growing)
    }

    /// A paused command that grows at `rate` continues only if the pool then
    /// stays out of short memory for `AHEAD` seconds at the rate of everything
    /// that runs; otherwise the next sample would pause it again. Returns the
    /// memory that takes and that rate.
    fn growth_room_needed(&self, rate: u64) -> (u64, u64) {
        let growing = self.growing.saturating_add(rate);
        let needed = self
            .margin
            .max(growing)
            .saturating_add(growing.saturating_mul(AHEAD));
        (needed, growing)
    }
}

/// Release every wait whose resource is disabled or whose memory emergency
/// ended. Disabling a resource must not leave a stopped command stranded. A
/// command held before it started for room it does not fit keeps waiting
/// while memory protection is on, emergency or not: only the line in turn
/// (`resume`) starts it, when its room is there.
pub fn release_unprotected(
    members: &[Arc<Mutex<Observation>>],
    protection: bool,
    emergency: bool,
    disk: bool,
) -> Vec<Arc<Mutex<Observation>>> {
    let memory = protection && emergency;
    let mut changed = Vec::new();
    for member in members {
        let mut observation = member.lock().unwrap_or_else(|e| e.into_inner());
        let mut released = false;
        for (pid, entry) in observation.admission.iter_mut() {
            if !memory {
                entry.refused = None;
            }
            if !disk {
                entry.filling = None;
            }
            if !entry.exhausted()
                && entry.wait.is_some_and(|wait| match wait {
                    Wait::Held(WaitReason::Memory) => !protection,
                    Wait::Paused(WaitReason::Memory) => !memory,
                    Wait::Held(WaitReason::Disk) | Wait::Paused(WaitReason::Disk) => !disk,
                })
            {
                let wait = entry.wait;
                entry.stop_waiting();
                released = true;
                if let Some(wait) = wait {
                    entry.decision(
                        *pid,
                        "released",
                        wait.reason(),
                        match wait.reason() {
                            WaitReason::Memory if !protection => {
                                "memory protection is off for this machine"
                            }
                            WaitReason::Memory => "the memory emergency ended",
                            WaitReason::Disk => "disk protection is off for this machine",
                        },
                        serde_json::json!({}),
                    );
                }
            }
        }
        if released {
            changed.push(member.clone());
        }
    }
    changed
}

impl Ledger {
    pub fn new(file: Option<PathBuf>) -> Self {
        Self {
            arrivals: 0,
            resumed_at: BTreeMap::new(),
            filler_at: None,
            free_seen: BTreeMap::new(),
            served: BTreeMap::new(),
            stall: None,
            stall_window: STALL,
            peaks: Peaks::load(file),
        }
    }

    /// Whether a heavy command runs now whose end would free room: a launch
    /// that holds a heavy reservation, or a command of an observed workload
    /// holding at least `light` (a job's own process counts while its launch
    /// is alive; a provider's or a shell's long-lived root never does).
    pub fn heavy_running(
        &self,
        members: &[Arc<Mutex<Observation>>],
        light: u64,
        launches: &BTreeMap<String, super::launch::Reservation>,
    ) -> bool {
        launches.values().any(|launch| launch.memory >= light)
            || members.iter().any(|member| {
                let member = member.lock().unwrap_or_else(|e| e.into_inner());
                let launched = launches.contains_key(&member.unit);
                member
                    .commands
                    .iter()
                    .any(|command| (launched || !command.root) && command.resident >= light)
                    // Admitted with a heavy predicted peak, not grown yet: its
                    // peak is already reserved, so it counts as running (the
                    // rule `State::running` applies).
                    || member.admission.values().any(|entry| {
                        entry.admitted
                            && entry.wait.is_none()
                            && entry
                                .expected
                                .as_ref()
                                .is_some_and(|peak| peak.memory >= light)
                    })
            })
    }

    /// Growth beyond each domain's already-reserved binary prediction.
    pub fn reserved_memory(
        &self,
        members: &[Arc<Mutex<Observation>>],
        light: u64,
        launch_memory: &BTreeMap<String, u64>,
    ) -> u64 {
        let mut units = BTreeMap::<String, u64>::new();
        for member in members {
            let member = member.lock().unwrap_or_else(|e| e.into_inner());
            let reserved = units.entry(member.unit.clone()).or_default();
            for entry in member
                .admission
                .values()
                .filter(|entry| entry.admitted && entry.wait.is_none())
            {
                *reserved = reserved.saturating_add(
                    entry
                        .expected
                        .as_ref()
                        .filter(|peak| peak.memory >= light)
                        .map_or(0, |peak| peak.memory.saturating_sub(entry.resident)),
                );
            }
        }
        units
            .iter()
            .map(|(unit, reserved)| {
                reserved.saturating_sub(launch_memory.get(unit).copied().unwrap_or(0))
            })
            .fold(0, u64::saturating_add)
    }

    /// Read consumed writes before the caller samples filesystem free space.
    pub fn reserved_disk(
        &self,
        members: &[Arc<Mutex<Observation>>],
        light: u64,
        launches: &BTreeMap<String, super::launch::Reservation>,
        volume: &Volume,
    ) -> BTreeMap<u64, u64> {
        let mut units = BTreeMap::<(String, u64), u64>::new();
        for member in members {
            let member = member.lock().unwrap_or_else(|e| e.into_inner());
            for entry in member
                .admission
                .values()
                .filter(|entry| entry.admitted && entry.wait.is_none())
            {
                let writes = entry
                    .expected
                    .as_ref()
                    .filter(|peak| peak.volume_writes >= light)
                    .map_or(0, |peak| peak.volume_writes.saturating_sub(entry.writes));
                if writes == 0 {
                    continue;
                }
                if let Some(space) = entry.predicted_disk(volume) {
                    let total = units.entry((member.unit.clone(), space.id)).or_default();
                    *total = total.saturating_add(writes);
                }
            }
        }
        let mut reserved = BTreeMap::<u64, u64>::new();
        for ((unit, volume), writes) in units {
            let covered = launches
                .get(&unit)
                .filter(|launch| launch.volume == volume)
                .map_or(0, |launch| launch.writes);
            let total = reserved.entry(volume).or_default();
            *total = total.saturating_add(writes.saturating_sub(covered));
        }
        reserved
    }

    /// Records the current workload's commands: new ones arrive, ended ones
    /// leave their peak for the next run of the same command.
    pub fn register(&mut self, current: &Arc<Mutex<Observation>>, light: u64) {
        let mut observation = current.lock().unwrap_or_else(|e| e.into_inner());
        let observation = &mut *observation;
        let submissions = &mut observation.submissions;
        let now = std::time::Instant::now();
        let live = observation
            .commands
            .iter()
            .filter(|command| !command.root)
            .map(|command| command.pid)
            .collect::<std::collections::BTreeSet<_>>();
        let ended = observation
            .admission
            .keys()
            .filter(|pid| !live.contains(pid))
            .copied()
            .collect::<Vec<_>>();
        for pid in ended {
            let Some(entry) = observation.admission.remove(&pid) else {
                continue;
            };
            let heavy = entry.peak.memory >= light;
            let Some(seen) = entry.seen.as_ref() else {
                if heavy {
                    entry.decision(
                        pid,
                        "forgot",
                        WaitReason::Memory,
                        "it ended without a recognised command line, so its peak is not kept for its next run",
                        serde_json::json!({"peak_bytes": entry.peak.memory}),
                    );
                }
                continue;
            };
            // Row 541 (2026-11-26): the OS killed a 72.9 GB run, and the next run
            // was started because that peak "fitted". A peak the OS cut off is
            // a lower bound; the next run starts unknown, and only a pause or
            // the runaway horizon can stop its growth.
            if entry.os_may_have_cut_it_off() {
                if heavy {
                    entry.decision(
                        pid,
                        "forgot",
                        WaitReason::Memory,
                        "it ended while the system was killing processes for lack of memory, so the peak it reached is not a size to start it from",
                        serde_json::json!({"peak_bytes": entry.peak.memory}),
                    );
                }
                continue;
            }
            let kept = self.peaks.record(
                &seen.key,
                Peak {
                    exact: seen.exact,
                    ..entry.peak.clone()
                },
                light,
            );
            if heavy {
                entry.decision(
                    pid,
                    if kept { "remembered" } else { "forgot" },
                    WaitReason::Memory,
                    if kept {
                        "it ended; its peak is kept, so its next run waits when the pool cannot fit it"
                    } else {
                        "it ended; its peak was not kept"
                    },
                    serde_json::json!({"peak_bytes": entry.peak.memory}),
                );
            }
        }
        // A shell that was one job's command and now runs several has handed
        // that job to a command of its own: the prediction and the admission
        // go with the job, or both would be reserved for the same peak.
        let handed = observation
            .commands
            .iter()
            .filter(|command| !command.root && !observation.admission.contains_key(&command.pid))
            .filter_map(|command| {
                let (shell, _) = observation.admission.iter().find(|(pid, entry)| {
                    **pid != command.pid
                        && entry
                            .seen
                            .as_ref()
                            .is_some_and(|seen| seen.pid == command.effective)
                })?;
                Some((*shell, command.pid))
            })
            .collect::<Vec<_>>();
        for (shell, job) in handed {
            self.arrivals += 1;
            if let Some(entry) = observation.admission.get_mut(&shell) {
                let handed = entry.hand_job_over(self.arrivals);
                observation.admission.insert(job, handed);
            }
        }
        for command in observation.commands.iter().filter(|command| !command.root) {
            let entry = match observation.admission.entry(command.pid) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(vacant) => {
                    if let Some(held) = take_adopted(command.pid) {
                        // Still waiting, or still forced, as in the previous program.
                        self.arrivals = self.arrivals.max(held.arrived);
                        let entry = vacant.insert(held.into_entry());
                        entry.seen = recognise(command.effective);
                        entry.expected = entry
                            .seen
                            .as_ref()
                            .and_then(|seen| self.peaks.get(&seen.key));
                        entry
                    } else {
                        // Who started it is not known yet: asked again next sample.
                        let Some(holdable) = submissions.claim(command.pid, command.group, now)
                        else {
                            continue;
                        };
                        self.arrivals += 1;
                        vacant.insert(Entry {
                            arrived: self.arrivals,
                            holdable,
                            os_oom_kills: os_oom_kills(),
                            ..Entry::default()
                        })
                    }
                }
            };
            // A shell that ran one command at a time is the entry's command;
            // when the command it followed has ended and the shell is back
            // at its prompt, that run is over: its peak is kept for the next
            // run, and the next one is judged afresh, not as the shell's
            // growth. (The shell outlives its commands, so the entry would
            // otherwise never end and nothing would be remembered.)
            if entry.admitted
                && entry.wait.is_none()
                && entry.seen.as_ref().is_some_and(|seen| {
                    seen.pid != command.pid
                        && seen.pid != command.effective
                        && inspect(seen.pid).is_err()
                })
            {
                let cut_off = entry.os_may_have_cut_it_off();
                let kept = !cut_off
                    && entry.seen.as_ref().is_some_and(|seen| {
                        self.peaks.record(
                            &seen.key,
                            Peak {
                                exact: seen.exact,
                                ..entry.peak.clone()
                            },
                            light,
                        )
                    });
                if entry.peak.memory >= light {
                    entry.decision(
                        command.pid,
                        if kept { "remembered" } else { "forgot" },
                        WaitReason::Memory,
                        if kept {
                            "its run ended at the shell's prompt; its peak is kept, so the next run waits when the pool cannot fit it"
                        } else if cut_off {
                            "its run ended at the shell's prompt while the system was killing processes for lack of memory, so the peak it reached is not a size to start it from"
                        } else {
                            "its run ended at the shell's prompt; its peak was not kept"
                        },
                        serde_json::json!({"peak_bytes": entry.peak.memory}),
                    );
                }
                self.arrivals += 1;
                *entry = Entry {
                    arrived: self.arrivals,
                    holdable: entry.holdable,
                    os_oom_kills: os_oom_kills(),
                    ..Entry::default()
                };
            }
            entry.resident = command.resident;
            entry.writes = command.writes;
            entry.peak.memory = entry.peak.memory.max(command.resident);
            entry.peak.writes = entry.peak.writes.max(command.writes);
            if let Some(output) = observation
                .disk_writes
                .get(&command.pid)
                .and_then(|outputs| outputs.iter().max_by_key(|output| output.written))
                .filter(|output| output.written > entry.peak.volume_writes)
            {
                entry.peak.volume = ReceivingVolume::capture(output);
                entry.peak.volume_writes = output.written;
            }
            // A command line that could not be read when it was admitted (a
            // process mid-exec shows none) is read again, so its peak is kept.
            if entry.admitted && entry.wait.is_none() && entry.seen.is_none() {
                entry.seen = recognise(command.effective);
            }
            // Until it is decided, follow a shell to the command it runs —
            // including when a shell replaces itself in place via `exec`
            // (same PID, new program).
            if !entry.admitted && entry.wait.is_none() {
                let changed_pid = entry
                    .seen
                    .as_ref()
                    .is_none_or(|seen| seen.pid != command.effective);
                if changed_pid {
                    entry.seen = recognise(command.effective);
                    entry.expected = entry
                        .seen
                        .as_ref()
                        .and_then(|seen| self.peaks.get(&seen.key));
                } else if entry
                    .seen
                    .as_ref()
                    .is_some_and(|seen| program_changed(command.effective, seen))
                {
                    if let Some(fresh) = recognise(command.effective) {
                        entry.expected = self.peaks.get(&fresh.key);
                        entry.seen = Some(fresh);
                    }
                }
            }
        }
    }

    /// One admission pass after a sample of `current`. Returns whether the
    /// pool may stop a command (nothing could be paused instead).
    pub fn pass(
        &mut self,
        members: &[Arc<Mutex<Observation>>],
        current: &Arc<Mutex<Observation>>,
        room: &Room,
    ) -> bool {
        let mut changed = release_unprotected(
            members,
            room.memory_protection,
            room.pressured,
            room.disk_protection,
        );
        let mut state = State::read(members, room);
        self.hold(current, room, &mut state);
        let mut may_stop = false;
        if room.tight() {
            match self.pause(members, WaitReason::Memory, |entry, command| {
                (entry.resident >= room.light
                    && command.growth >= GROWING
                    && Some(entry.arrived) != state.oldest)
                    .then_some(command.steady_growth)
            }) {
                PauseDecision::Paused(owner) => changed.push(owner),
                PauseDecision::Settling => {}
                PauseDecision::Unavailable => may_stop = true,
            }
        }
        // Paused commands keep their memory, so a tight pool stays tight
        // until one of them finishes. When nothing heavy runs any more, the
        // next in line continues anyway: one command always makes progress.
        if !room.tight() || !state.heavy_running {
            if let Some(owner) = self.resume(members, WaitReason::Memory, &mut state, room) {
                changed.push(owner);
            }
        }
        // A paused writer keeps its space, so nothing pauses for a full disk:
        // below half the floor the process filling it is stopped, with its
        // reason, and the others carry on.
        if let Some(owner) = room
            .disk_protection
            .then(|| self.stop_filler(members, room))
            .flatten()
        {
            changed.push(owner);
        }
        if let Some(owner) = self.resume(members, WaitReason::Disk, &mut state, room) {
            changed.push(owner);
        }
        let state = State::read(members, room);
        number(members, &self.served, room, &state);
        for owner in changed {
            if !Arc::ptr_eq(&owner, current) {
                let control = owner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .control
                    .clone();
                if let Some(control) = control {
                    let _ = control.send(WatchCommand::Apply);
                }
            }
        }
        may_stop
    }

    /// Whether a command has stayed paused for memory for the stall window
    /// without the pool gaining room: what the paused commands hold is then
    /// never freed by waiting. A paused command continues only with room to
    /// grow, so it can wait with memory above the pressure line too. Starts
    /// over once it ends.
    pub fn stalled(&mut self, members: &[Arc<Mutex<Observation>>], room: &Room) -> bool {
        if !room.pressured || youngest_paused(members).is_none() {
            self.stall = None;
            return false;
        }
        let (since, base) = *self.stall.get_or_insert((Instant::now(), room.memory));
        if room.memory >= base.saturating_add(room.light) {
            self.stall = Some((Instant::now(), room.memory));
            return false;
        }
        if since.elapsed() < self.stall_window {
            return false;
        }
        self.stall = None;
        true
    }

    /// Marks the command filling a volume that is short: below half its
    /// floor, or full within the fill horizon at the rate the kernel's
    /// commands write to it. A runaway writer goes first, the fastest of
    /// them; otherwise the writer that wrote the most among those still
    /// writing there. A person's own command is never chosen.
    fn stop_filler(
        &mut self,
        members: &[Arc<Mutex<Observation>>],
        room: &Room,
    ) -> Option<Arc<Mutex<Observation>>> {
        if self
            .filler_at
            .is_some_and(|at| at.elapsed() < FILLER_SETTLE)
        {
            return None;
        }
        let lost = self.free_loss(members, room);
        // Free-space loss identifies pressure, never an unobserved writer.
        let writers = writers(members);
        let mut chosen: Option<((bool, u64), &Writer, Filling)> = None;
        for writer in &writers {
            // A descriptor can close or be reused between samples.
            let Some(disk) =
                disk_room(room.volume, &writer.path).filter(|disk| disk.id == writer.volume)
            else {
                continue;
            };
            // The rate the volume is really being filled at: what its free space lost.
            let observed = lost.get(&writer.volume).map_or(0, |(rate, _)| *rate);
            let below = disk.free < disk.floor / 2;
            let near_full =
                observed > 0 && disk.free < observed.saturating_mul(FILL_HORIZON_SECONDS);
            // Within the fill horizon only a runaway is stopped, the fastest of them: any
            // agent command writing this fast to that volume, an overwriter too (an accepted
            // cost in a real emergency, Miguel 11-24).
            // Below half the floor, as before this rule: only a writer with evidence that it
            // uses the room (its open files growing, or the volume visibly losing room) is a
            // candidate; a writer that rewrites what it holds on a steady volume frees nothing.
            let consuming = writer.grown >= GROWING || observed >= GROWING;
            if !((below && consuming) || (near_full && writer.rate >= RUNAWAY_WRITE)) {
                continue;
            }
            let rank = if writer.rate >= RUNAWAY_WRITE {
                (true, writer.rate)
            } else {
                (false, writer.written)
            };
            if chosen.as_ref().is_some_and(|(best, ..)| *best >= rank) {
                continue;
            }
            chosen = Some((
                rank,
                writer,
                Filling {
                    free: disk.free,
                    floor: disk.floor,
                    rate: writer.rate,
                    written: writer.written,
                    deleted_open: writer.deleted_open,
                    full_in: (!below).then(|| disk.free / observed.max(1)),
                },
            ));
        }
        let (_, writer, filling) = chosen?;
        let mut observation = writer.member.lock().unwrap_or_else(|e| e.into_inner());
        observation.admission.get_mut(&writer.pid)?.filling = Some(filling);
        self.filler_at = Some(Instant::now());
        Some(writer.member.clone())
    }

    /// How fast each volume a command sends output to is losing free space,
    /// bytes a second over the last seconds. A volume seen for the first time
    /// has lost nothing yet.
    fn free_loss(
        &mut self,
        members: &[Arc<Mutex<Observation>>],
        room: &Room,
    ) -> BTreeMap<u64, (u64, PathBuf)> {
        let now = Instant::now();
        let mut seen = BTreeMap::<u64, (u64, PathBuf)>::new();
        for member in members {
            let observation = member.lock().unwrap_or_else(|e| e.into_inner());
            for output in observation.disk_writes.values().flatten() {
                if seen.contains_key(&output.id) {
                    continue;
                }
                if let Some(disk) =
                    disk_room(room.volume, &output.path).filter(|disk| disk.id == output.id)
                {
                    seen.insert(output.id, (disk.free, output.path.clone()));
                }
            }
            // The volume each command works in is watched from the moment the command is
            // known, so a copy's first sample already has the free space from before it began.
            for cwd in observation
                .admission
                .values()
                .filter_map(|entry| entry.seen.as_ref()?.cwd.as_deref())
            {
                if let Some(disk) = disk_room(room.volume, cwd) {
                    seen.entry(disk.id)
                        .or_insert_with(|| (disk.free, cwd.to_path_buf()));
                }
            }
        }
        self.free_seen.retain(|id, _| seen.contains_key(id));
        let mut lost = BTreeMap::new();
        for (id, (free, path)) in seen {
            let history = self.free_seen.entry(id).or_default();
            history.push_back((now, free));
            while history
                .front()
                .is_some_and(|(at, _)| now.duration_since(*at) > FREE_WINDOW)
            {
                history.pop_front();
            }
            let Some(&(first_at, first_free)) = history.front() else {
                continue;
            };
            let elapsed = now.duration_since(first_at);
            let rate = if elapsed >= FREE_LOSS_MIN {
                (first_free.saturating_sub(free) as u128 * 1000 / elapsed.as_millis().max(1)) as u64
            } else {
                0
            };
            lost.insert(id, (rate, path));
        }
        lost
    }

    /// The commands of `current` marked as filling the disk; each is reported
    /// once.
    pub fn take_fillers(&mut self, current: &Arc<Mutex<Observation>>) -> Vec<(u32, Filling)> {
        let mut observation = current.lock().unwrap_or_else(|e| e.into_inner());
        observation
            .admission
            .iter_mut()
            .filter_map(|(pid, entry)| Some((*pid, entry.filling.take()?)))
            .collect()
    }

    /// The commands of `current` that can never fit the pool, with the peak
    /// they are known to reach; each is reported once.
    pub fn take_refused(&mut self, current: &Arc<Mutex<Observation>>) -> Vec<(u32, u64)> {
        let mut observation = current.lock().unwrap_or_else(|e| e.into_inner());
        observation
            .admission
            .iter_mut()
            .filter_map(|(pid, entry)| Some((*pid, entry.refused.take()?)))
            .collect()
    }

    /// New commands of `current` with a known heavy peak start only with room
    /// for it; otherwise they are held before they grow.
    fn hold(&mut self, current: &Arc<Mutex<Observation>>, room: &Room, state: &mut State) {
        let mut observation = current.lock().unwrap_or_else(|e| e.into_inner());
        let unit = observation.unit.clone();
        for (pid, entry) in observation.admission.iter_mut() {
            let pid = *pid;
            if entry.admitted || entry.forced || entry.wait.is_some() {
                continue;
            }
            let Some(expected) = entry.expected.clone() else {
                // Unknown: light until it grows.
                entry.admitted = entry.resident >= room.light;
                if entry.admitted {
                    entry.decision(
                        pid,
                        "admitted",
                        WaitReason::Memory,
                        "no earlier run of it is known, so it can only be paused if it grows into a short pool",
                        serde_json::json!({"room_bytes": room.memory}),
                    );
                }
                continue;
            };
            if room.memory_protection
                && room.pressured
                && entry.holdable
                && expected.memory > room.capacity
            {
                // Only the line that reached the peak is refused for it: another
                // line with the same normalized key (-j1 for -j16) starts as an
                // unknown command and is judged by what it uses.
                if entry
                    .seen
                    .as_ref()
                    .is_some_and(|seen| seen.exact == expected.exact)
                {
                    entry.refused = Some(expected.memory);
                    entry.admitted = true;
                    entry.decision(
                        pid,
                        "refused",
                        WaitReason::Memory,
                        "its last run needed more than the whole pool, so it can never fit here",
                        serde_json::json!({"need_bytes": expected.memory, "pool_bytes": room.capacity}),
                    );
                } else {
                    entry.expected = None;
                }
                continue;
            }
            let need = entry.memory_ahead(room);
            let disk = entry.disk(room);
            let ahead = entry.writes_ahead(room);
            let held = if !entry.holdable {
                None
            } else if room.memory_protection
                && expected.memory >= room.light
                && need > state.memory_room(&unit, room)
                && (state.heavy_running || state.heavy_launched)
            {
                // Before it grows: a command whose known peak does not fit the
                // room left waits for it, healthy machine or not. Holding
                // costs nothing; only running work is spared until pressure.
                Some(Wait::Held(WaitReason::Memory))
            } else if room.disk_protection
                && disk.is_some_and(|disk| ahead > state.spare(disk, &unit, room))
            {
                Some(Wait::Held(WaitReason::Disk))
            } else {
                None
            };
            if let Some(held) = held {
                entry.wait_for(held);
                let free = match held {
                    Wait::Held(WaitReason::Memory) => state.memory_room(&unit, room),
                    Wait::Held(WaitReason::Disk) | Wait::Paused(_) => {
                        disk.map_or(0, |disk| state.spare(disk, &unit, room))
                    }
                };
                entry.decision(
                    pid,
                    "held",
                    held.reason(),
                    match held.reason() {
                        WaitReason::Memory => "its last run peaked above the room left in the pool, so it waits before it grows",
                        WaitReason::Disk => "its last run wrote more than the space left above the volume's floor, so it waits before it writes",
                    },
                    serde_json::json!({
                        "need_bytes": if held.reason() == WaitReason::Memory { need } else { ahead },
                        "free_bytes": free,
                        "peak_bytes": expected.memory,
                    }),
                );
            } else {
                entry.admitted = true;
                if expected.memory >= room.light || disk.is_some() {
                    entry.decision(
                        pid,
                        "started",
                        WaitReason::Memory,
                        "its last peak fits the room left in the pool",
                        serde_json::json!({
                            "need_bytes": need,
                            "free_bytes": state.memory_room(&unit, room),
                            "peak_bytes": expected.memory,
                        }),
                    );
                }
                state.reserve_memory(&unit, need, room);
                if let Some(disk) = disk {
                    state.reserve_disk(disk, ahead, &unit, room);
                }
                state.running(entry, room);
            }
        }
    }

    /// Pauses the newest running command `pausable` selects (it gives the
    /// command's rate).
    fn pause(
        &mut self,
        members: &[Arc<Mutex<Observation>>],
        reason: WaitReason,
        pausable: impl Fn(&Entry, &pool::CommandUse) -> Option<u64>,
    ) -> PauseDecision {
        let mut newest: Option<(u64, u32, u64, &Arc<Mutex<Observation>>)> = None;
        let mut settling = false;
        for member in members {
            let observation = member.lock().unwrap_or_else(|e| e.into_inner());
            for command in &observation.commands {
                let Some(entry) = observation.admission.get(&command.pid) else {
                    continue;
                };
                if !entry.holdable || entry.wait.is_some() || entry.forced {
                    continue;
                }
                if entry.settling() {
                    settling = true;
                    continue;
                }
                if let Some(rate) = pausable(entry, command) {
                    if newest.is_none_or(|(arrived, ..)| entry.arrived > arrived) {
                        newest = Some((entry.arrived, command.pid, rate, member));
                    }
                }
            }
        }
        let Some((_, pid, rate, member)) = newest else {
            return if settling {
                PauseDecision::Settling
            } else {
                PauseDecision::Unavailable
            };
        };
        if let Some(entry) = member
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .admission
            .get_mut(&pid)
        {
            entry.wait_for(Wait::Paused(reason));
            entry.paused_rate = rate;
            entry.decision(
                pid,
                "paused",
                reason,
                "it was growing into a pool short of memory; paused instead of stopping one",
                serde_json::json!({"rate_bytes_per_second": rate}),
            );
        }
        PauseDecision::Paused(member.clone())
    }

    /// Starts the first eligible command in the owners' fair line. A full
    /// volume must not block commands whose receiving volume has room.
    fn resume(
        &mut self,
        members: &[Arc<Mutex<Observation>>],
        reason: WaitReason,
        state: &mut State,
        room: &Room,
    ) -> Option<Arc<Mutex<Observation>>> {
        if self
            .resumed_at
            .get(&(reason as u8))
            .is_some_and(|at| at.elapsed() < SETTLE)
        {
            return None;
        }
        for (member, pid) in line(members, reason, self.served.get(&(reason as u8))) {
            let mut observation = member.lock().unwrap_or_else(|e| e.into_inner());
            let unit = observation.unit.clone();
            let entry = observation.admission.get_mut(&pid)?;
            if state.blocked_by(entry, &unit, reason, room).is_some() {
                continue;
            }
            let volume = entry.disk(room);
            state.reserve_memory(&unit, entry.memory_ahead(room), room);
            if let Some(volume) = volume {
                state.reserve_disk(volume, entry.writes_ahead(room), &unit, room);
            }
            let was = entry.wait;
            let free = state.memory_room(&unit, room);
            let needs = need(entry, reason, room);
            entry.stop_waiting();
            entry.admitted = true;
            entry.decision(
                pid,
                if matches!(was, Some(Wait::Paused(_))) {
                    "resumed"
                } else {
                    "started"
                },
                reason,
                if state.heavy_running || state.heavy_launched {
                    "it is next in line and the room it needs is free"
                } else {
                    "nothing heavy runs any more, so the next in line goes on"
                },
                serde_json::json!({"need_bytes": needs, "free_bytes": free}),
            );
            state.running(entry, room);
            let unit = observation.unit.clone();
            drop(observation);
            self.served.insert(reason as u8, unit);
            self.resumed_at.insert(reason as u8, Instant::now());
            return Some(member);
        }
        None
    }
}

/// A command exhaustion may act on: its top process, what it holds, where it
/// runs, and whether it is the workload itself (a job, a provider).
pub struct Candidate {
    pub pid: u32,
    pub resident: u64,
    pub member: Arc<Mutex<Observation>>,
    pub root: bool,
}

/// The commands exhaustion may act on: agent commands the kernel recognised
/// that are not waiting for another reason, and workloads themselves.
pub fn exhaustion_candidates(members: &[Arc<Mutex<Observation>>]) -> Vec<Candidate> {
    let mut found = Vec::new();
    for member in members {
        let observation = member.lock().unwrap_or_else(|e| e.into_inner());
        for command in &observation.commands {
            if command.root {
                if observation.exempt.contains(&command.pid) {
                    continue;
                }
                found.push(Candidate {
                    pid: command.pid,
                    resident: command.resident,
                    member: member.clone(),
                    root: true,
                });
                continue;
            }
            let Some(entry) = observation.admission.get(&command.pid) else {
                continue;
            };
            // A command its owner started by hand is never held again.
            if (entry.wait.is_some() && !entry.exhausted()) || entry.forced {
                continue;
            }
            found.push(Candidate {
                pid: command.pid,
                resident: command.resident,
                member: member.clone(),
                root: false,
            });
        }
    }
    found
}

/// The command as its agent typed it, for the lines the policy writes.
pub fn command_text(observation: &Observation, pid: u32) -> String {
    observation
        .admission
        .get(&pid)
        .and_then(|entry| entry.seen.as_ref())
        .map(|seen| seen.line.clone())
        .or_else(|| {
            observation
                .samples
                .iter()
                .find(|sample| sample.pid == pid)
                .map(|sample| sample.command.clone())
        })
        .unwrap_or_else(|| format!("pid {pid}"))
}

/// Pauses the command for exhaustion; whether there was one to pause.
pub fn exhaustion_pause(member: &Arc<Mutex<Observation>>, pid: u32, note: ExhaustionNote) -> bool {
    let mut observation = member.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = observation.admission.get_mut(&pid) else {
        return false;
    };
    entry.wait_for(Wait::Paused(WaitReason::Memory));
    entry.exhaustion = Some(note);
    true
}

/// Marks a command the policy is about to stop, so its stop reads as the policy's.
pub fn exhaustion_mark(member: &Arc<Mutex<Observation>>, pid: u32, note: ExhaustionNote) {
    let mut observation = member.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = observation.admission.get_mut(&pid) {
        entry.exhaustion = Some(note);
    }
}

/// Lets an exhaustion-paused command run again. Its note stays until the
/// watch has told the resume, so the continue line is the policy's own.
pub fn exhaustion_release(member: &Arc<Mutex<Observation>>, pid: u32) {
    let mut observation = member.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = observation.admission.get_mut(&pid) {
        entry.stop_waiting();
    }
}

/// A command waiting on memory that already started: it holds memory and
/// makes no progress.
pub struct PausedCommand {
    pub pid: u32,
    arrived: u64,
    /// When it began to wait (Unix ms).
    pub since_ms: u64,
    pub resident: u64,
    pub control: std::sync::mpsc::Sender<WatchCommand>,
}

/// What kept a paused command from continuing: the resource that had too
/// little room, the room left for it and what it needs to go on.
pub enum Blocked {
    Memory {
        left: u64,
        need: u64,
    },
    /// The memory room covers what it needs, but not growing on: `growing`
    /// bytes per second is what everything running and it would grow by, and
    /// staying out of short memory for that takes `need`.
    Growth {
        left: u64,
        need: u64,
        growing: u64,
    },
    Disk {
        spare: u64,
        need: u64,
    },
}

/// The newest command paused on memory. When the pool is full and nothing
/// else can pause, it yields before a running command does: it has made the
/// least progress, and the oldest running command can then finish.
pub fn youngest_paused(members: &[Arc<Mutex<Observation>>]) -> Option<PausedCommand> {
    waiting_by(
        members,
        0,
        |wait| matches!(wait, Wait::Paused(WaitReason::Memory)),
        |waiting| waiting.arrived,
        |_, _| Some(()),
    )
    .map(|(command, ())| command)
}

/// The newest command waiting on memory, including a held launcher, that
/// cannot continue after `waited_ms`, with the resource and figures keeping it.
pub fn blocked_waiting(
    members: &[Arc<Mutex<Observation>>],
    waited_ms: u64,
    room: &Room,
) -> Option<(PausedCommand, Blocked)> {
    let state = State::read(members, room);
    waiting_by(
        members,
        waited_ms,
        |wait| wait.reason() == WaitReason::Memory,
        |waiting| waiting.arrived,
        |entry, unit| state.blocked_by(entry, unit, WaitReason::Memory, room),
    )
}

/// The command paused on memory that holds the most: ending it frees the most.
pub fn largest_paused(members: &[Arc<Mutex<Observation>>]) -> Option<PausedCommand> {
    waiting_by(
        members,
        0,
        |wait| matches!(wait, Wait::Paused(WaitReason::Memory)),
        |waiting| waiting.resident,
        |_, _| Some(()),
    )
    .map(|(command, ())| command)
}

fn waiting_by<T>(
    members: &[Arc<Mutex<Observation>>],
    waited_ms: u64,
    waits: impl Fn(&Wait) -> bool,
    rank: impl Fn(&PausedCommand) -> u64,
    verdict: impl Fn(&Entry, &str) -> Option<T>,
) -> Option<(PausedCommand, T)> {
    let now = crate::session::unix_epoch_ms();
    let mut best: Option<(u64, PausedCommand, T)> = None;
    for member in members {
        let observation = member.lock().unwrap_or_else(|e| e.into_inner());
        let Some(control) = observation.control.clone() else {
            continue;
        };
        for command in &observation.commands {
            let Some(entry) = observation.admission.get(&command.pid) else {
                continue;
            };
            if entry.exhausted()
                || !entry.wait.as_ref().is_some_and(&waits)
                || now.saturating_sub(entry.since_ms) < waited_ms
            {
                continue;
            }
            let Some(found) = verdict(entry, &observation.unit) else {
                continue;
            };
            let paused = PausedCommand {
                pid: command.pid,
                arrived: entry.arrived,
                since_ms: entry.since_ms,
                resident: command.resident,
                control: control.clone(),
            };
            let score = rank(&paused);
            if best.as_ref().is_none_or(|(best, ..)| score > *best) {
                best = Some((score, paused, found));
            }
        }
    }
    best.map(|(_, command, found)| (command, found))
}

/// Machine-wide facts one pass decides on.
struct State {
    /// Growth admitted commands still have ahead toward their expected peak.
    reserved: u64,
    /// The oldest running heavy command: never paused, so work progresses.
    oldest: Option<u64>,
    /// Something heavy runs, so waiting can make room.
    heavy_running: bool,
    /// A job or Room command holding at least the light bar runs (its peak may
    /// be unknown, so it has no entry): a command held for room waits for it too.
    heavy_launched: bool,
    /// Writes admitted commands still have ahead, by volume.
    disk: BTreeMap<u64, u64>,
    memory_by_unit: BTreeMap<String, u64>,
    writes_by_unit: BTreeMap<(String, u64), u64>,
}
impl State {
    fn memory_credit(&self, unit: &str, room: &Room) -> u64 {
        room.launch_memory
            .get(unit)
            .copied()
            .unwrap_or(0)
            .saturating_sub(self.memory_by_unit.get(unit).copied().unwrap_or(0))
    }

    /// What keeps a waiting command from continuing now, `None` when it can.
    /// Both resources must have room: what it waited for, and the other one
    /// for the peak it is known to reach. Memory is named first when both
    /// lack it.
    fn blocked_by(
        &self,
        entry: &Entry,
        unit: &str,
        reason: WaitReason,
        room: &Room,
    ) -> Option<Blocked> {
        let (memory, disk) = match reason {
            WaitReason::Memory => (need(entry, reason, room), entry.writes_ahead(room)),
            WaitReason::Disk => (entry.memory_ahead(room), need(entry, reason, room)),
        };
        let left = self.memory_room(unit, room);
        let paused_memory =
            reason == WaitReason::Memory && matches!(entry.wait, Some(Wait::Paused(_)));
        // A held command is judged by the room, an emergency or not (the same
        // test `hold` made); a paused one continues by the emergency's rules.
        let judged = room.pressured || matches!(entry.wait, Some(Wait::Held(_)));
        let waits_on_heavy = self.heavy_running
            || (self.heavy_launched && matches!(entry.wait, Some(Wait::Held(_))));
        if room.memory_protection && judged && waits_on_heavy && memory > left {
            return Some(Blocked::Memory { left, need: memory });
        }
        if room.memory_protection && room.pressured && self.heavy_running && paused_memory {
            let (need, growing) = room.growth_room_needed(entry.paused_rate);
            if room.memory < need {
                return Some(Blocked::Growth {
                    left: room.memory,
                    need,
                    growing,
                });
            }
        }
        let spare = self.spare(entry.disk(room)?, unit, room);
        (disk > spare).then_some(Blocked::Disk { spare, need: disk })
    }

    fn memory_room(&self, unit: &str, room: &Room) -> u64 {
        room.memory
            .saturating_sub(self.reserved.saturating_sub(self.memory_credit(unit, room)))
    }

    fn disk_credit(&self, volume: u64, unit: &str, room: &Room) -> u64 {
        room.launches
            .get(unit)
            .filter(|launch| launch.volume == volume)
            .map_or(0, |launch| launch.writes)
            .saturating_sub(
                self.writes_by_unit
                    .get(&(unit.to_string(), volume))
                    .copied()
                    .unwrap_or(0),
            )
    }

    /// Available space includes the requesting domain's unused reservation.
    fn spare(&self, disk: Disk, unit: &str, room: &Room) -> u64 {
        disk.above_floor().saturating_sub(
            self.disk
                .get(&disk.id)
                .copied()
                .unwrap_or(0)
                .saturating_sub(self.disk_credit(disk.id, unit, room)),
        )
    }

    fn reserve_memory(&mut self, unit: &str, bytes: u64, room: &Room) {
        let extra = bytes.saturating_sub(self.memory_credit(unit, room));
        self.reserved = self.reserved.saturating_add(extra);
        let total = self.memory_by_unit.entry(unit.to_string()).or_default();
        *total = total.saturating_add(bytes);
    }

    fn reserve_disk(&mut self, disk: Disk, bytes: u64, unit: &str, room: &Room) {
        let extra = bytes.saturating_sub(self.disk_credit(disk.id, unit, room));
        let total = self.disk.entry(disk.id).or_default();
        *total = total.saturating_add(extra);
        let total = self
            .writes_by_unit
            .entry((unit.to_string(), disk.id))
            .or_default();
        *total = total.saturating_add(bytes);
    }

    /// Notes a command that runs now: the rest of the pass must see it as the
    /// heavy work it is, however it came to run.
    fn running(&mut self, entry: &Entry, room: &Room) {
        let heavy = entry.resident >= room.light
            || entry.admitted
                && entry
                    .expected
                    .as_ref()
                    .is_some_and(|peak| peak.memory >= room.light);
        if heavy {
            self.heavy_running = true;
            self.oldest = Some(
                self.oldest
                    .map_or(entry.arrived, |oldest| oldest.min(entry.arrived)),
            );
        }
    }

    fn read(members: &[Arc<Mutex<Observation>>], room: &Room) -> Self {
        let mut state = State {
            reserved: room
                .launch_memory
                .values()
                .copied()
                .fold(0, u64::saturating_add),
            oldest: None,
            heavy_running: room
                .launches
                .values()
                .any(|launch| launch.memory >= room.light),
            disk: BTreeMap::new(),
            memory_by_unit: BTreeMap::new(),
            writes_by_unit: BTreeMap::new(),
            heavy_launched: false,
        };
        for launch in room.launches.values() {
            let total = state.disk.entry(launch.volume).or_default();
            *total = total.saturating_add(launch.writes);
        }
        for member in members {
            let observation = member.lock().unwrap_or_else(|e| e.into_inner());
            let launched = room.launches.contains_key(&observation.unit);
            if observation.commands.iter().any(|command| {
                (launched || !command.root)
                    && command.resident >= room.light
                    && observation
                        .admission
                        .get(&command.pid)
                        .is_none_or(|entry| entry.wait.is_none())
            }) {
                state.heavy_launched = true;
            }
            for entry in observation.admission.values() {
                if entry.wait.is_some() {
                    continue;
                }
                if entry.admitted {
                    state.reserve_memory(&observation.unit, entry.memory_ahead(room), room);
                    let ahead = entry.writes_ahead(room);
                    if let Some(disk) = entry.disk(room).filter(|_| ahead > 0) {
                        state.reserve_disk(disk, ahead, &observation.unit, room);
                    }
                }
                state.running(entry, room);
            }
        }
        state
    }
}

/// What a waiting command still needs to continue.
fn need(entry: &Entry, reason: WaitReason, room: &Room) -> u64 {
    let expected = entry.expected.as_ref().map(|peak| match reason {
        WaitReason::Memory => peak.memory.saturating_sub(entry.resident),
        WaitReason::Disk => peak.volume_writes.saturating_sub(entry.writes),
    });
    match entry.wait {
        Some(Wait::Held(_)) => expected.unwrap_or(room.growth_room),
        // It continues only with room for its typical growth before the
        // pause, so a burst does not strand it and a stopped sample cannot
        // make a fast grower continue and pause again at once.
        _ => expected
            .filter(|need| *need > 0)
            .unwrap_or(room.growth_room)
            .max(entry.paused_rate.saturating_mul(AHEAD)),
    }
}

/// The waiting commands for `reason` in the order they start: an owner's by
/// arrival, one per owner in turn, so one owner's ten builds cannot starve the
/// others. The owners take turns in name order, the one after `served` first
/// (the one waiting longest when none has started yet).
fn line(
    members: &[Arc<Mutex<Observation>>],
    reason: WaitReason,
    served: Option<&String>,
) -> Vec<(Arc<Mutex<Observation>>, u32)> {
    let mut owners = BTreeMap::<String, Vec<(u64, Arc<Mutex<Observation>>, u32)>>::new();
    for member in members {
        let observation = member.lock().unwrap_or_else(|e| e.into_inner());
        for (pid, entry) in &observation.admission {
            if !entry.exhausted() && entry.wait.is_some_and(|wait| wait.reason() == reason) {
                owners.entry(observation.unit.clone()).or_default().push((
                    entry.arrived,
                    member.clone(),
                    *pid,
                ));
            }
        }
    }
    let mut owners = owners.into_iter().collect::<Vec<_>>();
    for (_, waiting) in &mut owners {
        waiting.sort_by_key(|(arrived, ..)| *arrived);
    }
    let first = match served {
        Some(served) => owners.iter().position(|(unit, _)| unit > served),
        None => (0..owners.len()).min_by_key(|owner| owners[*owner].1[0].0),
    };
    owners.rotate_left(first.unwrap_or(0));
    let mut line = Vec::new();
    for turn in 0..owners
        .iter()
        .map(|(_, waiting)| waiting.len())
        .max()
        .unwrap_or(0)
    {
        for (_, waiting) in &owners {
            if let Some((_, member, pid)) = waiting.get(turn) {
                line.push((member.clone(), *pid));
            }
        }
    }
    line
}

/// Writes each waiting command's place in line, need and free room, for
/// clients.
fn number(
    members: &[Arc<Mutex<Observation>>],
    served: &BTreeMap<u8, String>,
    room: &Room,
    state: &State,
) {
    for reason in [WaitReason::Memory, WaitReason::Disk] {
        let line = line(members, reason, served.get(&(reason as u8)));
        for (position, (member, pid)) in line.into_iter().enumerate() {
            let mut observation = member.lock().unwrap_or_else(|e| e.into_inner());
            let unit = observation.unit.clone();
            let Some(entry) = observation.admission.get_mut(&pid) else {
                continue;
            };
            entry.position = position as u32 + 1;
            entry.need = match (reason, entry.expected.as_ref()) {
                (WaitReason::Memory, Some(peak)) => peak.memory,
                (WaitReason::Disk, Some(peak)) => peak.volume_writes,
                _ => entry.resident + room.growth_room,
            };
            entry.free = match reason {
                WaitReason::Memory => state.memory_room(&unit, room),
                WaitReason::Disk => entry
                    .disk(room)
                    .map_or(0, |disk| state.spare(disk, &unit, room)),
            };
        }
    }
}

/// How many processes the OS's out-of-memory killer has killed so far
/// (`oom_kill` of `/proc/vmstat`).
fn os_oom_kills() -> Option<u64> {
    #[cfg(any(test, feature = "test-support"))]
    if crate::is_test_harness() {
        return TEST_OS_OOM_KILLS.with(std::cell::Cell::get);
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/vmstat")
            .ok()?
            .lines()
            .find_map(|line| line.strip_prefix("oom_kill "))?
            .trim()
            .parse()
            .ok()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static TEST_OS_OOM_KILLS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

pub fn light(ceiling: u64) -> u64 {
    MAX_LIGHT.min(ceiling / 16)
}

pub fn growth_room(ceiling: u64) -> u64 {
    MAX_GROWTH_ROOM.min(ceiling / 8)
}

/// An agent's command writing to one volume, as far as the samples can tell.
struct Writer<'a> {
    member: &'a Arc<Mutex<Observation>>,
    pid: u32,
    volume: u64,
    path: PathBuf,
    /// What it writes to the volume: all it writes when it sends output to this
    /// volume only, otherwise the growth of its open files there.
    rate: u64,
    /// What its open files there grew by: allocation seen.
    grown: u64,
    written: u64,
    deleted_open: u64,
}

/// The agents' commands writing now, each with the volume it writes to.
fn writers<'a>(members: &'a [Arc<Mutex<Observation>>]) -> Vec<Writer<'a>> {
    // A shared writable file can grow because of either holder. Neither
    // command supplies destructive evidence for that receiving volume.
    let mut holders = BTreeMap::<(u64, u64), usize>::new();
    for member in members {
        let observation = member.lock().unwrap_or_else(|e| e.into_inner());
        for command in &observation.commands {
            for output in observation
                .disk_writes
                .get(&command.pid)
                .into_iter()
                .flatten()
            {
                for inode in output.open.union(&output.files) {
                    *holders.entry((output.id, *inode)).or_default() += 1;
                }
            }
        }
    }
    let mut writers = Vec::new();
    for member in members {
        let observation = member.lock().unwrap_or_else(|e| e.into_inner());
        for command in &observation.commands {
            let Some(entry) = observation.admission.get(&command.pid) else {
                continue;
            };
            if !entry.holdable || command.write_growth < GROWING {
                continue;
            }
            let outputs = observation
                .disk_writes
                .get(&command.pid)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let shared = |output: &disk_use::VolumeWrites| {
                output.open.union(&output.files).any(|inode| {
                    holders
                        .get(&(output.id, *inode))
                        .is_none_or(|count| *count != 1)
                })
            };
            // A command sending output to one volume only, through files
            // nobody else holds, writes all it writes there: a copy of many
            // files shows no file growing from one sample to the next.
            let receiving = outputs
                .iter()
                .filter(|output| output.receiving)
                .collect::<Vec<_>>();
            // Standard streams may go to another volume: their writes are in
            // the command's rate too, so the rate then says nothing about this one.
            let only = match receiving.as_slice() {
                [output]
                    if !shared(output) && outputs.iter().all(|other| other.id == output.id) =>
                {
                    Some(output.id)
                }
                _ => None,
            };
            for output in outputs {
                // A command sending output to one volume only writes all it writes
                // there: a copy of many short-lived files shows no file growing
                // from one sample to the next. Otherwise only the growth of its
                // open files counts for the volume.
                let only_here = only == Some(output.id);
                let grown = if output.files.is_empty() {
                    0
                } else {
                    output.rate.min(command.write_rate)
                };
                let (rate, written) = if only_here {
                    (command.write_rate, output.written.max(command.writes))
                } else {
                    (output.rate.min(command.write_rate), output.written)
                };
                if rate < GROWING || shared(output) || (!only_here && output.files.is_empty()) {
                    continue;
                }
                writers.push(Writer {
                    member,
                    pid: command.pid,
                    volume: output.id,
                    path: output.path.clone(),
                    rate,
                    grown,
                    written,
                    deleted_open: command.deleted_open,
                });
            }
        }
    }
    writers
}

/// A volume's free bytes against its floor.
#[derive(Clone, Copy)]
pub struct Disk {
    pub id: u64,
    free: u64,
    floor: u64,
}
impl Disk {
    pub fn below_floor(self) -> bool {
        self.free < self.floor
    }

    pub fn above_floor(self) -> u64 {
        self.free.saturating_sub(self.floor)
    }
}

/// The volume holding `path`, with its floor.
fn disk_room(volume: &Volume, path: &Path) -> Option<Disk> {
    let space = volume(path)?;
    Some(Disk {
        id: space.id,
        free: space.free,
        floor: (space.total / 100).clamp(64 * MIB, DISK_FLOOR),
    })
}

/// The volume holding `path`: its id, free bytes and floor.
pub fn volume_floor(path: &Path) -> Option<(u64, u64, u64)> {
    let disk = disk_room(&statvfs, path)?;
    Some((disk.id, disk.free, disk.floor))
}

#[cfg(unix)]
pub fn statvfs(path: &Path) -> Option<Space> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let id = std::fs::metadata(path).ok()?.dev();
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: the path is NUL-terminated and the buffer is one statvfs.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statvfs succeeded and filled the buffer.
    let stat = unsafe { stat.assume_init() };
    // The field widths differ by platform (u64 on Linux, u32 on macOS).
    #[allow(clippy::unnecessary_cast)]
    let (block, available, blocks) = (
        stat.f_frsize as u64,
        stat.f_bavail as u64,
        stat.f_blocks as u64,
    );
    // Anonymous memory files are regular writable files too, but Linux reports
    // no filesystem capacity for them. That is not evidence of a full disk.
    if block == 0 || blocks == 0 {
        return None;
    }
    Some(Space {
        id,
        free: available.saturating_mul(block),
        total: blocks.saturating_mul(block),
    })
}

#[cfg(not(unix))]
pub fn statvfs(_path: &Path) -> Option<Space> {
    None
}

struct ProcessProgram {
    argv: Vec<String>,
    cwd: Option<PathBuf>,
    program: Option<Vec<u8>>,
}

/// Reads a process's argv and cwd. The key ignores numbers and hex runs
/// (temporary names, ports, ids) so reruns of one command share it.
fn recognise(pid: u32) -> Option<Seen> {
    let ProcessProgram { argv, cwd, program } = arguments_with_program(pid)?;
    if argv.is_empty() {
        return None;
    }
    let mut seen = seen_argv(pid, &argv, cwd);
    seen.program = program;
    Some(seen)
}

/// Whether `pid` replaced its program in place (e.g. `exec`) since `seen` was recorded.
/// Costs one `/proc/<pid>/cmdline` read on Linux (or one `proc_pidinfo(PROC_PIDUNIQIDENTIFIERINFO)`
/// syscall on macOS) per existing sample of an undecided command; never spawns a process or adds a
/// timer.
fn program_changed(pid: u32, seen: &Seen) -> bool {
    let Some(previous) = seen.program.as_deref() else {
        return false;
    };
    let Some(current) = program_fingerprint(pid) else {
        return false;
    };
    current.as_slice() != previous
}

pub fn seen_argv(pid: u32, argv: &[String], cwd: Option<PathBuf>) -> Seen {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    let mut exact = sha2::Sha256::new();
    for argument in argv {
        hash.update(normalize(argument).as_bytes());
        hash.update([0]);
        exact.update(argument.as_bytes());
        exact.update([0]);
    }
    if let Some(cwd) = &cwd {
        hash.update(cwd.to_string_lossy().as_bytes());
    }
    let key = hash
        .finalize()
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let exact = exact.finalize();
    Seen {
        pid,
        key,
        exact: u64::from_le_bytes(exact[..8].try_into().expect("a digest has eight bytes")),
        line: display(argv),
        cwd,
        program: None,
    }
}

fn normalize(argument: &str) -> String {
    let mut normalized = String::with_capacity(argument.len());
    let mut run = String::new();
    for character in argument.chars().chain(std::iter::once(' ')) {
        if character.is_ascii_hexdigit() {
            run.push(character);
            continue;
        }
        if run.len() >= 6 || (!run.is_empty() && run.chars().all(|c| c.is_ascii_digit())) {
            normalized.push('#');
        } else {
            normalized.push_str(&run);
        }
        run.clear();
        normalized.push(character);
    }
    normalized.pop();
    normalized
}

/// The command a person recognises: a shell's `-c` script (the inner text of
/// an `eval '...'` wrapper), else the argv.
pub fn display(argv: &[String]) -> String {
    let shell = argv.first().is_some_and(|program| {
        matches!(
            program
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .trim_start_matches('-'),
            "sh" | "bash" | "dash" | "zsh" | "ksh" | "fish"
        )
    });
    let script = shell
        .then(|| {
            argv.iter()
                .position(|argument| argument == "-c")
                .and_then(|at| argv[at + 1..].iter().find(|a| !a.starts_with('-')))
        })
        .flatten();
    let line = match script {
        Some(script) => script
            .split_once("eval '")
            .and_then(|(_, inner)| quoted_text(inner))
            .unwrap_or_else(|| script.clone()),
        None => argv.join(" "),
    };
    // Before it is cut: the text goes to the kernel log and to the memory view.
    let line = crate::secret_redaction::redact_secrets(&line)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    match line.char_indices().nth(160) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line,
    }
}

/// The text of a single-quoted shell word, read from after its opening quote. A quote inside it is
/// written `'"'"'` or `'\''`.
pub(super) fn quoted_text(mut rest: &str) -> Option<String> {
    let mut text = String::new();
    loop {
        let (part, after) = rest.split_once('\'')?;
        text.push_str(part);
        let Some(next) = ["\"'\"'", "\\''"]
            .iter()
            .find_map(|quote| after.strip_prefix(quote))
        else {
            return Some(text);
        };
        text.push('\'');
        rest = next;
    }
}

/// The words `pid` was started with.
pub fn arguments_of(pid: u32) -> Option<Vec<String>> {
    arguments_with_program(pid).map(|program| program.argv)
}

#[cfg(target_os = "linux")]
fn program_fingerprint(pid: u32) -> Option<Vec<u8>> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    (!raw.is_empty()).then_some(raw)
}

#[cfg(target_os = "linux")]
fn arguments_with_program(pid: u32) -> Option<ProcessProgram> {
    let raw = program_fingerprint(pid)?;
    let argv = raw
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect();
    Some(ProcessProgram {
        argv,
        cwd: std::fs::read_link(format!("/proc/{pid}/cwd")).ok(),
        program: Some(raw),
    })
}

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Default)]
struct ProcUniqIdentifierInfo {
    uuid: [u8; 16],
    unique: u64,
    parent_unique: u64,
    version: u32,
    parent_version: u32,
    reserved: [u64; 2],
}

#[cfg(target_os = "macos")]
fn program_fingerprint(pid: u32) -> Option<Vec<u8>> {
    // PROC_PIDUNIQIDENTIFIERINFO (flavor 17): `p_idversion` increments on every
    // `execve`, including same-binary exec with new arguments, with one syscall.
    const PROC_PIDUNIQIDENTIFIERINFO: libc::c_int = 17;
    let mut unique = ProcUniqIdentifierInfo::default();
    let size = std::mem::size_of_val(&unique) as libc::c_int;
    // SAFETY: `unique` is a C-layout `proc_uniqidentifierinfo` buffer of `size` bytes.
    let read = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            PROC_PIDUNIQIDENTIFIERINFO,
            0,
            (&mut unique as *mut ProcUniqIdentifierInfo).cast(),
            size,
        )
    };
    if read != size {
        return None;
    }
    let mut bytes = Vec::with_capacity(12);
    bytes.extend_from_slice(&unique.unique.to_le_bytes());
    bytes.extend_from_slice(&unique.version.to_le_bytes());
    Some(bytes)
}

#[cfg(target_os = "macos")]
fn arguments_with_program(pid: u32) -> Option<ProcessProgram> {
    // Capture the exec-version fingerprint BEFORE spawning `ps`: if `pid` calls
    // `exec` while `ps` runs, the next sample sees a newer fingerprint and
    // re-recognises instead of masking the exec behind stale argv.
    let program = program_fingerprint(pid);
    let output = crate::process_spawn::command("ps")
        .args(["-o", "args=", "-p", &pid.to_string()])
        .bounded_output()
        .ok()?;
    let argv = String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .map(str::to_string)
        .collect();
    let mut info = std::mem::MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: the buffer is one proc_vnodepathinfo of the size passed.
    let read = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    let cwd = (read == size).then(|| {
        // SAFETY: proc_pidinfo filled the whole buffer; the path is NUL-terminated.
        let info = unsafe { info.assume_init() };
        let path = unsafe { std::ffi::CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr().cast()) };
        PathBuf::from(path.to_string_lossy().into_owned())
    });
    Some(ProcessProgram { argv, cwd, program })
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn program_fingerprint(_pid: u32) -> Option<Vec<u8>> {
    None
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn arguments_with_program(_pid: u32) -> Option<ProcessProgram> {
    None
}

/// Storage I/O, shared by admission and the session process feed. Unreadable
/// counters stay unknown in the feed rather than looking like zero usage.
#[cfg(target_os = "linux")]
pub fn disk_io(pid: u32) -> Option<(u64, u64)> {
    let io = std::fs::read_to_string(format!("/proc/{pid}/io")).ok()?;
    let counter = |name: &str| {
        io.lines()
            .find_map(|line| line.strip_prefix(name))?
            .trim()
            .parse()
            .ok()
    };
    Some((counter("read_bytes:")?, counter("write_bytes:")?))
}

#[cfg(target_os = "macos")]
pub fn disk_io(pid: u32) -> Option<(u64, u64)> {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: the buffer is one rusage_info_v2, the flavor asked for.
    let read = unsafe {
        libc::proc_pid_rusage(
            pid as libc::c_int,
            libc::RUSAGE_INFO_V2,
            info.as_mut_ptr().cast(),
        )
    };
    if read != 0 {
        return None;
    }
    // SAFETY: proc_pid_rusage succeeded and filled the buffer.
    let info = unsafe { info.assume_init() };
    Some((info.ri_diskio_bytesread, info.ri_diskio_byteswritten))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn disk_io(_pid: u32) -> Option<(u64, u64)> {
    None
}

pub fn written(pid: u32) -> u64 {
    disk_io(pid).map_or(0, |(_, written)| written)
}

/// Expected peaks by command key, kept across kernel restarts.
pub struct Peaks {
    known: BTreeMap<String, Peak>,
    file: Option<PathBuf>,
}
impl Peaks {
    fn load(file: Option<PathBuf>) -> Self {
        let known = file
            .as_ref()
            .and_then(|file| std::fs::read(file).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self { known, file }
    }

    pub fn get(&self, key: &str) -> Option<Peak> {
        self.known.get(key).cloned()
    }

    /// Light runs of an unknown command are not worth remembering.
    pub fn remember(&mut self, key: &str, peak: Peak, light: u64) -> bool {
        if peak.memory < light && peak.writes < light && !self.known.contains_key(key) {
            return false;
        }
        if self.known.len() >= REMEMBERED && !self.known.contains_key(key) {
            let Some(first) = self.known.keys().next().cloned() else {
                return false;
            };
            self.known.remove(&first);
        }
        self.known.insert(key.to_string(), peak);
        true
    }

    pub fn record(&mut self, key: &str, peak: Peak, light: u64) -> bool {
        if !self.remember(key, peak, light) {
            return false;
        }
        if let Some(file) = &self.file {
            let written = serde_json::to_vec(&self.known)
                .map_err(std::io::Error::other)
                .and_then(|bytes| {
                    let partial = file.with_extension("partial");
                    std::fs::write(&partial, bytes)?;
                    std::fs::rename(partial, file)
                });
            if let Err(error) = written {
                crate::logging::warn_with_fields(
                    "process_resources.admission_peaks",
                    "expected command peaks could not be saved; they are kept until the kernel stops",
                    serde_json::json!({"error": error.to_string()}),
                );
            }
        }
        true
    }
}

#[cfg(test)]
mod ledger_tests;

#[cfg(test)]
mod display_tests {
    use super::*;

    #[test]
    fn the_line_takes_one_command_per_owner_in_turn() {
        let owner = |unit: &str, arrivals: &[u64]| {
            Arc::new(Mutex::new(Observation {
                unit: unit.into(),
                admission: arrivals
                    .iter()
                    .map(|arrived| {
                        (
                            *arrived as u32,
                            Entry {
                                arrived: *arrived,
                                wait: Some(Wait::Held(WaitReason::Memory)),
                                ..Entry::default()
                            },
                        )
                    })
                    .collect(),
                ..Observation::default()
            }))
        };
        let members = [owner("a", &[1, 2, 3]), owner("b", &[4]), owner("c", &[5])];
        let order = line(&members, WaitReason::Memory, None)
            .into_iter()
            .map(|(_, pid)| pid)
            .collect::<Vec<_>>();
        assert_eq!(order, [1, 4, 5, 2, 3]);
        assert!(line(&members, WaitReason::Disk, None).is_empty());
    }

    #[test]
    fn a_shell_wrapped_command_reads_as_the_command_and_reruns_share_a_key() {
        let wrapped = [
            "/bin/bash",
            "-c",
            "-l",
            "source /home/u/.snap/snapshot-bash-1730000000-a1b2c3.sh && eval 'cargo build --release' < /dev/null",
        ]
        .map(String::from);
        assert_eq!(display(&wrapped), "cargo build --release");
        // Row 1964: quotes inside the command are part of it.
        for quote in [r#"'"'"'"#, r"'\''"] {
            let script = format!(
                "eval 'rg -n {quote}pear{quote} src | head -3' < /dev/null && pwd -P >| '/tmp/x'"
            );
            assert_eq!(
                display(&["/bin/bash", "-c", &script].map(String::from)),
                "rg -n 'pear' src | head -3"
            );
        }
        let script = r#"eval 'curl -H '"'"'Authorization: Bearer abcdef0123456789abcdef'"'"' https://service.test' < /dev/null"#;
        let shown = display(&["/bin/bash", "-c", script].map(String::from));
        assert!(!shown.contains("abcdef0123456789"), "{shown}");
        assert!(shown.starts_with("curl -H 'Authorization:"), "{shown}");
        assert_eq!(
            display(&["sh", "-c", "pnpm   test"].map(String::from)),
            "pnpm test"
        );
        assert_eq!(display(&["git", "status"].map(String::from)), "git status");
        assert_eq!(
            normalize("/tmp/claude-4f3a9c1d-cwd"),
            normalize("/tmp/claude-77aa01bc-cwd")
        );
        assert_ne!(normalize("cargo build"), normalize("cargo test"));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod launcher_pause_tests {
    fn process_state(pid: u32) -> char {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .unwrap()
            .rsplit_once(") ")
            .unwrap()
            .1
            .chars()
            .next()
            .unwrap()
    }

    /// A stop signal is delivered after `kill` returns: the process stops when it next runs.
    fn wait_until_stopped(pid: u32) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let state = process_state(pid);
            if state == 'T' {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "process {pid} was not stopped, its state is {state}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    use super::super::pressure_tests::{domain, pool, settle, until, Workload};
    use super::*;

    #[test]
    fn l9_a_launcher_paused_after_its_single_job_sample_completes() {
        let pool = pool(4096);
        let mut shell = Workload::gated(
            domain(&pool, "promotion-race", false),
            &[("jobs", "sh \"$0/jobs.sh\" \"$0\"".into())],
        );
        std::fs::write(shell.dir.join("jobs.sh"),
            "sleep 3 &\necho $! > \"$1/first.pid.tmp\" && mv \"$1/first.pid.tmp\" \"$1/first.pid\"\nwhile [ ! -e \"$1/second\" ]; do :; done\nsleep 4 &\necho $! > \"$1/second.pid.tmp\" && mv \"$1/second.pid.tmp\" \"$1/second.pid\"\nwait\necho done > \"$1/done.tmp\" && mv \"$1/done.tmp\" \"$1/done\"\n").unwrap();
        shell.go(&["jobs"]);
        until("first.pid was not written", || {
            shell.dir.join("first.pid").exists()
        });
        let root = shell.domain.state.lock().unwrap().root;
        let launcher = shell.pid("jobs") as u32;
        let first = shell.pid("first") as u32;
        let mut tree = sampling::ProcessTree::new(root);
        until("launcher did not resolve to first job", || {
            tree.sample()
                .is_ok_and(|samples| tree.effective(launcher, &samples) == first)
        });
        let samples = tree.sample().unwrap();
        assert_eq!(tree.effective(launcher, &samples), first);
        let watched = Arc::new(Mutex::new(Observation::default()));
        let mut entry = Entry::predicted(first, Peak::default(), true, &shell.dir);
        entry.wait = Some(Wait::Paused(WaitReason::Memory));
        watched.lock().unwrap().admission.insert(launcher, entry);
        // The second fork happens after the table sample, before its pause is applied.
        std::fs::write(shell.dir.join("second"), "").unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while !shell.dir.join("second.pid").exists() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        super::super::admit(&tree, &watched);
        wait_until_stopped(launcher);
        settle(1);
        let samples = tree.sample().unwrap();
        watched.lock().unwrap().commands = tree
            .commands(&samples)
            .into_iter()
            .map(|(pid, (resident, _))| pool::CommandUse {
                pid,
                resident,
                effective: tree.effective(pid, &samples),
                root: pid == root,
                deleted_open: 0,
                group: None,
                growth: 0,
                measured_growth: 0,
                steady_growth: 0,
                writes: 0,
                write_growth: 0,
                write_rate: 0,
            })
            .collect();
        let mut admission = Ledger::new(None);
        admission.register(&watched, 512 * MIB);
        super::super::admit(&tree, &watched);
        wait_until_stopped(first);
        watched
            .lock()
            .unwrap()
            .admission
            .get_mut(&first)
            .unwrap()
            .force();
        super::super::admit(&tree, &watched);
        let until = Instant::now() + Duration::from_secs(6);
        while !shell.dir.join("done").exists() {
            assert!(
                Instant::now() < until,
                "the launcher stayed stopped after its jobs completed"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!shell.alive("first"));
    }

    #[test]
    fn row2376_a_shell_that_execs_a_known_heavy_command_is_held_and_light_exec_is_not() {
        struct KillOnDrop(std::process::Child);
        impl Drop for KillOnDrop {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        let dir = crate::test_support::TestTempDir::new("row2376-exec");
        let gate = dir.path().join("go");
        let spawn_shell = |exec_line: &str| {
            let script = format!("while [ ! -e \"$1\" ]; do sleep 0.02; done; exec {exec_line}");
            KillOnDrop(
                std::process::Command::new("sh")
                    .args(["-c", &script, "_", &gate.to_string_lossy()])
                    .current_dir(dir.path())
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .expect("spawn shell"),
            )
        };

        let heavy_child = spawn_shell("/usr/bin/tail -f /dev/null");
        let same_bin_child = spawn_shell("sh -c 'sleep 30; true # row2376-same-binary-heavy'");
        let light_child = spawn_shell("/bin/sleep 30");
        let known_light_child = spawn_shell("/usr/bin/tail -n 0 -f /dev/null");
        let steady_child = KillOnDrop(
            std::process::Command::new("sh")
                .args(["-c", "sleep 30; true"])
                .current_dir(dir.path())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("spawn steady shell"),
        );
        let heavy_pid = heavy_child.0.id();
        let same_bin_pid = same_bin_child.0.id();
        let light_pid = light_child.0.id();
        let known_light_pid = known_light_child.0.id();
        let steady_pid = steady_child.0.id();

        let wait_argv_starts = |pid: u32, prefix: &str| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(argv) = arguments_of(pid) {
                    if argv.first().is_some_and(|a| a.ends_with(prefix)) {
                        return argv;
                    }
                }
                assert!(
                    Instant::now() < deadline,
                    "pid {pid} did not reach argv ending with {prefix:?}; got {:?}",
                    arguments_of(pid)
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let _ = wait_argv_starts(heavy_pid, "sh");
        let _ = wait_argv_starts(same_bin_pid, "sh");
        let _ = wait_argv_starts(light_pid, "sh");
        let _ = wait_argv_starts(known_light_pid, "sh");
        let _ = wait_argv_starts(steady_pid, "sh");

        let cwd = std::fs::canonicalize(dir.path()).ok();
        let heavy_seen = seen_argv(
            heavy_pid,
            &["/usr/bin/tail".into(), "-f".into(), "/dev/null".into()],
            cwd.clone(),
        );
        let same_bin_seen = seen_argv(
            same_bin_pid,
            &[
                "sh".into(),
                "-c".into(),
                "sleep 30; true # row2376-same-binary-heavy".into(),
            ],
            cwd.clone(),
        );
        let light_seen = seen_argv(light_pid, &["/bin/sleep".into(), "30".into()], cwd.clone());
        let known_light_seen = seen_argv(
            known_light_pid,
            &[
                "/usr/bin/tail".into(),
                "-n".into(),
                "0".into(),
                "-f".into(),
                "/dev/null".into(),
            ],
            cwd,
        );
        assert_ne!(heavy_seen.key, light_seen.key);
        assert_ne!(heavy_seen.key, known_light_seen.key);
        assert_ne!(same_bin_seen.key, light_seen.key);

        let gib = 1024 * MIB;
        let light_bar = 512 * MIB;
        let mut ledger = Ledger::new(None);
        assert!(ledger.peaks.remember(
            &heavy_seen.key,
            Peak {
                memory: 4 * gib,
                writes: 0,
                volume: None,
                volume_writes: 0,
                exact: heavy_seen.exact,
            },
            light_bar,
        ));
        assert!(ledger.peaks.remember(
            &same_bin_seen.key,
            Peak {
                memory: 4 * gib,
                writes: 0,
                volume: None,
                volume_writes: 0,
                exact: same_bin_seen.exact,
            },
            light_bar,
        ));
        // Seed a previously-remembered key whose latest peak is well below the light bar:
        // exec'ing it must never be held back for memory.
        assert!(ledger.peaks.remember(
            &known_light_seen.key,
            Peak {
                memory: 2 * gib,
                writes: 0,
                volume: None,
                volume_writes: 0,
                exact: known_light_seen.exact,
            },
            light_bar,
        ));
        assert!(ledger.peaks.remember(
            &known_light_seen.key,
            Peak {
                memory: 16 * MIB,
                writes: 0,
                volume: None,
                volume_writes: 0,
                exact: known_light_seen.exact,
            },
            light_bar,
        ));

        let make_cmd = |pid: u32, resident: u64| pool::CommandUse {
            pid,
            deleted_open: 0,
            group: None,
            resident,
            growth: 0,
            steady_growth: 0,
            measured_growth: 0,
            writes: 0,
            write_growth: 0,
            write_rate: 0,
            effective: pid,
            root: false,
        };

        let busy_owner = Arc::new(Mutex::new(Observation {
            unit: "busy".into(),
            commands: vec![make_cmd(999_001, 2 * gib)],
            admission: [(
                999_001,
                Entry {
                    arrived: 1,
                    admitted: true,
                    holdable: true,
                    resident: 2 * gib,
                    ..Entry::default()
                },
            )]
            .into_iter()
            .collect(),
            ..Observation::default()
        }));

        let watched = Arc::new(Mutex::new(Observation {
            unit: "agent-exec".into(),
            submissions: super::super::submissions::Submissions::new(true),
            commands: vec![
                make_cmd(heavy_pid, 4 * MIB),
                make_cmd(same_bin_pid, 4 * MIB),
                make_cmd(light_pid, 4 * MIB),
                make_cmd(known_light_pid, 4 * MIB),
                make_cmd(steady_pid, 4 * MIB),
            ],
            ..Observation::default()
        }));
        let members = [busy_owner, watched.clone()];
        let empty_launches = BTreeMap::new();
        let vol: Box<Volume> = Box::new(move |_| {
            Some(Space {
                id: 1,
                free: 100 * gib,
                total: 100 * gib,
            })
        });
        let room = Room {
            memory: gib,
            margin: 0,
            growing: 0,
            pressured: false,
            memory_protection: true,
            disk_protection: true,
            host_bound: false,
            light: light_bar,
            growth_room: gib,
            capacity: 64 * gib,
            volume: &*vol,
            launches: &empty_launches,
            launch_memory: BTreeMap::new(),
        };

        // Sample 1: all PIDs are still shells before `exec` -> none is held nor admitted.
        ledger.register(&watched, light_bar);
        ledger.pass(&members, &watched, &room);
        let steady_key_before = {
            let obs = watched.lock().unwrap();
            for pid in [
                heavy_pid,
                same_bin_pid,
                light_pid,
                known_light_pid,
                steady_pid,
            ] {
                assert_eq!(obs.admission[&pid].wait, None);
                assert!(!obs.admission[&pid].admitted);
            }
            obs.admission[&steady_pid]
                .seen
                .as_ref()
                .unwrap()
                .key
                .clone()
        };

        // Trigger `exec`: heavy, same-binary-heavy, unknown-light, and known-light PIDs change
        // program in place; steady_pid does not exec.
        std::fs::write(&gate, b"go").unwrap();
        let _ = wait_argv_starts(heavy_pid, "tail");
        let _ = wait_argv_starts(light_pid, "sleep");
        let _ = wait_argv_starts(known_light_pid, "tail");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(argv) = arguments_of(same_bin_pid) {
                if argv.iter().any(|a| a.contains("row2376-same-binary-heavy"))
                    && !argv.iter().any(|a| a.contains("while [ ! -e"))
                {
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "same-binary exec pid {same_bin_pid} did not change cmdline; got {:?}",
                arguments_of(same_bin_pid)
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        // Sample 2: same PIDs, new programs -> only the known-heavy `exec`s are held.
        ledger.register(&watched, light_bar);
        ledger.pass(&members, &watched, &room);
        {
            let obs = watched.lock().unwrap();
            assert_eq!(
                obs.admission[&heavy_pid].wait,
                Some(Wait::Held(WaitReason::Memory)),
                "known-heavy command exec'd in-place by a shell must be held before growing"
            );
            assert_eq!(
                obs.admission[&same_bin_pid].wait,
                Some(Wait::Held(WaitReason::Memory)),
                "same-binary known-heavy command exec'd in-place must also be held before growing"
            );
            assert_eq!(
                obs.admission[&light_pid].wait, None,
                "unknown light command exec'd in-place by a shell must never be held back"
            );
            assert_eq!(
                obs.admission[&known_light_pid].wait, None,
                "known-light command exec'd in-place by a shell must never be held back"
            );
            assert_eq!(obs.admission[&steady_pid].wait, None);
            assert_eq!(
                obs.admission[&steady_pid].seen.as_ref().unwrap().key,
                steady_key_before
            );
        }
    }
}

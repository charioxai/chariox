//! The ledger's decisions on observed commands, without processes: what a
//! pass holds, pauses and resumes given the room it is shown.
use super::super::submissions::Submissions;
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

const GIB: u64 = 1024 * MIB;
static EMPTY_LAUNCHES: std::sync::LazyLock<BTreeMap<String, super::super::launch::Reservation>> =
    std::sync::LazyLock::new(BTreeMap::new);

/// A 100 GiB volume (floor 10 GiB) with `free` bytes left.
fn volume(free: &Arc<AtomicU64>) -> Box<Volume> {
    let free = free.clone();
    Box::new(move |_| {
        Some(Space {
            id: 1,
            free: free.load(Ordering::SeqCst),
            total: 100 * GIB,
        })
    })
}

fn room<'a>(memory: u64, tight: bool, volume: &'a Volume) -> Room<'a> {
    Room {
        memory,
        margin: if tight { memory + 1 } else { 0 },
        growing: 0,
        pressured: true,
        memory_protection: true,
        disk_protection: true,
        host_bound: false,
        light: 512 * MIB,
        growth_room: GIB,
        capacity: 64 * GIB,
        volume,
        launches: std::sync::LazyLock::force(&EMPTY_LAUNCHES),
        launch_memory: BTreeMap::new(),
    }
}

fn command(pid: u32, resident: u64, growth: u64) -> pool::CommandUse {
    pool::CommandUse {
        pid,
        deleted_open: 0,
        group: None,
        resident,
        growth,
        steady_growth: growth,
        measured_growth: growth,
        writes: 0,
        write_growth: 0,
        write_rate: 0,
        effective: pid,
        root: false,
    }
}

fn entry(arrived: u64, expected: Peak) -> Entry {
    Entry {
        arrived,
        holdable: true,
        expected: Some(expected),
        seen: Some(Seen {
            exact: 0,
            pid: arrived as u32,
            key: format!("key-{arrived}"),
            line: format!("job {arrived}"),
            cwd: Some(PathBuf::from("/scratch")),
        }),
        ..Entry::default()
    }
}

fn owner(
    unit: &str,
    holdable: bool,
    commands: Vec<pool::CommandUse>,
    entries: Vec<(u32, Entry)>,
) -> Arc<Mutex<Observation>> {
    Arc::new(Mutex::new(Observation {
        unit: unit.into(),
        submissions: Submissions::new(holdable),
        disk_writes: commands
            .iter()
            .filter(|command| command.write_growth > 0)
            .map(|command| {
                (
                    command.pid,
                    vec![disk_use::VolumeWrites {
                        id: 1,
                        path: "/scratch/output".into(),
                        written: command.writes,
                        rate: command.write_growth,
                        files: [u64::from(command.pid)].into(),
                        open: [u64::from(command.pid)].into(),
                        written_by_inode: Default::default(),
                        stream_progress_by_inode: Default::default(),
                        position_written_by_inode: Default::default(),
                        receiving: true,
                    }],
                )
            })
            .collect(),
        commands,
        admission: entries.into_iter().collect(),
        ..Observation::default()
    }))
}

fn observed_scratch(current: &Arc<Mutex<Observation>>, written: u64, rate: u64) {
    let mut observation = current.lock().unwrap();
    let outputs = observation.disk_writes.entry(1).or_default();
    outputs.retain(|output| output.id != 1);
    outputs.push(disk_use::VolumeWrites {
        id: 1,
        path: "/scratch/output".into(),
        written,
        rate,
        files: (rate > 0).then_some(901).into_iter().collect(),
        open: [901].into(),
        written_by_inode: [(901, written)].into(),
        stream_progress_by_inode: Default::default(),
        position_written_by_inode: Default::default(),
        receiving: true,
    });
}

fn watched_writers<'a>(
    members: &'a [Arc<Mutex<Observation>>],
    watched: &BTreeMap<u64, (u64, PathBuf)>,
) -> Vec<Writer<'a>> {
    writers(members)
        .into_iter()
        .filter(|writer| watched.contains_key(&writer.volume) && writer.rate >= RUNAWAY_WRITE)
        .collect()
}

fn wait(member: &Arc<Mutex<Observation>>, pid: u32) -> Option<Wait> {
    member.lock().unwrap().admission[&pid].wait
}

/// A peak whose run wrote `writes` bytes to the volume under `/scratch`.
fn scratch(writes: u64) -> Peak {
    Peak {
        writes,
        volume: Some(ReceivingVolume {
            path: "/scratch/output".into(),
            id: 1,
        }),
        volume_writes: writes,
        ..Peak::default()
    }
}

/// Lets the next resume of any reason happen at once.
fn unsettle(ledger: &mut Ledger) {
    ledger.resumed_at.clear();
    ledger.filler_at = None;
}

#[test]
fn a_continued_command_settles_before_memory_can_pause_it_again() {
    let free = Arc::new(AtomicU64::new(50 * GIB));
    let volume = volume(&free);
    let mut ledger = Ledger::new(None);
    let mut first = entry(1, Peak::default());
    first.admitted = true;
    first.resident = 600 * MIB;
    let oldest = owner(
        "oldest",
        true,
        vec![command(1, 600 * MIB, 50 * MIB)],
        vec![(1, first)],
    );
    let mut next = entry(2, Peak::default());
    next.admitted = true;
    next.resident = 600 * MIB;
    next.paused_rate = 50 * MIB;
    next.wait_for(Wait::Paused(WaitReason::Memory));
    next.stopped = true;
    let continued = owner(
        "continued",
        true,
        vec![command(2, 600 * MIB, 50 * MIB)],
        vec![(2, next)],
    );
    let members = vec![oldest.clone(), continued.clone()];
    let ample = room(4 * GIB, false, &volume);
    let mut state = State::read(&members, &ample);
    assert!(ledger
        .resume(&members, WaitReason::Memory, &mut state, &ample)
        .is_some());
    let tight = room(0, true, &volume);

    // The continue may still be waiting in the watch's control channel.
    assert!(!ledger.pass(&members, &continued, &tight));
    assert_eq!(wait(&continued, 2), None);
    continued
        .lock()
        .unwrap()
        .admission
        .get_mut(&2)
        .unwrap()
        .continued();
    assert!(!ledger.pass(&members, &continued, &tight));
    assert_eq!(wait(&continued, 2), None);

    // Pressure still pauses another growing command during this one's settle.
    let mut latest = entry(3, Peak::default());
    latest.admitted = true;
    latest.resident = 600 * MIB;
    let newer = owner(
        "newer",
        true,
        vec![command(3, 600 * MIB, 50 * MIB)],
        vec![(3, latest)],
    );
    let all = vec![oldest.clone(), continued.clone(), newer.clone()];
    assert!(!ledger.pass(&all, &newer, &tight));
    assert_eq!(wait(&newer, 3), Some(Wait::Paused(WaitReason::Memory)));
    assert_eq!(wait(&continued, 2), None);

    continued
        .lock()
        .unwrap()
        .admission
        .get_mut(&2)
        .unwrap()
        .resumed_at = Some(Instant::now() - SETTLE);
    assert!(!ledger.pass(&all, &continued, &tight));
    assert_eq!(wait(&continued, 2), Some(Wait::Paused(WaitReason::Memory)));
    assert_eq!(wait(&oldest, 1), None);
}

fn sample(memory: u64) -> ProcessSample {
    ProcessSample {
        process_id: "binary".into(),
        pid: 1,
        command: "binary".into(),
        resident_set_bytes: memory,
        cpu_millis: 0,
        disk_io_bytes: None,
        sampled_at_ms: 0,
        age_ms: 0,

        disk_written_bytes: None,
        deleted_open_bytes: 0,
        outlived: false,
    }
}

fn reserved_binary(prediction: u64) -> (pool::Pool, Arc<Mutex<Observation>>) {
    let pool = pool::Pool::with_volume(10 * GIB, volume(&Arc::new(AtomicU64::new(100 * GIB))));
    pool.launches.lock().unwrap().insert(
        "binary".into(),
        super::super::launch::Reservation {
            memory: prediction,
            writes: 0,
            volume: 1,
        },
    );
    let entries = [1, 2].map(|pid| {
        let mut entry = entry(
            pid as u64,
            Peak {
                memory: 4 * GIB,
                writes: 0,

                ..Default::default()
            },
        );
        entry.admitted = true;
        (pid, entry)
    });
    let member = owner(
        "binary",
        true,
        vec![command(1, GIB, 32 * MIB), command(2, GIB, 32 * MIB)],
        entries.into(),
    );
    member.lock().unwrap().samples = vec![sample(2 * GIB)];
    pool.join(&member);
    (pool, member)
}

#[test]
fn binary_descendants_with_unused_reservations_keep_growing() {
    for prediction in [9 * GIB, 9 * GIB + 256 * MIB, 9 * GIB + 512 * MIB] {
        let (pool, member) = reserved_binary(prediction);
        for _ in 0..3 {
            pool.enforce(&member, None);
            assert_eq!(wait(&member, 1), None);
            assert_eq!(
                wait(&member, 2),
                None,
                "prediction {prediction} caused false pressure"
            );
        }
    }
}

#[test]
fn paused_binary_descendant_resumes_with_actual_headroom_and_live_reservation() {
    for prediction in [9 * GIB, 9 * GIB + 256 * MIB, 9 * GIB + 512 * MIB] {
        let (pool, member) = reserved_binary(prediction);
        let pressure = owner("pressure", false, vec![], vec![]);
        pressure.lock().unwrap().samples = vec![sample(8 * GIB - 32 * MIB)];
        pool.join(&pressure);
        pool.enforce(&member, None);
        assert_eq!(wait(&member, 1), None, "oldest descendant must progress");
        assert_eq!(wait(&member, 2), Some(Wait::Paused(WaitReason::Memory)));
        pressure.lock().unwrap().samples.clear();
        pool.enforce(&member, None);
        assert_eq!(
            wait(&member, 2),
            None,
            "prediction {prediction} stranded a paused descendant"
        );
        assert_eq!(pool.launches.lock().unwrap()["binary"].memory, prediction);
    }
}

/// A 1500 MiB pool the oldest running command has filled while two younger
/// commands wait, paused, on what they hold: the newest paused command ends
/// for it, with its reason; the middle one and the oldest are not touched,
/// and once the newest's memory is free nothing else is stopped.
#[test]
fn the_newest_paused_command_yields_before_the_oldest_running_one() {
    let pool = pool::Pool::with_volume(1500 * MIB, volume(&Arc::new(AtomicU64::new(100 * GIB))));
    let command_of = |unit: &str, pid: u32, resident: u64, growth: u64, wait: Option<Wait>| {
        let mut waiting = entry(
            pid as u64,
            Peak {
                memory: 800 * MIB,
                ..Default::default()
            },
        );
        waiting.admitted = true;
        waiting.wait = wait;
        let member = owner(
            unit,
            true,
            vec![command(pid, resident, growth)],
            vec![(pid, waiting)],
        );
        let (control, heard) = std::sync::mpsc::channel();
        {
            let mut member = member.lock().unwrap();
            member.samples = vec![sample(resident)];
            member.control = Some(control);
        }
        pool.join(&member);
        (member, heard)
    };
    let paused = Some(Wait::Paused(WaitReason::Memory));
    let (oldest, oldest_heard) = command_of("a", 1, 700 * MIB, 48 * MIB, None);
    let (middle, middle_heard) = command_of("b", 2, 350 * MIB, 0, paused);
    let (newest, newest_heard) = command_of("c", 3, 350 * MIB, 0, paused);
    let stops = |heard: &std::sync::mpsc::Receiver<WatchCommand>| {
        heard
            .try_iter()
            .filter_map(|command| match command {
                WatchCommand::MemoryStop { pid, notice, .. } => Some((pid, notice)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    pool.enforce(&oldest, None);
    let ended = stops(&newest_heard);
    assert_eq!(ended.len(), 1, "the newest paused command was not stopped");
    assert_eq!(ended[0].0, 3);
    assert!(
        ended[0].1.contains("stopped this waiting command"),
        "{}",
        ended[0].1
    );
    assert!(
        stops(&middle_heard).is_empty(),
        "more than the newest was stopped"
    );
    assert!(
        stops(&oldest_heard).is_empty(),
        "the oldest running command was stopped"
    );
    assert_eq!(wait(&oldest, 1), None, "the oldest command was paused");
    assert_eq!(wait(&middle, 2), paused);

    // The newest's memory is free: the pool has room and nobody else yields.
    {
        let mut newest = newest.lock().unwrap();
        newest.samples.clear();
        newest.commands.clear();
    }
    pool.enforce(&oldest, None);
    assert!(stops(&middle_heard).is_empty() && stops(&oldest_heard).is_empty());
}

/// A paused command continues only with room to grow ahead. When memory is
/// above the pressure line but never reaches that room, as the one heavy
/// running command holds what it holds, the pause is no deadlock: after the
/// stall window the paused command ends, and it is not paused again at once.
#[test]
fn a_paused_command_that_never_gets_room_to_grow_ends_after_the_stall_window() {
    let pool = pool::Pool::with_volume(8 * GIB, volume(&Arc::new(AtomicU64::new(100 * GIB))));
    pool.ledger.lock().unwrap().stall_window = Duration::from_millis(50);
    let command_of = |unit: &str, pid: u32, resident: u64, wait: Option<Wait>| {
        let mut entry = entry(pid as u64, Peak::default());
        entry.admitted = true;
        entry.wait = wait;
        entry.since_ms = crate::session::unix_epoch_ms();
        entry.paused_rate = 2 * GIB;
        let member = owner(
            unit,
            true,
            vec![command(pid, resident, 0)],
            vec![(pid, entry)],
        );
        let (control, heard) = std::sync::mpsc::channel();
        {
            let mut member = member.lock().unwrap();
            member.samples = vec![sample(resident)];
            member.control = Some(control);
        }
        pool.join(&member);
        (member, heard)
    };
    let (running, _) = command_of("a", 1, 3 * GIB, None);
    let (paused, heard) = command_of("b", 2, 600 * MIB, Some(Wait::Paused(WaitReason::Memory)));
    let ended = || {
        heard
            .try_iter()
            .filter(|command| matches!(command, WatchCommand::MemoryStop { .. }))
            .count()
    };

    pool.enforce(&running, None);
    assert!(
        matches!(
            paused.lock().unwrap().admission[&2].wait,
            Some(Wait::Paused(_))
        ),
        "the command continued without room to grow"
    );
    assert_eq!(ended(), 0, "it ended before the stall window passed");
    std::thread::sleep(Duration::from_millis(80));
    pool.enforce(&running, None);
    assert_eq!(ended(), 1, "a pause with no way out was never ended");
}

/// A stopped command measures a growth that halves at every sample, but the
/// rate it was paused at stays its own: the room to continue still counts it,
/// so the pause does not end by continuing once the samples have fallen.
#[test]
fn a_stopped_command_whose_measured_growth_halves_stays_paused_and_ends_after_the_stall_window() {
    let pool = pool::Pool::with_volume(8 * GIB, volume(&Arc::new(AtomicU64::new(100 * GIB))));
    pool.ledger.lock().unwrap().stall_window = Duration::from_millis(50);
    let command_of = |unit: &str, pid: u32, resident: u64, wait: Option<Wait>| {
        let mut entry = entry(pid as u64, Peak::default());
        entry.admitted = true;
        entry.wait = wait;
        entry.since_ms = crate::session::unix_epoch_ms();
        entry.paused_rate = 2 * GIB;
        let member = owner(
            unit,
            true,
            vec![command(pid, resident, 0)],
            vec![(pid, entry)],
        );
        let (control, heard) = std::sync::mpsc::channel();
        {
            let mut member = member.lock().unwrap();
            member.samples = vec![sample(resident)];
            member.control = Some(control);
        }
        pool.join(&member);
        (member, heard)
    };
    let (running, _) = command_of("a", 1, 3 * GIB, None);
    let (paused, heard) = command_of("b", 2, 600 * MIB, Some(Wait::Paused(WaitReason::Memory)));
    let ended = || {
        heard
            .try_iter()
            .filter(|command| matches!(command, WatchCommand::MemoryStop { .. }))
            .count()
    };

    for measured in [2 * GIB, GIB, 512 * MIB, 256 * MIB, 128 * MIB, 64 * MIB] {
        paused.lock().unwrap().commands[0].growth = measured;
        pool.enforce(&running, None);
        assert!(
            matches!(
                paused.lock().unwrap().admission[&2].wait,
                Some(Wait::Paused(_))
            ),
            "the command continued once its measured growth fell to {measured}"
        );
    }
    assert_eq!(ended(), 0, "it ended before the stall window passed");
    std::thread::sleep(Duration::from_millis(80));
    pool.enforce(&running, None);
    assert_eq!(ended(), 1, "a pause with no way out was never ended");
}

/// Memory-paused commands keep their memory: when the one running command
/// does not grow or finish either, nothing frees by itself. After the stall
/// window the largest paused command ends, with its reason.
#[test]
fn paused_commands_that_free_nothing_end_the_largest_after_the_stall_window() {
    let pool = pool::Pool::with_volume(1500 * MIB, volume(&Arc::new(AtomicU64::new(100 * GIB))));
    pool.ledger.lock().unwrap().stall_window = Duration::from_millis(50);
    let command_of = |unit: &str, pid: u32, resident: u64, wait: Option<Wait>| {
        let mut waiting = entry(
            pid as u64,
            Peak {
                memory: 800 * MIB,
                ..Default::default()
            },
        );
        waiting.admitted = true;
        waiting.wait = wait;
        waiting.since_ms = crate::session::unix_epoch_ms();
        let member = owner(
            unit,
            true,
            vec![command(pid, resident, 0)],
            vec![(pid, waiting)],
        );
        let (control, heard) = std::sync::mpsc::channel();
        {
            let mut member = member.lock().unwrap();
            member.samples = vec![sample(resident)];
            member.control = Some(control);
        }
        pool.join(&member);
        (member, heard)
    };
    let paused = Some(Wait::Paused(WaitReason::Memory));
    let (running, _running_heard) = command_of("a", 1, 650 * MIB, None);
    let (_middle, middle_heard) = command_of("b", 2, 400 * MIB, paused);
    let (_newest, newest_heard) = command_of("c", 3, 350 * MIB, paused);
    let stops = |heard: &std::sync::mpsc::Receiver<WatchCommand>| {
        heard
            .try_iter()
            .filter_map(|command| match command {
                WatchCommand::MemoryStop { pid, notice, .. } => Some((pid, notice)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    pool.enforce(&running, None);
    assert!(
        stops(&middle_heard).is_empty() && stops(&newest_heard).is_empty(),
        "a command ended before the stall window passed"
    );
    std::thread::sleep(Duration::from_millis(80));
    pool.enforce(&running, None);
    let ended = stops(&middle_heard);
    assert_eq!(ended.len(), 1, "the largest paused command was not ended");
    assert!(
        ended[0].1.contains("paused for memory") && ended[0].1.contains("freed nothing"),
        "{}",
        ended[0].1
    );
    assert!(stops(&newest_heard).is_empty(), "more than one was ended");
}

/// A command paused on memory that the disk, not the memory, keeps from
/// continuing (its known writes do not fit above the floor) ends after 60 s
/// with the disk as the reason: the notice does not print memory figures that
/// did not decide it, such as a memory room larger than the need.
#[test]
fn a_pause_the_disk_keeps_ends_naming_the_disk() {
    // Below the last-resort disk reserve; the paused command writes 6 GiB.
    let pool = pool::Pool::with_volume(1500 * MIB, volume(&Arc::new(AtomicU64::new(128 * MIB))));
    let command_of = |unit: &str, pid: u32, expected: Peak, wait: Option<Wait>, since_ms: u64| {
        let mut waiting = entry(pid as u64, expected);
        waiting.admitted = true;
        waiting.wait = wait;
        waiting.since_ms = since_ms;
        let member = owner(unit, true, vec![command(pid, 0, 0)], vec![(pid, waiting)]);
        let (control, heard) = std::sync::mpsc::channel();
        {
            let mut member = member.lock().unwrap();
            member.samples = vec![sample(0)];
            member.control = Some(control);
        }
        pool.join(&member);
        (member, heard)
    };
    let heavy = Peak {
        memory: 800 * MIB,
        ..Default::default()
    };
    let (running, _running_heard) = command_of("a", 1, heavy, None, 0);
    let writer = Peak {
        memory: 400 * MIB,
        ..scratch(6 * GIB)
    };
    let waited = crate::session::unix_epoch_ms() - 61_000;
    let (_paused, paused_heard) = command_of(
        "c",
        3,
        writer,
        Some(Wait::Paused(WaitReason::Memory)),
        waited,
    );

    pool.enforce(&running, None);
    let notice = paused_heard
        .try_iter()
        .find_map(|command| match command {
            WatchCommand::MemoryStop { notice, .. } => Some(notice),
            _ => None,
        })
        .expect("the paused command was not ended");
    assert!(
        notice.contains("it still needs 6 GB of disk above the floor")
            && notice.contains("only 0 GB are free on the volume"),
        "the disk kept it, but the notice names memory: {notice}"
    );
}

/// A pool of 1536 MiB with one heavy command running (300 MiB) and one
/// paused for memory 61 s ago (200 MiB resident, no expected peak) that grew
/// at `paused_rate` when it was paused. The watch measures a stopped command
/// at no growth. Returns what the paused command was told.
fn overdue_pause_that_grew_at(paused_rate: u64) -> Vec<(u32, String)> {
    let pool = pool::Pool::with_volume(1536 * MIB, volume(&Arc::new(AtomicU64::new(100 * GIB))));
    let command_of = |unit: &str, pid: u32, resident: u64, entry: Entry| {
        let member = owner(
            unit,
            true,
            vec![command(pid, resident, 0)],
            vec![(pid, entry)],
        );
        let (control, heard) = std::sync::mpsc::channel();
        {
            let mut member = member.lock().unwrap();
            member.samples = vec![sample(resident)];
            member.control = Some(control);
        }
        pool.join(&member);
        (member, heard)
    };
    let running = Entry {
        admitted: true,
        expected: None,
        ..entry(1, Peak::default())
    };
    let (running, _running_heard) = command_of("a", 1, 300 * MIB, running);
    let paused = Entry {
        admitted: true,
        expected: None,
        wait: Some(Wait::Paused(WaitReason::Memory)),
        paused_rate,
        since_ms: crate::session::unix_epoch_ms() - 61_000,
        ..entry(2, Peak::default())
    };
    let (_paused, paused_heard) = command_of("c", 2, 200 * MIB, paused);
    pool.enforce(&running, None);
    paused_heard
        .try_iter()
        .filter_map(|command| match command {
            WatchCommand::MemoryStop { pid, notice, .. } => Some((pid, notice)),
            _ => None,
        })
        .collect()
}

/// A paused command keeps the rate it grew at when it was paused, although
/// it is stopped and measures none: it needs room for that growth, and ends
/// after 60 s when the room does not come back.
#[test]
fn a_pause_that_grew_fast_is_ended_when_the_room_does_not_return() {
    let stops = overdue_pause_that_grew_at(700 * MIB);
    assert_eq!(stops.len(), 1, "the growing paused command was not ended");
    assert!(stops[0].1.contains("still needs"), "{}", stops[0].1);
}

#[test]
fn predicted_writes_do_not_serialize_work_on_a_healthy_volume() {
    // Predictions may overlap; a healthy receiving volume is not pressure.
    let free = Arc::new(AtomicU64::new(18 * GIB));
    let volume = volume(&free);
    let current = owner(
        "agent",
        true,
        vec![command(1, 0, 0), command(2, 0, 0)],
        vec![
            (1, entry(1, scratch(6 * GIB))),
            (2, entry(2, scratch(6 * GIB))),
        ],
    );
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &volume),
    );
    assert_eq!(wait(&current, 1), None, "the first writer was held");
    assert_eq!(
        wait(&current, 2),
        None,
        "predictions held a writer on a healthy volume"
    );
    // The first ends: the second gets the room.
    current.lock().unwrap().admission.remove(&1);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &volume),
    );
    assert_eq!(wait(&current, 2), None, "the second writer never started");
}

#[test]
fn a_recovered_volume_does_not_keep_writers_waiting_for_predictions() {
    let free = Arc::new(AtomicU64::new(18 * GIB));
    let volume = volume(&free);
    let held = |arrived| Entry {
        wait: Some(Wait::Held(WaitReason::Disk)),
        ..entry(arrived, scratch(6 * GIB))
    };
    let current = owner(
        "agent",
        true,
        vec![command(1, 0, 0), command(2, 0, 0)],
        vec![(1, held(1)), (2, held(2))],
    );
    let mut ledger = Ledger::new(None);
    let members = std::slice::from_ref(&current);
    ledger.pass(members, &current, &room(GIB, false, &volume));
    assert_eq!(wait(&current, 1), None);
    assert!(wait(&current, 2).is_some());
    unsettle(&mut ledger);
    ledger.pass(members, &current, &room(GIB, false, &volume));
    assert!(
        wait(&current, 2).is_none(),
        "the healthy volume left a writer waiting on predictions"
    );
}

#[test]
fn disk_emergency_only_holds_writers_on_the_affected_volume() {
    // One receiving volume is nearly full; /other is healthy.
    let volume: Box<Volume> = Box::new(|path| {
        Some(Space {
            id: if path.starts_with("/other") { 2 } else { 1 },
            free: if path.starts_with("/other") {
                18 * GIB
            } else {
                128 * MIB
            },
            total: 100 * GIB,
        })
    });
    let mut elsewhere = entry(3, scratch(6 * GIB));
    elsewhere.expected.as_mut().unwrap().volume = Some(ReceivingVolume {
        path: "/other/output".into(),
        id: 2,
    });
    let current = owner(
        "agent",
        true,
        vec![command(1, 0, 0), command(2, 0, 0), command(3, 0, 0)],
        vec![
            (1, entry(1, scratch(6 * GIB))),
            (2, entry(2, scratch(6 * GIB))),
            (3, elsewhere),
        ],
    );
    Ledger::new(None).pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &volume),
    );
    assert_eq!(wait(&current, 1), Some(Wait::Held(WaitReason::Disk)));
    assert_eq!(wait(&current, 2), Some(Wait::Held(WaitReason::Disk)));
    assert_eq!(
        wait(&current, 3),
        None,
        "another volume's room was reserved"
    );
}
#[test]
fn a_disk_wait_does_not_resume_onto_memory_another_build_took() {
    let free = Arc::new(AtomicU64::new(50 * GIB));
    let volume = volume(&free);
    // A runs with 800 MiB still to grow; 1000 MiB are left, so 200 are free.
    let mut build = entry(
        1,
        Peak {
            memory: 900 * MIB,
            writes: 0,
            exact: 0,
            ..Peak::default()
        },
    );
    build.admitted = true;
    build.resident = 100 * MIB;
    let waiting = Entry {
        wait: Some(Wait::Held(WaitReason::Disk)),
        ..entry(
            2,
            Peak {
                memory: 600 * MIB,
                writes: GIB,
                volume: Some(ReceivingVolume {
                    path: "/scratch/output".into(),
                    id: 1,
                }),
                volume_writes: GIB,
                exact: 0,
            },
        )
    };
    let current = owner(
        "agent",
        true,
        vec![command(1, 100 * MIB, 0), command(2, 0, 0)],
        vec![(1, build), (2, waiting)],
    );
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(1000 * MIB, false, &volume),
    );
    assert_eq!(
        wait(&current, 2),
        Some(Wait::Held(WaitReason::Disk)),
        "a command held for disk resumed with no memory budget left"
    );
}

#[test]
fn a_memory_wait_does_not_resume_onto_a_disk_that_filled() {
    // The receiving volume is below its last-resort reserve.
    let free = Arc::new(AtomicU64::new(128 * MIB));
    let volume = volume(&free);
    let waiting = Entry {
        wait: Some(Wait::Held(WaitReason::Memory)),
        ..entry(
            1,
            Peak {
                memory: 600 * MIB,
                writes: 6 * GIB,
                volume: Some(ReceivingVolume {
                    path: "/scratch/output".into(),
                    id: 1,
                }),
                volume_writes: 6 * GIB,
                exact: 0,
            },
        )
    };
    let current = owner("agent", true, vec![command(1, 0, 0)], vec![(1, waiting)]);
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(4 * GIB, false, &volume),
    );
    assert_eq!(
        wait(&current, 1),
        Some(Wait::Held(WaitReason::Memory)),
        "a command held for memory resumed onto a full disk"
    );
    free.store(30 * GIB, Ordering::SeqCst);
    unsettle(&mut ledger);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(4 * GIB, false, &volume),
    );
    assert_eq!(wait(&current, 1), None, "it did not resume with both free");
}
#[test]
fn a_rejected_start_now_leaves_the_running_command_pausable() {
    let mut running = entry(2, Peak::default());
    running.expected = None;
    running.admitted = true;
    running.resident = 700 * MIB;
    assert!(!running.force(), "a running command read as waiting");
    assert!(!running.forced && running.admitted, "flags changed");
    let mut older = entry(1, Peak::default());
    older.expected = None;
    older.admitted = true;
    older.resident = GIB;
    let current = owner(
        "agent",
        true,
        vec![command(1, GIB, 0), command(2, 700 * MIB, 8 * MIB)],
        vec![(1, older), (2, running)],
    );
    let free = Arc::new(AtomicU64::new(50 * GIB));
    let volume = volume(&free);
    let may_stop = Ledger::new(None).pass(
        std::slice::from_ref(&current),
        &current,
        &room(100 * MIB, true, &volume),
    );
    assert_eq!(
        wait(&current, 2),
        Some(Wait::Paused(WaitReason::Memory)),
        "pressure no longer pauses a command whose Start now was refused"
    );
    assert!(!may_stop);
}

#[test]
fn two_builds_waiting_for_different_resources_do_not_resume_onto_the_same_memory() {
    // Nothing heavy runs; 8 GiB are free and each build needs 6 GiB. One
    // waits for memory, the other for disk, and both become runnable in one pass.
    let free = Arc::new(AtomicU64::new(50 * GIB));
    let volume = volume(&free);
    let build = |arrived, reason| Entry {
        wait: Some(Wait::Held(reason)),
        ..entry(
            arrived,
            Peak {
                memory: 6 * GIB,
                writes: GIB,
                volume: Some(ReceivingVolume {
                    path: "/scratch/output".into(),
                    id: 1,
                }),
                volume_writes: GIB,
                exact: 0,
            },
        )
    };
    let current = owner(
        "agent",
        true,
        vec![command(1, 0, 0), command(2, 0, 0)],
        vec![
            (1, build(1, WaitReason::Memory)),
            (2, build(2, WaitReason::Disk)),
        ],
    );
    Ledger::new(None).pass(
        std::slice::from_ref(&current),
        &current,
        &room(8 * GIB, false, &volume),
    );
    assert_eq!(wait(&current, 1), None, "the first build did not resume");
    assert_eq!(
        wait(&current, 2),
        Some(Wait::Held(WaitReason::Disk)),
        "the second build resumed onto the memory the first one took"
    );
}

#[test]
fn two_new_known_builds_do_not_both_start_onto_one_free_machine() {
    let free = Arc::new(AtomicU64::new(50 * GIB));
    let volume = volume(&free);
    let peak = Peak {
        memory: 6 * GIB,
        writes: 0,
        exact: 0,
        ..Peak::default()
    };
    let current = owner(
        "agent",
        true,
        vec![command(1, 0, 0), command(2, 0, 0)],
        vec![(1, entry(1, peak.clone())), (2, entry(2, peak))],
    );
    Ledger::new(None).pass(
        std::slice::from_ref(&current),
        &current,
        &room(8 * GIB, false, &volume),
    );
    assert_eq!(wait(&current, 1), None, "the first build was held");
    assert_eq!(
        wait(&current, 2),
        Some(Wait::Held(WaitReason::Memory)),
        "the second build started onto the memory the first one took"
    );
}

/// A sample finds `pid`. No platform reports when it started: a command is
/// tied to its line by the shell's reports alone.
fn start(ledger: &mut Ledger, member: &Arc<Mutex<Observation>>, pid: u32, resident: u64) {
    member
        .lock()
        .unwrap()
        .commands
        .push(command(pid, resident, 8 * MIB));
    ledger.register(member, 512 * MIB);
}

/// A line accepted at the terminal.
fn submit(member: &Arc<Mutex<Observation>>, holdable: bool) {
    member
        .lock()
        .unwrap()
        .submissions
        .submit(holdable, std::time::Instant::now(), &[]);
}

/// The shell reads the next accepted line, runs it and returns to the prompt;
/// `jobs` are the process groups its job table holds.
fn run_line(member: &Arc<Mutex<Observation>>, jobs: &[u32]) {
    let mut member = member.lock().unwrap();
    let now = std::time::Instant::now();
    member.submissions.line_started(now);
    member.submissions.line_finished(jobs, now);
}

/// An older heavy command of another owner: never the one paused.
fn oldest(ledger: &mut Ledger) -> Arc<Mutex<Observation>> {
    let other = owner("other", true, Vec::new(), Vec::new());
    start(ledger, &other, 4_100_001, GIB);
    other
}

/// Memory is short and `pid` of the terminal is the newest growing command.
fn pressed(
    ledger: &mut Ledger,
    other: Arc<Mutex<Observation>>,
    terminal: &Arc<Mutex<Observation>>,
) {
    let free = Arc::new(AtomicU64::new(50 * GIB));
    let volume = volume(&free);
    let members = [other, terminal.clone()];
    ledger.pass(&members, terminal, &room(100 * MIB, true, &volume));
}

#[test]
fn a_persons_job_stays_unpausable_when_an_agent_types_after_it() {
    let mut ledger = Ledger::new(None);
    let other = oldest(&mut ledger);
    let terminal = owner("terminal", true, Vec::new(), Vec::new());
    // An agent's job, then a person's own (the newest), then an agent types
    // at the prompt the person's job returned.
    submit(&terminal, true);
    run_line(&terminal, &[4_100_002]);
    start(&mut ledger, &terminal, 4_100_002, 700 * MIB);
    submit(&terminal, false);
    run_line(&terminal, &[4_100_003]);
    start(&mut ledger, &terminal, 4_100_003, 700 * MIB);
    submit(&terminal, true);
    pressed(&mut ledger, other, &terminal);
    assert_eq!(
        wait(&terminal, 4_100_003),
        None,
        "a person's job was paused after an agent typed"
    );
    assert_eq!(
        wait(&terminal, 4_100_002),
        Some(Wait::Paused(WaitReason::Memory)),
        "the agent's job was spared"
    );
}

#[test]
fn an_agents_job_stays_pausable_when_the_person_types_after_it() {
    let mut ledger = Ledger::new(None);
    let other = oldest(&mut ledger);
    let terminal = owner("terminal", true, Vec::new(), Vec::new());
    submit(&terminal, true);
    run_line(&terminal, &[4_100_002]);
    start(&mut ledger, &terminal, 4_100_002, 700 * MIB);
    // The person types at the prompt the agent's job returned.
    submit(&terminal, false);
    pressed(&mut ledger, other, &terminal);
    assert_eq!(
        wait(&terminal, 4_100_002),
        Some(Wait::Paused(WaitReason::Memory)),
        "an agent's job was exempted by a person's later keystroke"
    );
}

#[test]
fn an_agents_job_first_sampled_after_a_persons_line_is_still_the_agents() {
    let mut ledger = Ledger::new(None);
    let other = oldest(&mut ledger);
    let terminal = owner("terminal", true, Vec::new(), Vec::new());
    // Both lines are accepted before the shell launches the build, and both
    // ran before the sampler first sees it.
    submit(&terminal, true);
    submit(&terminal, false);
    run_line(&terminal, &[4_100_002]);
    run_line(&terminal, &[4_100_002]);
    start(&mut ledger, &terminal, 4_100_002, 700 * MIB);
    pressed(&mut ledger, other, &terminal);
    assert_eq!(
        wait(&terminal, 4_100_002),
        Some(Wait::Paused(WaitReason::Memory)),
        "the agent's build took the person's later line"
    );
}

#[test]
fn a_persons_job_first_sampled_after_an_agents_line_is_still_the_persons() {
    let mut ledger = Ledger::new(None);
    let other = oldest(&mut ledger);
    let terminal = owner("terminal", true, Vec::new(), Vec::new());
    submit(&terminal, false);
    submit(&terminal, true);
    run_line(&terminal, &[4_100_002]);
    run_line(&terminal, &[4_100_002]);
    start(&mut ledger, &terminal, 4_100_002, 700 * MIB);
    pressed(&mut ledger, other, &terminal);
    assert_eq!(
        wait(&terminal, 4_100_002),
        None,
        "the person's job took the agent's later line"
    );
}

#[test]
fn a_command_no_line_explains_follows_the_terminals_default() {
    let mut ledger = Ledger::new(None);
    let other = oldest(&mut ledger);
    // A terminal's own shell start precedes every line: the person's.
    let terminal = owner("terminal", false, Vec::new(), Vec::new());
    start(&mut ledger, &terminal, 4_100_002, 700 * MIB);
    pressed(&mut ledger, other, &terminal);
    assert_eq!(wait(&terminal, 4_100_002), None);
}

#[test]
fn a_command_waits_to_be_decided_while_the_shell_has_not_reported_its_line() {
    let mut ledger = Ledger::new(None);
    let other = oldest(&mut ledger);
    let terminal = owner("terminal", true, Vec::new(), Vec::new());
    // The sampler finds the agent's build before the shell's start mark is read.
    submit(&terminal, true);
    start(&mut ledger, &terminal, 4_100_002, 700 * MIB);
    assert!(
        !terminal.lock().unwrap().admission.contains_key(&4_100_002),
        "a command was decided before its line was known"
    );
    terminal
        .lock()
        .unwrap()
        .submissions
        .line_started(std::time::Instant::now());
    ledger.register(&terminal, 512 * MIB);
    pressed(&mut ledger, other, &terminal);
    assert_eq!(
        wait(&terminal, 4_100_002),
        Some(Wait::Paused(WaitReason::Memory))
    );
}

#[test]
fn owners_keep_their_turn_while_commands_resume_one_at_a_time() {
    let free = Arc::new(AtomicU64::new(50 * GIB));
    let volume = volume(&free);
    let held = |arrived| Entry {
        wait: Some(Wait::Held(WaitReason::Memory)),
        ..entry(arrived, scratch(0))
    };
    let owner = |unit: &str, arrivals: &[u64]| {
        owner(
            unit,
            true,
            arrivals
                .iter()
                .map(|pid| command(*pid as u32, 0, 0))
                .collect(),
            arrivals
                .iter()
                .map(|pid| (*pid as u32, held(*pid)))
                .collect(),
        )
    };
    let a = owner("a", &[1, 2, 3]);
    let b = owner("b", &[4]);
    let members = [a.clone(), b.clone()];
    let mut ledger = Ledger::new(None);
    let mut started = Vec::new();
    for _ in 0..4 {
        unsettle(&mut ledger);
        ledger.pass(&members, &a, &room(GIB, false, &volume));
        for pid in 1..=4 {
            let member = if pid == 4 { &b } else { &a };
            if wait(member, pid).is_none() && !started.contains(&pid) {
                started.push(pid);
            }
        }
        let position =
            |member: &Arc<Mutex<Observation>>, pid| member.lock().unwrap().admission[&pid].position;
        if started == [1] {
            assert_eq!(
                (position(&b, 4), position(&a, 2), position(&a, 3)),
                (1, 2, 3),
                "the displayed line is not the order they resume in"
            );
        }
    }
    assert_eq!(started, [1, 4, 2, 3]);
}

#[test]
fn a_running_command_nobody_forced_is_not_handed_over() {
    let mut running = entry(1, scratch(0));
    running.admitted = true;
    assert!(HeldCommand::of(std::process::id(), &running).is_none());
    running.forced = true;
    assert!(HeldCommand::of(std::process::id(), &running).is_some());
}

#[cfg(target_os = "linux")]
#[test]
fn a_running_start_now_override_cannot_pass_to_a_reused_pid() {
    let pid = std::process::id();
    let mut handed_over = HeldCommand::of(
        pid,
        &Entry {
            forced: true,
            admitted: true,
            ..Entry::default()
        },
    )
    .expect("the running Start now policy must be handed over");
    handed_over.identity.start = handed_over.identity.start.wrapping_add(1);
    adopt_admission(vec![handed_over]);
    assert!(
        take_adopted(pid).is_none(),
        "a different process birth inherited the Start now override"
    );
}

/// Five builds grow together on a machine that stays short of memory while
/// paused builds keep what they hold. Each tick every owner's sample runs one
/// pass, as the pool does.
#[test]
fn growing_builds_finish_one_after_another_under_tight_memory() {
    const BUILDS: u32 = 5;
    const MEMORY: u64 = 60 * GIB;
    const TIGHT_ABOVE: u64 = 16 * GIB;
    const PEAK: u64 = 16 * GIB;
    let free = Arc::new(AtomicU64::new(50 * GIB));
    let volume = volume(&free);
    let mut ledger = Ledger::new(None);
    let owners = (1..=BUILDS)
        .map(|pid| owner(&format!("build-{pid}"), true, Vec::new(), Vec::new()))
        .collect::<Vec<_>>();
    let mut resident = BTreeMap::<u32, u64>::new();
    for (pid, member) in (1..=BUILDS).zip(&owners) {
        submit(member, true);
        run_line(member, &[pid]);
        resident.insert(pid, GIB);
        start(&mut ledger, member, pid, GIB);
    }
    let mut finished = Vec::new();
    for _tick in 0..400 {
        for (pid, member) in (1..=BUILDS).zip(&owners) {
            if finished.contains(&pid) {
                continue;
            }
            let paused = member
                .lock()
                .unwrap()
                .admission
                .get(&pid)
                .is_some_and(|entry| entry.wait.is_some());
            let grown = if paused { 0 } else { 2 * GIB };
            let held = resident[&pid] + grown;
            resident.insert(pid, held);
            if held >= PEAK {
                member.lock().unwrap().commands.clear();
                resident.insert(pid, 0);
                finished.push(pid);
            } else {
                member.lock().unwrap().commands = vec![command(pid, held, grown)];
            }
        }
        let total = resident.values().sum::<u64>();
        for member in &owners {
            ledger.register(member, 512 * MIB);
            unsettle(&mut ledger);
            ledger.pass(
                &owners,
                member,
                &room(MEMORY.saturating_sub(total), total > TIGHT_ABOVE, &volume),
            );
        }
        if finished.len() == BUILDS as usize {
            return;
        }
    }
    let paused = (1..=BUILDS)
        .filter(|pid| !finished.contains(pid))
        .collect::<Vec<_>>();
    panic!("builds {paused:?} never finished: all paused under tight memory");
}

/// What five growing builds do in one scope that cannot hold them together,
/// tick by tick (the 2026-11-10 b3 incident: every build was paused, each
/// kept its memory and nothing ever resumed).
#[derive(Default)]
struct ScopeTrace {
    /// Builds paused on one tick, with the builds still unfinished.
    all_paused_at: Option<u64>,
    /// The first build (the oldest) was ever waiting.
    oldest_paused_at: Option<u64>,
    finished: Vec<u32>,
    /// Pauses (SIGSTOP) and resumes (SIGCONT) in order: (tick, pid).
    stops: Vec<(u64, u32)>,
    resumes: Vec<(u64, u32)>,
}

/// Whether the command waits; an ended command does not.
fn waits(member: &Arc<Mutex<Observation>>, pid: u32) -> bool {
    member
        .lock()
        .unwrap()
        .admission
        .get(&pid)
        .is_some_and(|entry| entry.wait.is_some())
}

fn builds_in_a_scope_too_small_for_them() -> ScopeTrace {
    const BUILDS: u32 = 5;
    // The pool's own rule: room is the ceiling less the reserve left for
    // the machine, and it is tight below the reserve or the growth of
    // everything that runs.
    const CEILING: u64 = 20 * GIB;
    const RESERVE: u64 = GIB;
    const PEAK: u64 = 16 * GIB;
    let free = Arc::new(AtomicU64::new(50 * GIB));
    let volume = volume(&free);
    let mut ledger = Ledger::new(None);
    let owners = (1..=BUILDS)
        .map(|pid| owner(&format!("build-{pid}"), true, Vec::new(), Vec::new()))
        .collect::<Vec<_>>();
    let mut resident = BTreeMap::<u32, u64>::new();
    for (pid, member) in (1..=BUILDS).zip(&owners) {
        submit(member, true);
        run_line(member, &[pid]);
        resident.insert(pid, GIB);
        start(&mut ledger, member, pid, GIB);
    }
    let mut trace = ScopeTrace::default();
    let mut waiting = BTreeMap::<u32, bool>::new();
    for tick in 0..400u64 {
        for (pid, member) in (1..=BUILDS).zip(&owners) {
            if trace.finished.contains(&pid) {
                continue;
            }
            let paused = waits(member, pid);
            let grown = if paused { 0 } else { 2 * GIB };
            let held = resident[&pid] + grown;
            resident.insert(pid, held);
            if held >= PEAK {
                member.lock().unwrap().commands.clear();
                resident.insert(pid, 0);
                trace.finished.push(pid);
            } else {
                member.lock().unwrap().commands = vec![command(pid, held, grown)];
            }
        }
        let total = resident.values().sum::<u64>();
        // A tick is a second: one command continues per second.
        unsettle(&mut ledger);
        for member in &owners {
            ledger.register(member, 512 * MIB);
            // Waiting commands do not count as growing.
            let growing = owners
                .iter()
                .map(|member| {
                    let member = member.lock().unwrap();
                    member
                        .commands
                        .iter()
                        .filter(|command| {
                            member
                                .admission
                                .get(&command.pid)
                                .is_none_or(|entry| entry.wait.is_none())
                        })
                        .map(|command| command.growth)
                        .sum::<u64>()
                })
                .sum::<u64>();
            let memory = (CEILING - RESERVE).saturating_sub(total);
            let room = Room {
                margin: RESERVE,
                growing,
                ..room(memory, false, &volume)
            };
            ledger.pass(&owners, member, &room);
        }
        let unfinished = (1..=BUILDS)
            .filter(|pid| !trace.finished.contains(pid))
            .collect::<Vec<_>>();
        for (pid, member) in (1..=BUILDS).zip(&owners) {
            if trace.finished.contains(&pid) {
                continue;
            }
            let now = waits(member, pid);
            match (waiting.insert(pid, now).unwrap_or(false), now) {
                (false, true) => trace.stops.push((tick, pid)),
                (true, false) => trace.resumes.push((tick, pid)),
                _ => {}
            }
        }
        if !unfinished.is_empty()
            && unfinished
                .iter()
                .all(|pid| waits(&owners[*pid as usize - 1], *pid))
        {
            trace.all_paused_at.get_or_insert(tick);
        }
        if waits(&owners[0], 1) {
            trace.oldest_paused_at.get_or_insert(tick);
        }
        if unfinished.is_empty() {
            break;
        }
    }
    trace
}

#[test]
fn builds_too_big_for_the_scope_are_never_all_paused_and_the_oldest_never_waits() {
    let trace = builds_in_a_scope_too_small_for_them();
    assert!(
        trace.all_paused_at.is_none(),
        "every unfinished build was paused on tick {:?}: nothing could finish",
        trace.all_paused_at
    );
    assert!(
        trace.oldest_paused_at.is_none(),
        "the oldest build was paused on tick {:?}",
        trace.oldest_paused_at
    );
    assert_eq!(trace.finished.len(), 5, "finished: {:?}", trace.finished);
    assert_eq!(trace.finished[0], 1, "the oldest build finishes first");
}

#[test]
fn paused_builds_resume_in_line_when_memory_frees_and_are_not_stopped_again_at_once() {
    let trace = builds_in_a_scope_too_small_for_them();
    // The builds continue in line, the one that arrived first (and made the
    // most progress) first.
    let paused = trace.stops.iter().map(|(_, pid)| *pid).collect::<Vec<_>>();
    let resumed = trace
        .resumes
        .iter()
        .map(|(_, pid)| *pid)
        .collect::<Vec<_>>();
    let mut first_pauses = Vec::new();
    for pid in &paused {
        if !first_pauses.contains(pid) {
            first_pauses.push(*pid);
        }
    }
    let mut first_resumes = Vec::new();
    for pid in &resumed {
        if !first_resumes.contains(pid) {
            first_resumes.push(*pid);
        }
    }
    let mut by_arrival = first_pauses.clone();
    by_arrival.sort();
    assert_eq!(
        first_resumes, by_arrival,
        "resumes {:?} stops {:?}",
        trace.resumes, trace.stops
    );
    // A build that just continued is not stopped on the next tick, and no
    // build is stopped more often than there are builds that can run before it.
    for (resumed_at, pid) in &trace.resumes {
        assert!(
            !trace.stops.iter().any(|(tick, stopped)| stopped == pid
                && tick <= &(resumed_at + 1)
                && tick > resumed_at),
            "build {pid} was stopped again right after it continued on tick {resumed_at}: {:?}",
            trace.stops
        );
    }
    assert!(trace.stops.len() <= 2 * 5, "pause storm: {:?}", trace.stops);
}

#[test]
fn a_paused_and_a_held_command_are_one_row_apart_from_the_kind() {
    let waiting = |wait| {
        let mut waiting = entry(
            1,
            Peak {
                memory: 6 * GIB,
                writes: 0,
                exact: 0,
                ..Peak::default()
            },
        );
        waiting.wait = Some(wait);
        waiting.position = 2;
        waiting.need = 6 * GIB;
        waiting.free = GIB;
        waiting.since_ms = 42;
        projection::state_of(&waiting)
    };
    match (
        waiting(Wait::Held(WaitReason::Memory)),
        waiting(Wait::Paused(WaitReason::Memory)),
    ) {
        (SessionProcessState::Held(held), SessionProcessState::Paused(paused)) => {
            assert_eq!(
                held, paused,
                "paused and held rows differ in more than the kind"
            );
            assert_eq!(held.command_line, "job 1");
            assert_eq!(held.cwd.as_deref(), Some("/scratch"));
            assert_eq!((held.position, held.since_ms), (2, 42));
        }
        other => panic!("rows read {other:?}"),
    }
}

/// Five builds write onto a volume that cannot hold all of them; a build that
/// ends, or is stopped for filling the disk, deletes its scratch. Each tick
/// every owner's sample runs one pass.
#[test]
fn the_disk_never_fills_up_while_five_builds_write_and_the_filler_goes() {
    const BUILDS: u32 = 5;
    const PEAK: u64 = GIB;
    const START_FREE: u64 = 4600 * MIB;
    const STEP: u64 = 8 * MIB;
    let written = Arc::new(Mutex::new(BTreeMap::<u32, u64>::new()));
    let least_free = Arc::new(AtomicU64::new(u64::MAX));
    let free = {
        let (written, least_free) = (written.clone(), least_free.clone());
        Box::new(move |_: &Path| {
            let used = written.lock().unwrap().values().sum::<u64>();
            let free = START_FREE.saturating_sub(used);
            least_free.fetch_min(free, Ordering::SeqCst);
            Some(Space {
                id: 1,
                free,
                total: 100 * GIB,
            })
        }) as Box<Volume>
    };
    let mut ledger = Ledger::new(None);
    let owners = (1..=BUILDS)
        .map(|pid| {
            let mut build = entry(pid as u64, Peak::default());
            build.expected = None;
            owner(
                &format!("build-{pid}"),
                true,
                vec![writer(pid, 0, 0)],
                vec![(pid, build)],
            )
        })
        .collect::<Vec<_>>();
    let (mut finished, mut stopped) = (Vec::new(), Vec::new());
    for _tick in 0..400 {
        for (pid, member) in (1..=BUILDS).zip(&owners) {
            if finished.contains(&pid) || stopped.contains(&pid) {
                continue;
            }
            let total = {
                let mut written = written.lock().unwrap();
                let total = written.entry(pid).or_default();
                *total += STEP;
                *total
            };
            if total >= PEAK {
                written.lock().unwrap().remove(&pid);
                member.lock().unwrap().commands.clear();
                finished.push(pid);
            } else {
                let mut observation = member.lock().unwrap();
                observation.commands = vec![writer(pid, total, STEP)];
                observation.disk_writes.insert(
                    pid,
                    vec![disk_use::VolumeWrites {
                        id: 1,
                        path: "/scratch/output".into(),
                        written: total,
                        rate: STEP,
                        files: [u64::from(pid)].into(),
                        open: [u64::from(pid)].into(),
                        written_by_inode: Default::default(),
                        stream_progress_by_inode: Default::default(),
                        position_written_by_inode: Default::default(),
                        receiving: true,
                    }],
                );
            }
        }
        for member in &owners {
            ledger.register(member, 512 * MIB);
            unsettle(&mut ledger);
            ledger.pass(&owners, member, &room(GIB, false, &*free));
            for (pid, _) in ledger.take_fillers(member) {
                written.lock().unwrap().remove(&pid);
                member.lock().unwrap().commands.clear();
                stopped.push(pid);
            }
        }
        if finished.len() + stopped.len() == BUILDS as usize {
            break;
        }
    }
    assert_eq!(
        finished.len() + stopped.len(),
        BUILDS as usize,
        "builds are still running: finished {finished:?}, stopped {stopped:?}"
    );
    assert!(
        !stopped.is_empty(),
        "nothing was stopped on a disk too small for five builds"
    );
    assert!(
        !finished.is_empty(),
        "every build was stopped: the others should finish once the filler is gone"
    );
    assert!(
        least_free.load(Ordering::SeqCst) > 0,
        "the disk filled up completely"
    );
}

fn writer(pid: u32, writes: u64, write_growth: u64) -> pool::CommandUse {
    pool::CommandUse {
        pid,
        deleted_open: 0,
        group: None,
        resident: 100 * MIB,
        growth: 0,
        steady_growth: 0,
        measured_growth: 0,
        writes,
        write_growth,
        write_rate: write_growth,
        effective: pid,
        root: false,
    }
}

fn writing(pid: u32, writes: u64, write_growth: u64) -> (u32, Entry, pool::CommandUse) {
    let mut build = entry(pid as u64, Peak::default());
    build.expected = None;
    build.admitted = true;
    build.writes = writes;
    (pid, build, writer(pid, writes, write_growth))
}

#[test]
fn the_writer_filling_a_nearly_full_disk_is_stopped_never_paused() {
    // 128 MiB is below half the bounded 512 MiB reserve.
    let free = Arc::new(AtomicU64::new(128 * MIB));
    let volume = volume(&free);
    let (_, orphan, orphan_use) = writing(1, 6 * GIB, 8 * MIB);
    let (_, build, build_use) = writing(2, 100 * MIB, 50 * MIB);
    let current = owner(
        "agent",
        true,
        vec![orphan_use, build_use],
        vec![(1, orphan), (2, build)],
    );
    let mut ledger = Ledger::new(None);
    let pass = |ledger: &mut Ledger| {
        ledger.pass(
            std::slice::from_ref(&current),
            &current,
            &room(GIB, false, &*volume),
        );
    };
    pass(&mut ledger);
    let fillers = ledger.take_fillers(&current);
    assert_eq!(
        fillers.iter().map(|(pid, _)| *pid).collect::<Vec<_>>(),
        vec![1],
        "the writer that wrote the most is the filler, not the fastest or the newest"
    );
    assert_eq!(fillers[0].1.written, 6 * GIB);
    assert_eq!(wait(&current, 1), None, "the filler was paused");
    assert_eq!(
        wait(&current, 2),
        None,
        "another owner's build was paused for it"
    );
    assert!(ledger.take_fillers(&current).is_empty(), "reported twice");
    // The next one is judged only after the first gave its space back.
    pass(&mut ledger);
    assert!(
        ledger.take_fillers(&current).is_empty(),
        "stopped a second at once"
    );
}

#[test]
fn writers_above_half_the_floor_and_a_persons_command_are_left_alone() {
    let free = Arc::new(AtomicU64::new(400 * MIB));
    let volume = volume(&free);
    let (_, build, build_use) = writing(1, 6 * GIB, 50 * MIB);
    let current = owner("agent", true, vec![build_use], vec![(1, build)]);
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert!(
        ledger.take_fillers(&current).is_empty(),
        "stopped a writer above half the floor"
    );
    free.store(128 * MIB, Ordering::SeqCst);
    let (_, mut own, own_use) = writing(2, 6 * GIB, 50 * MIB);
    own.holdable = false;
    let person = owner("person", false, vec![own_use], vec![(2, own)]);
    ledger.pass(
        std::slice::from_ref(&person),
        &person,
        &room(GIB, false, &*volume),
    );
    assert!(
        ledger.take_fillers(&person).is_empty(),
        "stopped a person's own command"
    );
}

#[test]
fn a_command_that_needs_more_than_the_whole_pool_is_refused_not_held() {
    let free = Arc::new(AtomicU64::new(50 * GIB));
    let volume = volume(&free);
    let big = entry(
        1,
        Peak {
            memory: 80 * GIB,
            writes: 0,
            exact: 0,
            ..Peak::default()
        },
    );
    let fits = entry(
        2,
        Peak {
            memory: 40 * GIB,
            writes: 0,
            exact: 0,
            ..Peak::default()
        },
    );
    let current = owner(
        "agent",
        true,
        vec![command(1, 0, 0), command(2, 0, 0)],
        vec![(1, big), (2, fits)],
    );
    let mut ledger = Ledger::new(None);
    // 64 GiB pool: the first can never fit, the second only has to wait.
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(10 * GIB, false, &volume),
    );
    assert_eq!(ledger.take_refused(&current), vec![(1, 80 * GIB)]);
    assert!(ledger.take_refused(&current).is_empty(), "reported twice");
    assert_eq!(wait(&current, 1), None, "an impossible command was held");
    assert_eq!(wait(&current, 2), None, "the one that fits was refused");
}

#[test]
fn a_smaller_run_of_a_command_is_not_refused_for_the_peak_of_a_bigger_one() {
    let free = Arc::new(AtomicU64::new(50 * GIB));
    let volume = volume(&free);
    // `-j16` reached 80 GiB; `-j1` has the same normalized key but another exact line.
    let mut smaller = entry(
        1,
        Peak {
            memory: 80 * GIB,
            writes: 0,
            exact: 7,
            ..Peak::default()
        },
    );
    smaller.seen.as_mut().unwrap().exact = 8;
    let mut same = entry(
        2,
        Peak {
            memory: 80 * GIB,
            writes: 0,
            exact: 7,
            ..Peak::default()
        },
    );
    same.seen.as_mut().unwrap().exact = 7;
    let current = owner(
        "agent",
        true,
        vec![command(1, 0, 0), command(2, 0, 0)],
        vec![(1, smaller), (2, same)],
    );
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(10 * GIB, false, &volume),
    );
    assert_eq!(
        ledger.take_refused(&current),
        vec![(2, 80 * GIB)],
        "only the line that reached the peak is refused"
    );
    assert_eq!(wait(&current, 1), None, "the smaller run was held");
}

#[test]
fn a_full_volume_stops_its_own_writer_and_leaves_one_on_a_roomy_volume_alone() {
    // Volume 1 has room; volume 2 has only 128 MiB left.
    let volume: Box<Volume> = Box::new(|path: &Path| {
        let (id, free) = if path.starts_with("/roomy") {
            (1, 50 * GIB)
        } else {
            (2, 128 * MIB)
        };
        Some(Space {
            id,
            free,
            total: 100 * GIB,
        })
    });
    let (_, mut roomy, roomy_use) = writing(1, 8 * GIB, 50 * MIB);
    roomy.seen.as_mut().unwrap().cwd = Some("/roomy/build".into());
    let (_, mut full, full_use) = writing(2, GIB, 50 * MIB);
    full.seen.as_mut().unwrap().cwd = Some("/full/build".into());
    let current = owner(
        "agent",
        true,
        vec![roomy_use, full_use],
        vec![(1, roomy), (2, full)],
    );
    current.lock().unwrap().disk_writes = [
        (
            1,
            vec![disk_use::VolumeWrites {
                id: 1,
                path: "/roomy/output".into(),
                written: 8 * GIB,
                rate: 50 * MIB,
                files: [1].into(),
                open: [1].into(),
                written_by_inode: Default::default(),
                stream_progress_by_inode: Default::default(),
                position_written_by_inode: Default::default(),
                receiving: true,
            }],
        ),
        (
            2,
            vec![disk_use::VolumeWrites {
                id: 2,
                path: "/full/output".into(),
                written: GIB,
                rate: 50 * MIB,
                files: [2].into(),
                open: [2].into(),
                written_by_inode: Default::default(),
                stream_progress_by_inode: Default::default(),
                position_written_by_inode: Default::default(),
                receiving: true,
            }],
        ),
    ]
    .into_iter()
    .collect();
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert_eq!(
        ledger.take_fillers(&current).iter().map(|(pid, _)| *pid).collect::<Vec<_>>(),
        vec![2],
        "the writer on the full volume is the filler, the older bigger one on the roomy volume is not"
    );
}

#[test]
fn cwd_on_a_full_volume_does_not_make_a_writer_elsewhere_the_filler() {
    crossed_volume_writer("/full/build", "/roomy/output", 1, false);
}

#[test]
fn cwd_on_a_roomy_volume_does_not_hide_a_writer_filling_another_volume() {
    crossed_volume_writer("/roomy/build", "/full/output", 2, true);
}

fn crossed_volume_writer(cwd: &str, output: &str, id: u64, should_stop: bool) {
    let volume: Box<Volume> = Box::new(|path: &Path| {
        let (id, free) = if path.starts_with("/roomy") {
            (1, 50 * GIB)
        } else {
            (2, 128 * MIB)
        };
        Some(Space {
            id,
            free,
            total: 100 * GIB,
        })
    });
    let (_, mut build, usage) = writing(1, 6 * GIB, 50 * MIB);
    build.seen.as_mut().unwrap().cwd = Some(cwd.into());
    let current = owner("agent", true, vec![usage], vec![(1, build)]);
    current.lock().unwrap().disk_writes.insert(
        1,
        vec![disk_use::VolumeWrites {
            id,
            files: [1].into(),
            open: [1].into(),
            written_by_inode: Default::default(),
            stream_progress_by_inode: Default::default(),
            position_written_by_inode: Default::default(),
            receiving: true,
            path: output.into(),
            written: 6 * GIB,
            rate: 50 * MIB,
        }],
    );
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert_eq!(
        !ledger.take_fillers(&current).is_empty(),
        should_stop,
        "the receiving volume, not cwd, decides which writer fills it"
    );
}

#[test]
fn a_shared_growing_file_is_not_attributed_to_either_command() {
    let free = Arc::new(AtomicU64::new(128 * MIB));
    let volume = volume(&free);
    let (_, first, first_use) = writing(1, 6 * GIB, 50 * MIB);
    let (_, second, second_use) = writing(2, 6 * GIB, 50 * MIB);
    let current = owner(
        "agent",
        true,
        vec![first_use, second_use],
        vec![(1, first), (2, second)],
    );
    for outputs in current.lock().unwrap().disk_writes.values_mut() {
        outputs[0].files = [42].into();
    }
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert!(
        ledger.take_fillers(&current).is_empty(),
        "shared file growth has no unambiguous writer"
    );
}

#[test]
fn unknown_or_reused_output_descriptors_cannot_justify_a_disk_stop() {
    let free = Arc::new(AtomicU64::new(128 * MIB));
    let volume = volume(&free);
    for reused in [false, true] {
        let (_, build, usage) = writing(1, 6 * GIB, 50 * MIB);
        let current = owner("agent", true, vec![usage], vec![(1, build)]);
        if reused {
            current.lock().unwrap().disk_writes.get_mut(&1).unwrap()[0].id = 2;
        } else {
            current.lock().unwrap().disk_writes.clear();
        }
        let mut ledger = Ledger::new(None);
        ledger.pass(
            std::slice::from_ref(&current),
            &current,
            &room(GIB, false, &*volume),
        );
        assert!(
            ledger.take_fillers(&current).is_empty(),
            "missing or changed output volume supplied destructive evidence"
        );
    }
}

/// The writes of `pid` as the sampler sees a copy of many files: between two
/// files, only the volume it wrote to a moment ago.
fn between_files() -> Vec<disk_use::VolumeWrites> {
    vec![disk_use::VolumeWrites {
        id: 1,
        path: "/scratch".into(),
        written: 0,
        rate: 0,
        files: Default::default(),
        open: Default::default(),
        written_by_inode: Default::default(),
        stream_progress_by_inode: Default::default(),
        position_written_by_inode: Default::default(),
        receiving: true,
    }]
}

fn fillers_after_one_pass(free: u64, current: &Arc<Mutex<Observation>>) -> Vec<(u32, Filling)> {
    let free = Arc::new(AtomicU64::new(free));
    let volume = volume(&free);
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(current),
        current,
        &room(GIB, false, &*volume),
    );
    ledger.take_fillers(current)
}

/// Two passes a quarter second apart, the volume's free space `drop` lower at
/// the second: how a monitor sees a volume being used up, or not.
fn fillers_after_two_passes(
    free: u64,
    drop: u64,
    current: &Arc<Mutex<Observation>>,
) -> Vec<(u32, Filling)> {
    let space = Arc::new(AtomicU64::new(free));
    let volume = volume(&space);
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(current),
        current,
        &room(GIB, false, &*volume),
    );
    assert!(
        ledger.take_fillers(current).is_empty(),
        "stopped on one sample"
    );
    std::thread::sleep(Duration::from_millis(250));
    space.store(free - drop, Ordering::SeqCst);
    ledger.pass(
        std::slice::from_ref(current),
        current,
        &room(GIB, false, &*volume),
    );
    ledger.take_fillers(current)
}

#[test]
fn a_many_file_copy_filling_the_disk_in_seconds_is_stopped_while_room_is_left() {
    // 2 GiB free is far above half the floor; at 1 GiB/s it is 2 s of room.
    let (_, copy, copy_use) = writing(1, 3 * GIB, GIB);
    let current = owner("agent", true, vec![copy_use], vec![(1, copy)]);
    current
        .lock()
        .unwrap()
        .disk_writes
        .insert(1, between_files());
    // The volume really loses a quarter of a GiB in the quarter second between
    // the passes: 1 GiB/s, 2 GiB free before them.
    let fillers = fillers_after_two_passes(2 * GIB + 256 * MIB, 256 * MIB, &current);
    assert_eq!(
        fillers.iter().map(|(pid, _)| *pid).collect::<Vec<_>>(),
        vec![1],
        "a copy that fills the disk in two seconds kept writing"
    );
    let filling = &fillers[0].1;
    assert!(
        (900 * MIB..=GIB).contains(&filling.rate),
        "the rate is what the volume lost: {}",
        filling.rate
    );
    assert_eq!(filling.written, 3 * GIB);
    assert!(
        matches!(filling.full_in, Some(1 | 2)),
        "{:?}",
        filling.full_in
    );
    let line = super::super::waits::filling_line(filling);
    assert!(line.contains("free, full in about "), "{line}");
}

#[test]
fn a_generator_closing_each_file_is_stopped_on_its_observed_receiving_volume() {
    // A receiving output was observed before the short-lived files closed.
    // The existing retention rule keeps that destination between files. A slow log writer and a
    // moderate one share the volume; only the generator is a runaway.
    let (_, generator, generator_use) = writing(1, 3 * GIB, 300 * MIB);
    let (_, slow, slow_use) = writing(2, 30 * MIB, 2 * MIB);
    let (_, moderate, moderate_use) = writing(3, 100 * MIB, 12 * MIB);
    let current = owner(
        "agent",
        true,
        vec![generator_use, slow_use, moderate_use],
        vec![(1, generator), (2, slow), (3, moderate)],
    );
    current
        .lock()
        .unwrap()
        .disk_writes
        .insert(1, between_files());
    // 1.5 GiB free losing 300 MiB/s: the volume really lost 75 MiB in the
    // quarter second between the two passes, and is under five seconds from full.
    let fillers = fillers_after_two_passes(GIB + 512 * MIB, 75 * MIB, &current);
    assert_eq!(
        fillers.iter().map(|(pid, _)| *pid).collect::<Vec<_>>(),
        vec![1],
        "a generator filling the disk at 300 MiB/s kept writing"
    );
    assert!(fillers[0].1.rate >= 128 * MIB, "{}", fillers[0].1.rate);
}

#[test]
fn a_slow_writer_is_not_stopped_for_a_volume_filled_by_something_else() {
    // The same volume loses 300 MiB/s, but no agent command writes at a
    // runaway rate: a 12 MiB/s writer whose file was not caught is left alone.
    let (_, moderate, moderate_use) = writing(3, 100 * MIB, 12 * MIB);
    let current = owner("agent", true, vec![moderate_use], vec![(3, moderate)]);
    current.lock().unwrap().disk_writes.remove(&3);
    assert!(fillers_after_two_passes(2 * GIB, 75 * MIB, &current).is_empty());
}

#[test]
fn a_writer_rewriting_blocks_it_already_holds_is_not_a_filler() {
    // 200 MiB/s of writes, each over space the file already has: the volume
    // loses nothing, though 900 MiB at that rate would be under five seconds.
    let (_, rewriter, rewriter_use) = writing(1, 3 * GIB, 200 * MIB);
    let current = owner("agent", true, vec![rewriter_use], vec![(1, rewriter)]);
    {
        let mut observation = current.lock().unwrap();
        let outputs = observation.disk_writes.get_mut(&1).unwrap();
        outputs[0].files.clear();
        outputs[0].rate = 0;
        outputs[0].open = [1].into();
    }
    assert!(
        fillers_after_two_passes(900 * MIB, 0, &current).is_empty(),
        "a writer that only rewrites its own blocks was stopped as a filler"
    );
}

#[test]
fn a_command_logging_to_another_volume_is_not_the_filler_of_its_idle_output_volume() {
    // The scratch volume is being used up by something else; the command's
    // 200 MiB/s of writes go to the log its standard output is redirected to.
    let started = Instant::now();
    let volume: Box<Volume> = Box::new(move |path: &Path| {
        Some(if path.starts_with("/log") {
            Space {
                id: 2,
                free: 50 * GIB,
                total: 100 * GIB,
            }
        } else {
            // Losing 400 MiB/s to someone else's writes, 900 MiB free at the start.
            let lost = started.elapsed().as_millis() as u64 * 400 * MIB / 1000;
            Space {
                id: 1,
                free: (900 * MIB).saturating_sub(lost),
                total: 100 * GIB,
            }
        })
    });
    let (_, command, command_use) = writing(1, 3 * GIB, 200 * MIB);
    let current = owner("agent", true, vec![command_use], vec![(1, command)]);
    {
        let mut observation = current.lock().unwrap();
        let idle = disk_use::VolumeWrites {
            id: 1,
            path: "/scratch/output".into(),
            written: 0,
            rate: 0,
            files: Default::default(),
            open: [11].into(),
            written_by_inode: Default::default(),
            stream_progress_by_inode: Default::default(),
            position_written_by_inode: Default::default(),
            receiving: true,
        };
        let log = disk_use::VolumeWrites {
            id: 2,
            path: "/log/out".into(),
            written: 0,
            rate: 0,
            files: Default::default(),
            open: [12].into(),
            written_by_inode: Default::default(),
            stream_progress_by_inode: Default::default(),
            position_written_by_inode: Default::default(),
            receiving: false,
        };
        observation.disk_writes.insert(1, vec![idle, log]);
    }
    let mut ledger = Ledger::new(None);
    for _ in 0..2 {
        ledger.pass(
            std::slice::from_ref(&current),
            &current,
            &room(GIB, false, &*volume),
        );
        std::thread::sleep(Duration::from_millis(250));
    }
    assert!(
        ledger.take_fillers(&current).is_empty(),
        "its log traffic was charged to the idle output volume"
    );
}

// Both destinations are standard streams: no non-stream descriptor can mask
// a mistaken fallback onto the other command's volume.
fn stream_writer(
    pid: u32,
    volume: u64,
    rate: u64,
) -> (Entry, pool::CommandUse, disk_use::VolumeWrites) {
    let (_, entry, command) = writing(pid, 3 * GIB, rate);
    let output = disk_use::VolumeWrites {
        id: volume,
        path: if volume == 2 {
            "/log/out"
        } else {
            "/scratch/out"
        }
        .into(),
        written: 3 * GIB,
        rate,
        files: [u64::from(pid)].into(),
        open: [u64::from(pid)].into(),
        written_by_inode: [(u64::from(pid), 3 * GIB)].into(),
        stream_progress_by_inode: Default::default(),
        position_written_by_inode: [(u64::from(pid), 3 * GIB)].into(),
        receiving: false,
    };
    (entry, command, output)
}

fn stream_volumes() -> Box<Volume> {
    let scratch = losing(GIB, 300 * MIB);
    Box::new(move |path| {
        if path.starts_with("/log") {
            Some(Space {
                id: 2,
                free: 50 * GIB,
                total: 100 * GIB,
            })
        } else {
            scratch(path)
        }
    })
}

#[test]
fn stdout_only_writers_keep_their_volume_and_stop_only_the_filler() {
    let (logger, logger_use, log) = stream_writer(1, 2, 700 * MIB);
    let (filler, filler_use, scratch) = stream_writer(2, 1, 300 * MIB);
    let current = owner(
        "agent",
        true,
        vec![logger_use, filler_use],
        vec![(1, logger), (2, filler)],
    );
    current.lock().unwrap().disk_writes = [(1, vec![log]), (2, vec![scratch])].into();
    let members = std::slice::from_ref(&current);
    let placed = writers(members);
    assert_eq!(
        placed
            .iter()
            .map(|w| (w.pid, w.volume, w.rate))
            .collect::<Vec<_>>(),
        vec![(1, 2, 700 * MIB), (2, 1, 300 * MIB)]
    );
    let fillers = pass_twice(members, &*stream_volumes());
    assert_eq!(
        fillers.iter().map(|(pid, _)| *pid).collect::<Vec<_>>(),
        vec![2]
    );
    assert_eq!(fillers[0].1.rate, 300 * MIB);
}

#[test]
fn stdout_only_writer_is_left_alone_when_another_volume_loses_room() {
    let (logger, logger_use, log) = stream_writer(1, 2, 700 * MIB);
    let current = owner("agent", true, vec![logger_use], vec![(1, logger)]);
    current.lock().unwrap().disk_writes.insert(1, vec![log]);
    assert!(pass_twice(std::slice::from_ref(&current), &*stream_volumes()).is_empty());
}

#[test]
fn attributed_scratch_rate_is_independent_of_stdout_growth() {
    // The last interval can be steady or a burst faster than the command's
    // two-second average. Neither changes the separately observed scratch output.
    for latest_rate in [700 * MIB, 2800 * MIB] {
        let (generator, mut usage, mut log) = stream_writer(1, 2, 700 * MIB);
        usage.writes = 0;
        usage.write_rate = 1000 * MIB;
        log.written = 0;
        log.written_by_inode
            .values_mut()
            .for_each(|bytes| *bytes = 0);
        log.position_written_by_inode = log.written_by_inode.clone();
        let current = owner("agent", true, vec![usage], vec![(1, generator)]);
        {
            let mut observation = current.lock().unwrap();
            observation.samples = vec![write_sample(1, 1000)];
            observation.disk_writes.insert(1, vec![log]);
        }
        let watched = [(1, (300 * MIB, PathBuf::from("/scratch")))].into();
        let members = std::slice::from_ref(&current);
        assert!(watched_writers(members, &watched).is_empty());
        {
            let mut observation = current.lock().unwrap();
            observation.samples = vec![write_sample(1, 3000)];
            observation.commands[0].writes = 2000 * MIB;
            let output = &mut observation.disk_writes.get_mut(&1).unwrap()[0];
            output.written = 1400 * MIB;
            output.written_by_inode = [(1, 1400 * MIB)].into();
            let positions = output.written_by_inode.clone();
            output.position_written_by_inode = positions;
            output.rate = latest_rate;
        }
        observed_scratch(&current, 600 * MIB, 300 * MIB);
        let unplaced = watched_writers(members, &watched);
        assert_eq!(unplaced.len(), 1);
        assert_eq!(unplaced[0].rate, 300 * MIB);
        assert_eq!(unplaced[0].volume, 1);
        // A new explicit receiving observation supplies the current rate;
        // the closing log never supplies bytes for another filesystem.
        {
            let mut observation = current.lock().unwrap();
            observation.samples = vec![write_sample(1, 3500)];
            observation.commands[0].writes = 2500 * MIB;
            observation.disk_writes.remove(&1);
        }
        observed_scratch(&current, 600 * MIB, 240 * MIB);
        current.lock().unwrap().commands[0].write_rate = 240 * MIB;
        assert_eq!(watched_writers(members, &watched)[0].rate, 240 * MIB);
        // A protection/settling gap supplies no current delta. Nor may
        // the residual exceed what the sampler says the command writes now.
        {
            let mut observation = current.lock().unwrap();
            observation.samples = vec![write_sample(1, 10000)];
            observation.commands[0].writes = 10000 * MIB;
            observation.commands[0].write_rate = 12 * MIB;
        }
        assert!(watched_writers(members, &watched).is_empty());
        // A replacement process must not inherit that byte history, even
        // when its counters would make it a runaway under the old identity.
        {
            let mut observation = current.lock().unwrap();
            observation.samples[0] = write_sample(1, 11000);
            observation.samples[0].process_id = "replacement".into();
            observation.commands[0].writes = 12000 * MIB;
            observation.commands[0].write_rate = 1000 * MIB;
        }
        current.lock().unwrap().disk_writes.clear();
        assert!(watched_writers(members, &watched).is_empty());
    }
}

#[test]
fn a_bursty_stdout_logger_is_not_charged_to_another_volume_during_its_quiet_interval() {
    let (logger, mut usage, mut log) = stream_writer(1, 2, 700 * MIB);
    usage.writes = 0;
    log.written = 0;
    log.written_by_inode
        .values_mut()
        .for_each(|bytes| *bytes = 0);
    log.position_written_by_inode = log.written_by_inode.clone();
    let current = owner("agent", true, vec![usage], vec![(1, logger)]);
    current.lock().unwrap().disk_writes.insert(1, vec![log]);
    let volume = stream_volumes();
    let mut ledger = Ledger::new(None);
    // The baseline and burst precede the quiet interval. Command writes are
    // still 700 MiB/s over two seconds when the latest file-growth rate is zero.
    for (at, written, rate) in [(1000, 0, 0), (2000, 1400 * MIB, 1400 * MIB)] {
        {
            let mut observation = current.lock().unwrap();
            observation.samples = vec![write_sample(1, at)];
            observation.commands[0].writes = written;
            let output = &mut observation.disk_writes.get_mut(&1).unwrap()[0];
            output.written = written;
            output.written_by_inode = [(1, written)].into();
            let positions = output.written_by_inode.clone();
            output.position_written_by_inode = positions;
            output.rate = rate;
        }
        ledger.pass(
            std::slice::from_ref(&current),
            &current,
            &room(GIB, false, &*volume),
        );
        assert!(ledger.take_fillers(&current).is_empty());
        std::thread::sleep(Duration::from_millis(250));
    }
    let (filler, filler_use, scratch) = stream_writer(2, 1, 300 * MIB);
    {
        let mut observation = current.lock().unwrap();
        observation.samples = vec![write_sample(1, 3000), write_sample(2, 3000)];
        let output = &mut observation.disk_writes.get_mut(&1).unwrap()[0];
        output.rate = 0;
        output.files.clear();
        observation.commands.push(filler_use);
        observation.admission.insert(2, filler);
        observation.disk_writes.insert(2, vec![scratch]);
    }
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert_eq!(
        ledger
            .take_fillers(&current)
            .iter()
            .map(|(pid, _)| *pid)
            .collect::<Vec<_>>(),
        vec![2]
    );
}

fn write_sample(pid: u32, at: u64) -> super::super::sampling::ProcessSample {
    super::super::sampling::ProcessSample {
        process_id: format!("stream-{pid}"),
        pid,
        command: "writer".into(),
        resident_set_bytes: 0,
        cpu_millis: 0,
        disk_io_bytes: None,
        disk_written_bytes: None,
        deleted_open_bytes: 0,
        outlived: false,
        sampled_at_ms: at,
        age_ms: at,
    }
}

#[test]
fn r3_a_stream_closing_after_a_final_burst_does_not_make_its_logger_the_filler() {
    let (logger, usage, mut log) = stream_writer(1, 2, 400 * MIB);
    log.written = 0;
    log.written_by_inode
        .values_mut()
        .for_each(|bytes| *bytes = 0);
    log.position_written_by_inode = log.written_by_inode.clone();
    log.rate = 0;
    log.files.clear();
    let current = owner("agent", true, vec![usage], vec![(1, logger)]);
    {
        let mut observation = current.lock().unwrap();
        observation.samples = vec![write_sample(1, 10000)];
        observation.disk_writes.insert(1, vec![log]);
    }
    let volume = stream_volumes();
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert!(ledger.take_fillers(&current).is_empty());
    std::thread::sleep(Duration::from_millis(250));
    let (filler, filler_use, scratch) = stream_writer(2, 1, 300 * MIB);
    {
        let mut observation = current.lock().unwrap();
        // All these new bytes may belong to the healthy stream's final
        // interval: the sampler cannot inspect its now-closed descriptor.
        observation.commands[0].writes += 800 * MIB;
        observation.samples = vec![write_sample(1, 12000), write_sample(2, 12000)];
        observation.disk_writes.remove(&1);
        observation.commands.push(filler_use);
        observation.admission.insert(2, filler);
        observation.disk_writes.insert(2, vec![scratch]);
    }
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert_eq!(
        ledger
            .take_fillers(&current)
            .iter()
            .map(|(pid, _)| *pid)
            .collect::<Vec<_>>(),
        vec![2]
    );
}

#[test]
fn r3_stable_stdout_and_rotating_stderr_do_not_erase_a_generators_valid_residual() {
    let (generator, usage, mut log) = stream_writer(1, 2, 300 * MIB);
    log.written = 0;
    log.written_by_inode
        .values_mut()
        .for_each(|bytes| *bytes = 0);
    log.position_written_by_inode = log.written_by_inode.clone();
    log.rate = 0;
    log.files.clear();
    let current = owner("agent", true, vec![usage], vec![(1, generator)]);
    current.lock().unwrap().disk_writes.insert(1, vec![log]);
    let volume = stream_volumes();
    let mut ledger = Ledger::new(None);
    let mut stopped = false;
    for n in 0..=10 {
        {
            let mut observation = current.lock().unwrap();
            observation.samples = vec![write_sample(1, 10000 + n * 250)];
            observation.commands[0].writes = 3 * GIB + n * 75 * MIB;
            let output = &mut observation.disk_writes.get_mut(&1).unwrap()[0];
            // stdout inode11 stays open; the tiny stderr file rotates every
            // half second, between samples. The receiving scratch output is supplied independently below.
            let stderr = 12 + n / 2;
            output.open = [11, stderr].into();
            output.written = (n % 2) * 4096;
            output.written_by_inode = [(11, 0), (stderr, output.written)].into();
            let positions = output.written_by_inode.clone();
            output.position_written_by_inode = positions;
            output.rate = if n % 2 == 1 { 16384 } else { 0 };
            output.files = if n % 2 == 1 {
                [stderr].into()
            } else {
                Default::default()
            };
        }
        observed_scratch(&current, n * 75 * MIB, if n == 0 { 0 } else { 300 * MIB });
        ledger.pass(
            std::slice::from_ref(&current),
            &current,
            &room(GIB, false, &*volume),
        );
        let fillers = ledger.take_fillers(&current);
        if !fillers.is_empty() {
            assert_eq!(
                fillers.iter().map(|(pid, _)| *pid).collect::<Vec<_>>(),
                vec![1]
            );
            assert!(fillers[0].1.rate >= 128 * MIB);
            stopped = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    assert!(
        stopped,
        "stderr rotation erased the sustained scratch filler's valid write deltas"
    );
}

#[test]
fn later_stream_growth_corrects_an_earlier_apparent_residual_in_the_same_window() {
    let (logger, mut usage, mut log) = stream_writer(1, 2, 500 * MIB);
    usage.writes = 0;
    log.written = 0;
    log.written_by_inode
        .values_mut()
        .for_each(|bytes| *bytes = 0);
    log.position_written_by_inode = log.written_by_inode.clone();
    log.rate = 0;
    let current = owner("agent", true, vec![usage], vec![(1, logger)]);
    current.lock().unwrap().disk_writes.insert(1, vec![log]);
    let watched = [(1, (300 * MIB, PathBuf::from("/scratch")))].into();
    let members = std::slice::from_ref(&current);
    for (at, written, streamed) in [
        (1000, 0, 0),
        (2000, 1000 * MIB, 0),
        (3000, 1000 * MIB, 1000 * MIB),
    ] {
        {
            let mut observation = current.lock().unwrap();
            observation.samples = vec![write_sample(1, at)];
            observation.commands[0].writes = written;
            observation.disk_writes.get_mut(&1).unwrap()[0].written = streamed;
            observation.disk_writes.get_mut(&1).unwrap()[0].written_by_inode =
                [(1, streamed)].into();
            let positions = observation.disk_writes.get_mut(&1).unwrap()[0]
                .written_by_inode
                .clone();
            observation.disk_writes.get_mut(&1).unwrap()[0].position_written_by_inode = positions;
        }
        current.lock().unwrap().disk_writes.get_mut(&1).unwrap()[0].position_written_by_inode =
            [(1, written)].into();
        // Advance the measurements before inspecting the complete window.
        assert!(watched_writers(members, &watched).is_empty());
    }
    assert!(
        watched_writers(members, &watched).is_empty(),
        "all command bytes were accounted for by the stable stream"
    );
}

#[test]
fn r4_unchanged_stdout_growth_cancels_residual_when_stderr_rotates() {
    let (logger, mut usage, mut log) = stream_writer(1, 2, 500 * MIB);
    usage.writes = 2000 * MIB;
    log.written = 2000 * MIB;
    log.rate = 0;
    log.files.clear();
    log.open = [11, 12].into();
    log.written_by_inode = [(11, 0), (12, 2000 * MIB)].into();
    let positions = log.written_by_inode.clone();
    log.position_written_by_inode = positions;
    let current = owner("agent", true, vec![usage], vec![(1, logger)]);
    current.lock().unwrap().disk_writes.insert(1, vec![log]);
    let watched = [(1, (300 * MIB, PathBuf::from("/scratch")))].into();
    let members = std::slice::from_ref(&current);
    for (at, written, streamed, stderr) in [
        (1000, 2000 * MIB, 2000 * MIB, 12),
        (2000, 3000 * MIB, 2000 * MIB, 12),
        (3000, 3000 * MIB, 1000 * MIB, 13),
    ] {
        {
            let mut observation = current.lock().unwrap();
            observation.samples = vec![write_sample(1, at)];
            observation.commands[0].writes = written;
            let output = &mut observation.disk_writes.get_mut(&1).unwrap()[0];
            // stdout11's delayed growth must still cancel the residual when
            // stderr12, including its earlier bytes, is replaced by stderr13.
            output.open = [11, stderr].into();
            output.written = streamed;
            output.written_by_inode = if stderr == 12 {
                [(11, 0), (12, 2000 * MIB)].into()
            } else {
                [(11, 1000 * MIB), (13, 0)].into()
            };
            let positions = output.written_by_inode.clone();
            output.position_written_by_inode = positions;
        }
        current.lock().unwrap().disk_writes.get_mut(&1).unwrap()[0].position_written_by_inode =
            if stderr == 12 {
                [(11, written - 2000 * MIB), (12, 2000 * MIB)].into()
            } else {
                [(11, 1000 * MIB), (13, 0)].into()
            };
        assert!(watched_writers(members, &watched).is_empty());
    }
    assert!(
        watched_writers(members, &watched).is_empty(),
        "stderr rotation hid the unchanged stdout inode's measured growth"
    );
}

#[test]
fn r4_a_repeated_timestamp_keeps_the_first_command_counter_baseline() {
    let (generator, mut usage, mut log) = stream_writer(1, 2, 300 * MIB);
    usage.writes = 0;
    log.written = 0;
    log.written_by_inode
        .values_mut()
        .for_each(|bytes| *bytes = 0);
    log.position_written_by_inode = log.written_by_inode.clone();
    log.rate = 0;
    log.files.clear();
    let current = owner("agent", true, vec![usage], vec![(1, generator)]);
    current.lock().unwrap().disk_writes.insert(1, vec![log]);
    let watched = [(1, (300 * MIB, PathBuf::from("/scratch")))].into();
    let members = std::slice::from_ref(&current);
    for (at, written) in [(1000, 0), (2000, 0), (2000, 400 * MIB), (3000, 600 * MIB)] {
        {
            let mut observation = current.lock().unwrap();
            observation.samples = vec![write_sample(1, at)];
            observation.commands[0].writes = written;
        }
        drop(watched_writers(members, &watched));
    }
    observed_scratch(&current, 600 * MIB, 300 * MIB);
    assert_eq!(
        watched_writers(members, &watched)
            .iter()
            .map(|writer| (writer.pid, writer.rate))
            .collect::<Vec<_>>(),
        vec![(1, 300 * MIB)]
    );
}

#[cfg(target_os = "linux")]
#[test]
fn r4_sampler_keeps_unchanged_inode_growth_across_rotation_and_repeated_timestamps() {
    use std::io::Write;
    use std::os::unix::fs::MetadataExt;
    let dir = crate::test_support::TestTempDir::new("stream-inode-growth");
    let mut stdout = std::fs::File::create(dir.join("stdout")).unwrap();
    let stderr = std::fs::File::create(dir.join("stderr-old")).unwrap();
    let stdout_meta = stdout.metadata().unwrap();
    let old_inode = stderr.metadata().unwrap().ino();
    let mut growth = disk_use::WriteGrowth::default();
    let pids = [std::process::id()];
    growth.sample(&pids, 1000);
    stdout.write_all(&vec![1; MIB as usize]).unwrap();
    stdout.sync_all().unwrap();
    // Keep the old inode allocated until the replacement exists, so it
    // cannot be reused and obscure the topology change in this fixture.
    let replacement = std::fs::File::create(dir.join("stderr-new")).unwrap();
    let new_inode = replacement.metadata().unwrap().ino();
    drop(stderr);
    let rotated = growth.sample(&pids, 2000);
    let volume = rotated.iter().find(|v| v.id == stdout_meta.dev()).unwrap();
    let observed = volume.written_by_inode[&stdout_meta.ino()];
    assert!(observed >= MIB);
    assert!(!volume.written_by_inode.contains_key(&old_inode));
    assert_eq!(volume.written_by_inode[&new_inode], 0);
    stdout.write_all(&vec![2; MIB as usize]).unwrap();
    stdout.sync_all().unwrap();
    let repeated = growth.sample(&pids, 2000);
    assert_eq!(
        repeated
            .iter()
            .find(|v| v.id == stdout_meta.dev())
            .unwrap()
            .written_by_inode[&stdout_meta.ino()],
        observed
    );
    let next = growth.sample(&pids, 3000);
    assert!(
        next.iter()
            .find(|v| v.id == stdout_meta.dev())
            .unwrap()
            .written_by_inode[&stdout_meta.ino()]
            >= observed + MIB
    );
}

#[test]
fn r5_new_stdout_bytes_in_an_excluded_interval_do_not_erase_prior_filler_writes() {
    let (generator, mut usage, mut log) = stream_writer(1, 2, 600 * MIB);
    usage.writes = 0;
    log.written = 0;
    log.rate = 0;
    log.files.clear();
    log.open = [11, 12].into();
    log.written_by_inode = [(11, 0), (12, 0)].into();
    let positions = log.written_by_inode.clone();
    log.position_written_by_inode = positions;
    let current = owner("agent", true, vec![usage], vec![(1, generator)]);
    current.lock().unwrap().disk_writes.insert(1, vec![log]);
    let watched = [(1, (300 * MIB, PathBuf::from("/scratch")))].into();
    let members = std::slice::from_ref(&current);
    for (at, written, streamed, stderr) in [
        (1000, 0, 0, 12),
        (2000, 600 * MIB, 0, 12),
        (3000, 1700 * MIB, 500 * MIB, 13),
    ] {
        {
            let mut observation = current.lock().unwrap();
            observation.samples = vec![write_sample(1, at)];
            observation.commands[0].writes = written;
            let output = &mut observation.disk_writes.get_mut(&1).unwrap()[0];
            output.open = [11, stderr].into();
            output.written = streamed;
            output.written_by_inode = [(11, streamed), (stderr, 0)].into();
            let positions = output.written_by_inode.clone();
            output.position_written_by_inode = positions;
        }
        drop(watched_writers(members, &watched));
    }
    observed_scratch(&current, 600 * MIB, 300 * MIB);
    assert_eq!(
        watched_writers(members, &watched)
            .iter()
            .map(|writer| (writer.pid, writer.rate))
            .collect::<Vec<_>>(),
        vec![(1, 300 * MIB)],
        "new stdout bytes consumed command bytes that were never credited"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn r5_a_close_and_reopen_on_a_repeated_sample_does_not_make_the_logger_the_filler() {
    use std::io::Write;
    use std::os::unix::fs::MetadataExt;
    let dir = crate::test_support::TestTempDir::new("stream-repeat-reopen");
    let path = dir.join("healthy.log");
    let file = std::fs::File::create(&path).unwrap();
    let inode = file.metadata().unwrap().ino();
    let mut growth = disk_use::WriteGrowth::default();
    let pids = [std::process::id()];
    // Keep the test runner's stdout intact. Use a private regular descriptor
    // for real inode-cache sampling, then mark that one file as a redirected
    // stream in the ledger's existing synthetic two-volume fixture.
    let stream = |rows: Vec<disk_use::VolumeWrites>| {
        rows.into_iter()
            .find_map(|mut output| {
                let written = *output.written_by_inode.get(&inode)?;
                output.id = 2;
                output.path = "/log/out".into();
                output.written = written;
                output.rate = 0;
                output.open = [inode].into();
                output.files.clear();
                output.written_by_inode = [(inode, written)].into();
                let positions = output.written_by_inode.clone();
                output.position_written_by_inode = positions;
                output.receiving = false;
                Some(vec![output])
            })
            .unwrap_or_default()
    };
    let first = stream(growth.sample(&pids, 1000));
    assert_eq!(first[0].written_by_inode[&inode], 0);
    let (logger, mut usage, _) = stream_writer(1, 2, 400 * MIB);
    usage.writes = 0;
    let current = owner("agent", true, vec![usage], vec![(1, logger)]);
    {
        let mut observation = current.lock().unwrap();
        observation.samples = vec![write_sample(1, 1000)];
        observation.disk_writes.insert(1, first);
    }
    let volume = stream_volumes();
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert!(ledger.take_fillers(&current).is_empty());
    drop(file);
    let closed = stream(growth.sample(&pids, 1000));
    assert!(closed.is_empty());
    current.lock().unwrap().disk_writes.remove(&1);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert!(ledger.take_fillers(&current).is_empty());
    let mut reopened = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    assert_eq!(reopened.metadata().unwrap().ino(), inode);
    reopened.write_all(&vec![1; 2 * MIB as usize]).unwrap();
    reopened.sync_all().unwrap();
    let fresh = stream(growth.sample(&pids, 3000));
    assert_eq!(
        fresh[0].written_by_inode[&inode], 0,
        "the sampler rebaselines a reopened inode"
    );
    let (filler, filler_use, scratch) = stream_writer(2, 1, 300 * MIB);
    {
        let mut observation = current.lock().unwrap();
        observation.commands[0].writes = 800 * MIB;
        observation.samples = vec![write_sample(1, 3000), write_sample(2, 3000)];
        observation.disk_writes.insert(1, fresh);
        observation.commands.push(filler_use);
        observation.admission.insert(2, filler);
        observation.disk_writes.insert(2, vec![scratch]);
    }
    std::thread::sleep(Duration::from_millis(250));
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert_eq!(
        ledger
            .take_fillers(&current)
            .iter()
            .map(|(pid, _)| *pid)
            .collect::<Vec<_>>(),
        vec![2]
    );
}

fn r6_volumes(free: &Arc<AtomicU64>) -> Box<Volume> {
    let free = free.clone();
    Box::new(move |path| {
        Some(Space {
            id: if path.starts_with("/log") { 2 } else { 1 },
            free: if path.starts_with("/log") {
                50 * GIB
            } else {
                free.load(Ordering::SeqCst)
            },
            total: 100 * GIB,
        })
    })
}

#[test]
fn r6_delayed_stdout_growth_and_a_final_stderr_burst_stop_only_the_scratch_filler() {
    let (logger, mut usage, mut log) = stream_writer(1, 2, 500 * MIB);
    usage.writes = 2000 * MIB;
    log.written = 2000 * MIB;
    log.rate = 0;
    log.files.clear();
    log.open = [11, 12].into();
    log.written_by_inode = [(11, 0), (12, 2000 * MIB)].into();
    let positions = log.written_by_inode.clone();
    log.position_written_by_inode = positions;
    let current = owner("agent", true, vec![usage], vec![(1, logger)]);
    current.lock().unwrap().disk_writes.insert(1, vec![log]);
    let free = Arc::new(AtomicU64::new(10 * GIB));
    let volume = r6_volumes(&free);
    let mut ledger = Ledger::new(None);
    for (at, written) in [(1000, 2000 * MIB), (2000, 3000 * MIB)] {
        {
            let mut observation = current.lock().unwrap();
            observation.samples = vec![write_sample(1, at)];
            observation.commands[0].writes = written;
            observation.disk_writes.get_mut(&1).unwrap()[0].position_written_by_inode =
                [(11, written - 2000 * MIB), (12, 2000 * MIB)].into();
        }
        ledger.pass(
            std::slice::from_ref(&current),
            &current,
            &room(GIB, false, &*volume),
        );
        assert!(ledger.take_fillers(&current).is_empty());
        std::thread::sleep(Duration::from_millis(250));
    }
    let (filler, filler_use, scratch) = stream_writer(2, 1, 300 * MIB);
    {
        let mut observation = current.lock().unwrap();
        observation.samples = vec![write_sample(1, 3000), write_sample(2, 3000)];
        observation.commands[0].writes = 3800 * MIB;
        let output = &mut observation.disk_writes.get_mut(&1).unwrap()[0];
        output.open = [11].into();
        output.written = 1000 * MIB;
        output.written_by_inode = [(11, 1000 * MIB)].into();
        let positions = output.written_by_inode.clone();
        output.position_written_by_inode = positions;
        output.rate = 1000 * MIB;
        output.files = [11].into();
        observation.commands.push(filler_use);
        observation.admission.insert(2, filler);
        observation.disk_writes.insert(2, vec![scratch]);
    }
    free.store(GIB, Ordering::SeqCst);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert_eq!(
        ledger
            .take_fillers(&current)
            .iter()
            .map(|(pid, _)| *pid)
            .collect::<Vec<_>>(),
        vec![2]
    );
}

#[cfg(target_os = "linux")]
#[test]
fn r6_sampled_stream_position_keeps_an_overwriter_on_its_healthy_volume() {
    use std::io::{Seek, Write};
    use std::os::unix::fs::MetadataExt;
    let dir = crate::test_support::TestTempDir::new("stream-position-evidence");
    let mut stdout = std::fs::File::create(dir.join("stdout")).unwrap();
    stdout.write_all(&vec![0; 2 * MIB as usize]).unwrap();
    stdout.sync_all().unwrap();
    stdout.rewind().unwrap();
    let mut stderr = std::fs::File::create(dir.join("stderr")).unwrap();
    let stdout_inode = stdout.metadata().unwrap().ino();
    let stderr_inode = stderr.metadata().unwrap().ino();
    let allocated = stdout.metadata().unwrap().blocks();
    let mut growth = disk_use::WriteGrowth::default();
    let pids = [std::process::id()];
    // Real descriptor/metadata sampling, with only the selected private files
    // marked as streams in the synthetic-volume ledger. No global stdout swap.
    let stream = |rows: Vec<disk_use::VolumeWrites>| {
        rows.into_iter()
            .find_map(|mut output| {
                if !output.written_by_inode.contains_key(&stdout_inode) {
                    return None;
                }
                output.id = 2;
                output.path = "/log/out".into();
                output
                    .open
                    .retain(|inode| *inode == stdout_inode || *inode == stderr_inode);
                output
                    .written_by_inode
                    .retain(|inode, _| *inode == stdout_inode || *inode == stderr_inode);
                for written in output.written_by_inode.values_mut() {
                    *written *= 500;
                }
                output
                    .position_written_by_inode
                    .retain(|inode, _| *inode == stdout_inode || *inode == stderr_inode);
                for position in output.position_written_by_inode.values_mut() {
                    *position *= 500;
                }
                output.written = output.written_by_inode.values().sum();
                output.rate = 0;
                output.files.clear();
                output.receiving = false;
                Some(vec![output])
            })
            .unwrap_or_default()
    };
    let first = stream(growth.sample(&pids, 1000));
    assert_eq!(first[0].position_written_by_inode[&stdout_inode], 0);
    let (logger, mut usage, _) = stream_writer(1, 2, 500 * MIB);
    usage.writes = 0;
    let current = owner("agent", true, vec![usage], vec![(1, logger)]);
    {
        let mut observation = current.lock().unwrap();
        observation.samples = vec![write_sample(1, 1000)];
        observation.disk_writes.insert(1, first);
    }
    let free = Arc::new(AtomicU64::new(10 * GIB));
    let volume = r6_volumes(&free);
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert!(ledger.take_fillers(&current).is_empty());
    std::thread::sleep(Duration::from_millis(250));
    stdout.write_all(&vec![1; 2 * MIB as usize]).unwrap();
    stdout.sync_all().unwrap();
    assert_eq!(
        stdout.metadata().unwrap().blocks(),
        allocated,
        "this fixture rewrites already allocated blocks"
    );
    let second = stream(growth.sample(&pids, 2000));
    assert_eq!(second[0].written_by_inode[&stdout_inode], 0);
    assert_eq!(stdout.stream_position().unwrap(), 2 * MIB);
    assert!(
        !second[0]
            .position_written_by_inode
            .contains_key(&stdout_inode),
        "an overwrite offset alone cannot prove how much was written"
    );
    {
        let mut observation = current.lock().unwrap();
        observation.samples = vec![write_sample(1, 2000)];
        observation.commands[0].writes = 1000 * MIB;
        observation.disk_writes.insert(1, second);
    }
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert!(ledger.take_fillers(&current).is_empty());
    std::thread::sleep(Duration::from_millis(250));
    stderr.write_all(&vec![2; 2 * MIB as usize]).unwrap();
    stderr.sync_all().unwrap();
    drop(stderr);
    let third = stream(growth.sample(&pids, 3000));
    assert_eq!(
        third[0].position_written_by_inode[&stdout_inode], 0,
        "the next quiet sample must not credit the earlier unproven jump"
    );
    assert!(!third[0]
        .position_written_by_inode
        .contains_key(&stderr_inode));
    let (filler, filler_use, scratch) = stream_writer(2, 1, 300 * MIB);
    {
        let mut observation = current.lock().unwrap();
        observation.samples = vec![write_sample(1, 3000), write_sample(2, 3000)];
        observation.commands[0].writes = 1800 * MIB;
        observation.disk_writes.insert(1, third);
        observation.commands.push(filler_use);
        observation.admission.insert(2, filler);
        observation.disk_writes.insert(2, vec![scratch]);
    }
    free.store(GIB, Ordering::SeqCst);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert_eq!(
        ledger
            .take_fillers(&current)
            .iter()
            .map(|(pid, _)| *pid)
            .collect::<Vec<_>>(),
        vec![2]
    );
}

#[cfg(target_os = "linux")]
#[test]
fn r6_position_read_write_movement_is_not_trusted_for_write_attribution() {
    use std::io::{Read, Seek, Write};
    use std::os::unix::fs::MetadataExt;
    let dir = crate::test_support::TestTempDir::new("stream-rw-position");
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(dir.join("rw"))
        .unwrap();
    file.write_all(&vec![0; 2 * MIB as usize]).unwrap();
    file.sync_all().unwrap();
    file.rewind().unwrap();
    let meta = file.metadata().unwrap();
    let mut growth = disk_use::WriteGrowth::default();
    let pids = [std::process::id()];
    growth.sample(&pids, 1000);
    // The file really changes, but almost all cursor movement is a read.
    file.write_all(&[1]).unwrap();
    file.read_exact(&mut vec![0; MIB as usize]).unwrap();
    let rows = growth.sample(&pids, 2000);
    let output = rows.iter().find(|output| output.id == meta.dev()).unwrap();
    assert_eq!(output.written_by_inode[&meta.ino()], 0);
    assert!(
        !output.position_written_by_inode.contains_key(&meta.ino()),
        "read movement supplied purported stream-write evidence"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn r6_position_forward_seek_is_not_stream_write_evidence() {
    use std::io::{Seek, SeekFrom, Write};
    use std::os::unix::fs::MetadataExt;
    let dir = crate::test_support::TestTempDir::new("stream-seek-position");
    let mut file = std::fs::File::create(dir.join("seek")).unwrap();
    file.write_all(&vec![0; 2 * MIB as usize]).unwrap();
    file.sync_all().unwrap();
    file.rewind().unwrap();
    let meta = file.metadata().unwrap();
    let mut growth = disk_use::WriteGrowth::default();
    let pids = [std::process::id()];
    growth.sample(&pids, 1000);
    file.seek(SeekFrom::Start(MIB)).unwrap();
    let rows = growth.sample(&pids, 2000);
    let output = rows.iter().find(|output| output.id == meta.dev()).unwrap();
    assert_eq!(output.written_by_inode[&meta.ino()], 0);
    assert!(
        !output.position_written_by_inode.contains_key(&meta.ino()),
        "a pure seek supplied purported stream-write evidence"
    );
}

/// A volume that starts with `free` and loses `per_second` from its first reading.
fn losing(free: u64, per_second: u64) -> Box<Volume> {
    let started = Instant::now();
    Box::new(move |_| {
        let lost = started.elapsed().as_millis() as u64 * per_second / 1000;
        Some(Space {
            id: 1,
            free: free.saturating_sub(lost),
            total: 100 * GIB,
        })
    })
}

fn pass_twice(members: &[Arc<Mutex<Observation>>], volume: &Volume) -> Vec<(u32, Filling)> {
    let mut ledger = Ledger::new(None);
    for _ in 0..2 {
        for member in members {
            ledger.pass(members, member, &room(GIB, false, volume));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    members
        .iter()
        .flat_map(|member| ledger.take_fillers(member))
        .collect()
}

// The below-floor stop keeps its evidence: a slow writer that only rewrites a file it holds, on a
// volume that is not losing room, frees nothing by being stopped (reviewer 11-24, P1).
#[test]
fn a_slow_overwriter_on_a_volume_that_is_not_losing_room_is_left_alone_below_the_floor() {
    // 128 MiB free is below half the 512 MiB floor; the volume is steady.
    let (_, rewriter, rewriter_use) = writing(1, 3 * GIB, 10 * MIB);
    let current = owner("agent", true, vec![rewriter_use], vec![(1, rewriter)]);
    {
        let mut observation = current.lock().unwrap();
        let outputs = observation.disk_writes.get_mut(&1).unwrap();
        outputs[0].files.clear();
        outputs[0].rate = 0;
        outputs[0].open = [1].into();
    }
    assert!(
        fillers_after_two_passes(128 * MIB, 0, &current).is_empty(),
        "a space-neutral writer was stopped below the floor on a volume that loses no room"
    );
}

// Miguel 11-24 (row 376): within 5 s of full at the rate the volume is losing room, the fastest
// agent writer at 128 MiB/s or more is stopped. No proof that it allocates is asked for: an
// overwriter is stopped too, an accepted cost in a real emergency.
#[test]
fn a_runaway_overwriter_is_stopped_when_the_volume_is_within_five_seconds_of_full() {
    // It rewrites a file it holds open at 200 MiB/s, while another command allocates 400 MiB/s
    // on the same volume: 1500 MiB free is under four seconds from full.
    let (_, rewriter, rewriter_use) = writing(1, 3 * GIB, 200 * MIB);
    let current = owner("agent", true, vec![rewriter_use], vec![(1, rewriter)]);
    {
        let mut observation = current.lock().unwrap();
        let outputs = observation.disk_writes.get_mut(&1).unwrap();
        outputs[0].files.clear();
        outputs[0].rate = 0;
        outputs[0].open = [1].into();
    }
    let volume = losing(1500 * MIB, 400 * MIB);
    let fillers = pass_twice(std::slice::from_ref(&current), &*volume);
    assert_eq!(
        fillers.len(),
        1,
        "a runaway writer on a volume seconds from full kept writing"
    );
    assert_eq!(fillers[0].0, 1);
}

#[test]
fn a_writer_below_the_runaway_rate_is_not_stopped_by_the_fill_horizon() {
    let (_, steady, steady_use) = writing(1, 3 * GIB, 100 * MIB);
    let current = owner("agent", true, vec![steady_use], vec![(1, steady)]);
    let volume = losing(900 * MIB, 400 * MIB);
    assert!(
        pass_twice(std::slice::from_ref(&current), &*volume).is_empty(),
        "a 100 MiB/s writer was stopped for a volume seconds from full"
    );
}

#[test]
fn a_volume_that_is_not_losing_room_stops_nobody_within_the_horizon() {
    let (_, rewriter, rewriter_use) = writing(1, 3 * GIB, 200 * MIB);
    let current = owner("agent", true, vec![rewriter_use], vec![(1, rewriter)]);
    let volume = losing(900 * MIB, 0);
    assert!(
        pass_twice(std::slice::from_ref(&current), &*volume).is_empty(),
        "a writer was stopped on a volume that loses no room"
    );
}

#[test]
fn the_fastest_runaway_is_stopped_not_the_one_that_wrote_most() {
    let (_, old, old_use) = writing(1, 6 * GIB, 150 * MIB);
    let (_, fast, fast_use) = writing(2, GIB, 400 * MIB);
    let members = [
        owner("agent", true, vec![old_use], vec![(1, old)]),
        owner("agent", true, vec![fast_use], vec![(2, fast)]),
    ];
    let volume = losing(2500 * MIB, 550 * MIB);
    let fillers = pass_twice(&members, &*volume);
    assert_eq!(
        fillers.iter().map(|(pid, _)| *pid).collect::<Vec<_>>(),
        vec![2]
    );
}

#[test]
fn a_copy_is_judged_at_first_sight_from_the_free_space_seen_before_it_began() {
    // The command's directory volume is watched from the first pass, before the copy writes
    // anything the sampler can see.
    let (_, copy, copy_use) = writing(1, 3 * GIB, GIB);
    let current = owner("agent", true, vec![command(1, 0, 0)], vec![(1, copy)]);
    let volume = losing(2 * GIB + 256 * MIB, GIB);
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    std::thread::sleep(Duration::from_millis(250));
    {
        // Now the sampler sees the copy between two files.
        let mut observation = current.lock().unwrap();
        observation.commands = vec![copy_use];
        observation.disk_writes.insert(1, between_files());
    }
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert_eq!(
        ledger
            .take_fillers(&current)
            .iter()
            .map(|(pid, _)| *pid)
            .collect::<Vec<_>>(),
        vec![1],
        "a copy first seen with the volume already losing room was not judged until a later pass"
    );
}

#[test]
fn a_runaway_writer_is_stopped_before_the_one_that_wrote_most() {
    // 1 GiB free and losing 220 MiB/s between the passes: under five seconds from full.
    let (_, build, build_use) = writing(1, 6 * GIB, 20 * MIB);
    let (_, copy, copy_use) = writing(2, GIB, 200 * MIB);
    let current = owner(
        "agent",
        true,
        vec![build_use, copy_use],
        vec![(1, build), (2, copy)],
    );
    let fillers = fillers_after_two_passes(GIB + 55 * MIB, 55 * MIB, &current);
    assert_eq!(
        fillers.iter().map(|(pid, _)| *pid).collect::<Vec<_>>(),
        vec![2],
        "the runaway was not the one stopped"
    );
}

#[test]
fn a_steady_writer_with_room_for_its_rate_is_left_alone() {
    // 100 MiB/s with 5 GiB free: about 50 s of room.
    let (_, build, build_use) = writing(1, 6 * GIB, 100 * MIB);
    let current = owner("agent", true, vec![build_use], vec![(1, build)]);
    assert!(
        fillers_after_one_pass(5 * GIB, &current).is_empty(),
        "a steady writer far from full was stopped"
    );
}

#[test]
fn a_command_rate_is_not_attributed_to_a_volume_it_shares_or_one_of_several() {
    // Both hold the same open file, which grows between no two samples.
    let (_, first, first_use) = writing(1, 3 * GIB, GIB);
    let (_, second, second_use) = writing(2, 3 * GIB, GIB);
    let current = owner(
        "agent",
        true,
        vec![first_use, second_use],
        vec![(1, first), (2, second)],
    );
    for outputs in current.lock().unwrap().disk_writes.values_mut() {
        outputs[0].files.clear();
        outputs[0].rate = 0;
        outputs[0].open = [42].into();
    }
    assert!(
        fillers_after_one_pass(2 * GIB, &current).is_empty(),
        "a shared open file gave one command the whole rate"
    );
    // One command with outputs open on two volumes: its rate goes to neither.
    let (_, copy, copy_use) = writing(3, 3 * GIB, GIB);
    let current = owner("agent", true, vec![copy_use], vec![(3, copy)]);
    {
        let mut observation = current.lock().unwrap();
        let outputs = observation.disk_writes.get_mut(&3).unwrap();
        outputs[0].files.clear();
        outputs[0].rate = 0;
        let mut other = between_files().remove(0);
        other.id = 2;
        other.open = [5].into();
        outputs.push(other);
    }
    assert!(
        fillers_after_one_pass(2 * GIB, &current).is_empty(),
        "a command writing to two volumes had its whole rate put on one"
    );
}

#[test]
fn a_later_disk_wait_resumes_when_only_its_volume_recovers() {
    let recovered = Arc::new(AtomicU64::new(128 * MIB));
    let first_free = Arc::new(AtomicU64::new(128 * MIB));
    let first_space = first_free.clone();
    let free = recovered.clone();
    let volume: Box<Volume> = Box::new(move |path| {
        let other = path.starts_with("/other");
        Some(Space {
            id: if other { 2 } else { 1 },
            free: if other {
                free.load(Ordering::SeqCst)
            } else {
                first_space.load(Ordering::SeqCst)
            },
            total: 100 * GIB,
        })
    });
    let held = |arrived| Entry {
        wait: Some(Wait::Held(WaitReason::Disk)),
        ..entry(arrived, scratch(6 * GIB))
    };
    let mut later = held(2);
    later.expected.as_mut().unwrap().volume = Some(ReceivingVolume {
        path: "/other/output".into(),
        id: 2,
    });
    let first = owner("first", true, vec![command(1, 0, 0)], vec![(1, held(1))]);
    let second = owner(
        "second",
        true,
        vec![command(2, 0, 0), command(3, 0, 0)],
        vec![(2, later), (3, held(3))],
    );
    let members = [first.clone(), second.clone()];
    let mut ledger = Ledger::new(None);
    ledger.pass(&members, &first, &room(GIB, false, &*volume));
    assert!(wait(&first, 1).is_some());
    assert!(wait(&second, 2).is_some());
    recovered.store(18 * GIB, Ordering::SeqCst);
    ledger.pass(&members, &first, &room(GIB, false, &*volume));
    assert_eq!(
        wait(&second, 2),
        None,
        "another volume blocked a runnable writer"
    );
    assert_eq!(wait(&first, 1), Some(Wait::Held(WaitReason::Disk)));
    assert_eq!(wait(&second, 3), Some(Wait::Held(WaitReason::Disk)));
    // Skipping an ineligible owner must not consume its next fair turn.
    first_free.store(18 * GIB, Ordering::SeqCst);
    unsettle(&mut ledger);
    ledger.pass(&members, &first, &room(GIB, false, &*volume));
    assert_eq!(wait(&first, 1), None);
    assert!(wait(&second, 3).is_some());
}

#[test]
fn a_known_writer_waits_for_the_volume_its_output_goes_to_not_the_checkout_volume() {
    // The checkout (/scratch) is below its floor; the build wrote its 6 GiB
    // to a roomy volume under /data last time.
    let checkout = Arc::new(AtomicU64::new(128 * MIB));
    let output = Arc::new(AtomicU64::new(40 * GIB));
    let (checkout_space, output_space) = (checkout.clone(), output.clone());
    let volume: Box<Volume> = Box::new(move |path| {
        let data = path.starts_with("/data");
        Some(Space {
            id: if data { 2 } else { 1 },
            free: if data { &output_space } else { &checkout_space }.load(Ordering::SeqCst),
            total: 100 * GIB,
        })
    });
    let build = |arrived, volume: &str| {
        let mut build = entry(arrived, scratch(6 * GIB));
        build.expected.as_mut().unwrap().volume = Some(ReceivingVolume {
            path: volume.into(),
            id: if volume.starts_with("/data") { 2 } else { 1 },
        });
        build
    };
    let current = owner(
        "agent",
        true,
        vec![command(1, 0, 0), command(2, 0, 0)],
        vec![
            (1, build(1, "/data/target/out.o")),
            (2, build(2, "/scratch/out.o")),
        ],
    );
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert_eq!(
        wait(&current, 1),
        None,
        "a build whose output goes to a roomy volume was held for its full checkout volume"
    );
    assert_eq!(
        wait(&current, 2),
        Some(Wait::Held(WaitReason::Disk)),
        "a build whose output goes to the full volume started"
    );
    // The checkout volume recovering releases the one that writes there.
    checkout.store(30 * GIB, Ordering::SeqCst);
    unsettle(&mut ledger);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert_eq!(wait(&current, 2), None);
}

#[test]
fn a_known_writer_whose_output_volume_was_never_seen_is_not_held_for_disk() {
    let free = Arc::new(AtomicU64::new(GIB));
    let volume = volume(&free);
    let mut unseen = entry(1, scratch(6 * GIB));
    unseen.expected.as_mut().unwrap().volume = None;
    let current = owner("agent", true, vec![command(1, 0, 0)], vec![(1, unseen)]);
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert_eq!(wait(&current, 1), None);
}

#[test]
fn a_finished_run_remembers_the_volume_that_received_most_of_its_writes() {
    let output = std::env::temp_dir().join(format!("remembered-output-{}", std::process::id()));
    std::fs::write(&output, b"output").unwrap();
    let id = statvfs(&output).unwrap().id;
    let (_, build, usage) = writing(1, 6 * GIB, 50 * MIB);
    let current = owner("agent", true, vec![usage], vec![(1, build)]);
    {
        let mut observation = current.lock().unwrap();
        let outputs = observation.disk_writes.get_mut(&1).unwrap();
        outputs[0].path = output.clone();
        outputs[0].id = id;
        outputs.push(disk_use::VolumeWrites {
            id: 2,
            path: "/data/target/out.o".into(),
            written: 5 * GIB,
            rate: 50 * MIB,
            files: [9].into(),
            open: [9].into(),
            written_by_inode: Default::default(),
            stream_progress_by_inode: Default::default(),
            position_written_by_inode: Default::default(),
            receiving: true,
        });
    }
    let mut ledger = Ledger::new(None);
    ledger.register(&current, 512 * MIB);
    current.lock().unwrap().commands.clear();
    ledger.register(&current, 512 * MIB);
    let peak = ledger
        .peaks
        .get("key-1")
        .expect("the heavy run was remembered");
    assert_eq!(
        peak.volume,
        Some(ReceivingVolume {
            path: std::fs::canonicalize(output.parent().unwrap()).unwrap(),
            id
        })
    );
    assert_eq!(peak.volume_writes, 6 * GIB);
    std::fs::remove_file(output).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn a_sampled_writer_can_exit_and_rerun_on_its_healthy_output_volume() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};

    let scratch = std::env::temp_dir().join(format!("writer-volume-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    let output = scratch.join("output");
    let peaks = scratch.join("peaks.json");
    let mut launch = Command::new("python3");
    launch
        .args([
            "-I",
            "-c",
            "import os,sys
f=open(sys.argv[1], 'wb')
print('ready',flush=True)
sys.stdin.readline()
f.write(b'x' * 2097152)
f.flush()
os.fsync(f.fileno())
print('written',flush=True)
sys.stdin.readline()",
            output.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    let mut writer = launch.spawn().unwrap();
    let pid = writer.id();
    let mut stdout = BufReader::new(writer.stdout.take().unwrap());
    let mut stdin = writer.stdin.take().unwrap();
    let mut ready = String::new();
    stdout.read_line(&mut ready).unwrap();
    assert_eq!(ready.trim(), "ready");
    let seen = recognise(pid).unwrap();
    let key = seen.key.clone();
    let current = owner(
        "agent",
        true,
        vec![command(pid, 0, 0)],
        vec![(
            pid,
            Entry {
                arrived: 1,
                holdable: true,
                seen: Some(seen),
                ..Entry::default()
            },
        )],
    );
    let mut growth = disk_use::WriteGrowth::default();
    growth.sample(&[pid], 1000);
    writeln!(stdin).unwrap();
    ready.clear();
    stdout.read_line(&mut ready).unwrap();
    assert_eq!(ready.trim(), "written");
    let outputs = growth.sample(&[pid], 2000);
    let written = outputs.iter().map(|output| output.written).sum::<u64>();
    assert!(written >= 2 * MIB);
    current.lock().unwrap().disk_writes.insert(pid, outputs);
    let mut ledger = Ledger::new(Some(peaks.clone()));
    current.lock().unwrap().commands[0].writes = written;
    ledger.register(&current, MIB);
    writeln!(stdin).unwrap();
    assert!(writer.wait().unwrap().success());
    // Build outputs are often removed after the writer exits, too.
    std::fs::remove_file(&output).unwrap();
    current.lock().unwrap().commands.clear();
    ledger.register(&current, MIB);
    let mut ledger = Ledger::new(Some(peaks));
    let peak = ledger
        .peaks
        .get(&key)
        .expect("the sampled writer is remembered across restart");
    let mut rerun = launch.spawn().unwrap();
    let rerun_pid = rerun.id();
    let mut stdout = BufReader::new(rerun.stdout.take().unwrap());
    let mut stdin = rerun.stdin.take().unwrap();
    ready.clear();
    stdout.read_line(&mut ready).unwrap();
    assert_eq!(ready.trim(), "ready");
    let seen = recognise(rerun_pid).unwrap();
    assert_eq!(
        seen.key, key,
        "the exact command reruns in the same directory"
    );
    let mut next = entry(2, peak);
    next.seen = Some(seen);
    let next = owner(
        "rerun",
        true,
        vec![command(rerun_pid, 0, 0)],
        vec![(rerun_pid, next)],
    );
    // The actual filesystem is healthy. Procfs reports zero available space.
    assert!(statvfs(&scratch).unwrap().free > DISK_FLOOR + written);
    let mut room = room(GIB, false, &statvfs);
    room.light = MIB;
    ledger.register(&next, MIB);
    ledger.pass(std::slice::from_ref(&next), &next, &room);
    let held = wait(&next, rerun_pid);
    next.lock()
        .unwrap()
        .admission
        .get_mut(&rerun_pid)
        .unwrap()
        .wait = Some(Wait::Held(WaitReason::Disk));
    unsettle(&mut ledger);
    ledger.pass(std::slice::from_ref(&next), &next, &room);
    let still_held = wait(&next, rerun_pid);
    // Settle the real child even when either regression assertion fails.
    writeln!(stdin).unwrap();
    ready.clear();
    stdout.read_line(&mut ready).unwrap();
    assert_eq!(ready.trim(), "written");
    writeln!(stdin).unwrap();
    assert!(rerun.wait().unwrap().success());
    std::fs::remove_dir_all(scratch).unwrap();
    assert_eq!(
        held, None,
        "the exited writer's procfs descriptor must not hold its rerun"
    );
    assert_eq!(
        still_held, None,
        "a disk wait must also recover on the healthy output volume"
    );
}

#[test]
fn a_remembered_destination_on_a_replaced_volume_is_unknown_for_hold_and_resume() {
    let replaced: Box<Volume> = Box::new(|_| {
        Some(Space {
            id: 2,
            free: GIB,
            total: 100 * GIB,
        })
    });
    let next = owner(
        "agent",
        true,
        vec![command(1, 0, 0)],
        vec![(1, entry(1, scratch(6 * GIB)))],
    );
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&next),
        &next,
        &room(GIB, false, &*replaced),
    );
    assert_eq!(
        wait(&next, 1),
        None,
        "a replacement filesystem cannot justify a hold"
    );
    next.lock().unwrap().admission.get_mut(&1).unwrap().wait = Some(Wait::Held(WaitReason::Disk));
    unsettle(&mut ledger);
    ledger.pass(
        std::slice::from_ref(&next),
        &next,
        &room(GIB, false, &*replaced),
    );
    assert_eq!(
        wait(&next, 1),
        None,
        "a disk wait with an unresolved volume must resume"
    );
}

#[test]
fn unresolved_sampled_destinations_are_not_remembered_as_a_receiving_volume() {
    let output = std::env::temp_dir().join(format!("unresolved-volume-{}", std::process::id()));
    std::fs::write(&output, b"output").unwrap();
    let id = statvfs(&output).unwrap().id;
    let sample = disk_use::VolumeWrites {
        id: id.wrapping_add(1),
        path: output.clone(),
        written: GIB,
        rate: MIB,
        files: Default::default(),
        open: Default::default(),
        written_by_inode: Default::default(),
        stream_progress_by_inode: Default::default(),
        position_written_by_inode: Default::default(),
        receiving: true,
    };
    assert_eq!(
        ReceivingVolume::capture(&sample),
        None,
        "a destination resolved onto a different device is unknown"
    );
    std::fs::remove_file(output).unwrap();
    assert_eq!(
        ReceivingVolume::capture(&sample),
        None,
        "an unresolved descriptor is unknown"
    );
}

#[test]
fn numeric_output_paths_do_not_reuse_another_commands_receiving_volume() {
    // Normalization gives output-1 and output-2 the same memory peak key.
    assert_eq!(normalize("/mnt/output-1"), normalize("/mnt/output-2"));
    let volume: Box<Volume> = Box::new(|path| {
        Some(Space {
            id: if path.starts_with("/mnt/output-1") {
                1
            } else {
                2
            },
            free: if path.starts_with("/mnt/output-1") {
                GIB
            } else {
                40 * GIB
            },
            total: 100 * GIB,
        })
    });
    let mut build = entry(1, scratch(6 * GIB));
    build.expected.as_mut().unwrap().exact = 1;
    build.expected.as_mut().unwrap().volume = Some(ReceivingVolume {
        path: "/mnt/output-1".into(),
        id: 1,
    });
    build.seen.as_mut().unwrap().exact = 2;
    build.seen.as_mut().unwrap().line = "cargo build --target-dir /mnt/output-2".into();
    let current = owner("agent", true, vec![command(1, 0, 0)], vec![(1, build)]);
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert_eq!(
        wait(&current, 1),
        None,
        "a different exact command's output destination is unknown"
    );
}

/// A paused command that only the room to keep growing holds back (the memory
/// room covers what it needs, but everything running grows too fast for it to
/// grow ahead) is ended with that reason, not with memory figures that say it
/// fits.
#[test]
fn a_pause_only_the_room_to_continue_keeps_does_not_name_a_memory_shortage() {
    let volume = volume(&Arc::new(AtomicU64::new(100 * GIB)));
    let launches = BTreeMap::from([(
        "binary".to_string(),
        super::super::launch::Reservation {
            memory: GIB,
            writes: 0,
            volume: 1,
        },
    )]);
    let room = Room {
        margin: GIB,
        growing: 512 * MIB,
        launches: &launches,
        ..room(3 * GIB, false, &volume)
    };
    let mut paused = entry(1, Peak::default());
    paused.admitted = true;
    paused.wait = Some(Wait::Paused(WaitReason::Memory));
    paused.since_ms = crate::session::unix_epoch_ms() - 61_000;
    paused.paused_rate = 600 * MIB;
    let member = owner("a", true, vec![command(1, 600 * MIB, 0)], vec![(1, paused)]);
    let (control, _heard) = std::sync::mpsc::channel();
    member.lock().unwrap().control = Some(control);

    let (_, blocked) =
        blocked_waiting(&[member], 60_000, &room).expect("the pause cannot continue");
    // 512 MiB/s running plus its own 600 MiB/s: 1 GiB margin or the rate, and two seconds ahead.
    let growing = 512 * MIB + 600 * MIB;
    let Blocked::Growth {
        left,
        need,
        growing: reported,
    } = blocked
    else {
        panic!("the memory room covers its need; the growth is what it lacks");
    };
    assert_eq!((left, reported), (3 * GIB, growing));
    assert_eq!(need, growing + 2 * growing);
    let line = super::super::waits::overdue_line(60_000, &blocked, 600 * MIB, Some(64 * GIB));
    assert!(
        line.contains("no room to keep growing") && !line.contains("still needs"),
        "{line}"
    );
}

#[test]
fn a_pause_uses_the_pre_pause_window_and_ignores_stopped_samples() {
    let volume = volume(&Arc::new(AtomicU64::new(100 * GIB)));
    let mut ledger = Ledger::new(None);
    let other = oldest(&mut ledger);
    let current = owner("grower", true, Vec::new(), Vec::new());
    start(&mut ledger, &current, 4_100_002, 700 * MIB);
    let mut window = super::super::growth_window::Window::default();
    for (at, rate) in [4 * MIB, 4 * MIB, 4 * MIB, 1200 * MIB]
        .into_iter()
        .enumerate()
    {
        window.record(at as u64 * 250, rate);
    }
    {
        let mut current = current.lock().unwrap();
        current.commands[0].growth = 1200 * MIB;
        current.commands[0].steady_growth = window.typical().unwrap();
    }
    let members = [other, current.clone()];
    ledger.pass(&members, &current, &room(100 * MIB, true, &volume));
    assert_eq!(
        wait(&current, 4_100_002),
        Some(Wait::Paused(WaitReason::Memory))
    );
    assert_eq!(
        current.lock().unwrap().admission[&4_100_002].paused_rate,
        4 * MIB
    );
    current.lock().unwrap().commands[0].growth = 0;
    ledger.pass(&members, &current, &room(100 * MIB, false, &volume));
    assert_eq!(
        wait(&current, 4_100_002),
        Some(Wait::Paused(WaitReason::Memory))
    );
    assert_eq!(
        current.lock().unwrap().admission[&4_100_002].paused_rate,
        4 * MIB
    );
    unsettle(&mut ledger);
    ledger.pass(&members, &current, &room(2 * GIB, false, &volume));
    assert_eq!(
        wait(&current, 4_100_002),
        None,
        "the startup spike kept a slow grower waiting"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_pause_resumes_when_physical_room_returns_despite_full_rss_accounting() {
    let pool = pool::Pool::new(1536 * MIB, true).with_machine_pressure(Box::new(|| false));
    let command_of = |unit: &str, pid: u32, resident: u64, paused: bool| {
        let mut entry = entry(pid as u64, Peak::default());
        entry.admitted = true;
        entry.expected = None;
        if paused {
            entry.wait = Some(Wait::Paused(WaitReason::Memory));
            entry.paused_rate = 700 * MIB;
            entry.since_ms = crate::session::unix_epoch_ms() - 61_000;
        }
        let member = owner(
            unit,
            true,
            vec![command(pid, resident, 0)],
            vec![(pid, entry)],
        );
        let (control, heard) = std::sync::mpsc::channel();
        {
            let mut member = member.lock().unwrap();
            member.samples = vec![sample(resident)];
            member.control = Some(control);
        }
        pool.join(&member);
        (member, heard)
    };
    let (running, _running_heard) = command_of("a", 1, 800 * MIB, false);
    let (paused, heard) = command_of("b", 2, 700 * MIB, true);
    pool.enforce(&running, None);
    assert_eq!(
        wait(&paused, 2),
        None,
        "RSS accounting stranded a pause after physical memory returned"
    );
    assert!(
        !heard
            .try_iter()
            .any(|command| matches!(command, WatchCommand::MemoryStop { .. })),
        "a healthy machine ended a paused command on RSS accounting alone"
    );
}

#[test]
fn an_old_allocation_rate_cannot_end_a_command_that_just_paused() {
    let pool = pool::Pool::new(1536 * MIB, false);
    let mut running = command(4_100_001, 800 * MIB, 16 * MIB);
    running.measured_growth = 0;
    let paused = command(4_100_002, 700 * MIB, 48 * MIB);
    let entries = [(4_100_001, false), (4_100_002, true)]
        .into_iter()
        .map(|(pid, paused)| {
            let mut entry = entry(pid as u64, Peak::default());
            entry.admitted = true;
            entry.expected = None;
            if paused {
                entry.wait_for(Wait::Paused(WaitReason::Memory));
                entry.paused_rate = 48 * MIB;
            }
            (pid, entry)
        })
        .collect();
    let member = owner("a", true, vec![running, paused], entries);
    let (control, heard) = std::sync::mpsc::channel();
    {
        let mut observation = member.lock().unwrap();
        observation.samples = vec![sample(1500 * MIB)];
        observation.control = Some(control);
    }
    pool.join(&member);
    pool.enforce(&member, None);
    assert!(matches!(wait(&member, 4_100_002), Some(Wait::Paused(_))));
    assert!(
        !heard
            .try_iter()
            .any(|command| matches!(command, WatchCommand::MemoryStop { .. })),
        "a decaying rate was counted as continued allocation after the pause"
    );
}

#[test]
fn resset_healthy_host_never_refuses_predicted_memory_and_holds_only_what_does_not_fit() {
    let volume = volume(&Arc::new(AtomicU64::new(100 * GIB)));
    let current = owner(
        "agent",
        true,
        vec![command(1, GIB, 0), command(2, 0, 0), command(3, 0, 0)],
        vec![
            (
                1,
                entry(
                    1,
                    Peak {
                        memory: GIB,
                        ..Peak::default()
                    },
                ),
            ),
            (
                2,
                entry(
                    2,
                    Peak {
                        memory: 8 * GIB,
                        ..Peak::default()
                    },
                ),
            ),
            (
                3,
                entry(
                    3,
                    Peak {
                        memory: 80 * GIB,
                        ..Peak::default()
                    },
                ),
            ),
        ],
    );
    let mut ledger = Ledger::new(None);
    let mut healthy = room(GIB, false, &*volume);
    healthy.pressured = false;
    ledger.pass(std::slice::from_ref(&current), &current, &healthy);
    // A prediction never stops work that runs, and never ends a command on a
    // healthy machine; one that does not fit the room left waits before it
    // starts (row 541).
    assert_eq!(
        wait(&current, 1),
        None,
        "predictions must not stop healthy work"
    );
    assert_eq!(
        wait(&current, 2),
        Some(Wait::Held(WaitReason::Memory)),
        "a peak above the room left waits before it starts"
    );
    assert!(
        ledger.take_refused(&current).is_empty(),
        "predictions must not kill healthy work"
    );
}

#[test]
fn resset_disk_with_gibibytes_free_does_not_hold_a_predicted_writer() {
    let volume = volume(&Arc::new(AtomicU64::new(4 * GIB)));
    let current = owner(
        "agent",
        true,
        vec![command(1, 0, 0)],
        vec![(1, entry(1, scratch(8 * GIB)))],
    );
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert_eq!(wait(&current, 1), None);
}

#[test]
fn resset_memory_off_releases_all_waits_and_never_refuses_or_pauses() {
    let volume = volume(&Arc::new(AtomicU64::new(100 * GIB)));
    let mut held = entry(
        1,
        Peak {
            memory: 80 * GIB,
            ..Peak::default()
        },
    );
    held.wait = Some(Wait::Held(WaitReason::Memory));
    let mut paused = entry(2, Peak::default());
    paused.wait = Some(Wait::Paused(WaitReason::Memory));
    let current = owner(
        "agent",
        true,
        vec![
            command(1, GIB, 0),
            command(2, GIB, 128 * MIB),
            command(3, GIB, 128 * MIB),
        ],
        vec![
            (1, held),
            (2, paused),
            (
                3,
                entry(
                    3,
                    Peak {
                        memory: 80 * GIB,
                        ..Peak::default()
                    },
                ),
            ),
        ],
    );
    let mut room = room(0, true, &*volume);
    room.memory_protection = false;
    let mut ledger = Ledger::new(None);
    for _ in 0..3 {
        ledger.pass(std::slice::from_ref(&current), &current, &room);
    }
    for pid in 1..=3 {
        assert_eq!(wait(&current, pid), None);
    }
    assert!(ledger.take_refused(&current).is_empty());
}

#[test]
fn resset_disk_off_releases_waits_and_never_stops_a_filler() {
    let volume = volume(&Arc::new(AtomicU64::new(1)));
    let (_, mut build, usage) = writing(1, 6 * GIB, 50 * MIB);
    build.wait = Some(Wait::Held(WaitReason::Disk));
    let current = owner("agent", true, vec![usage], vec![(1, build)]);
    let mut room = room(GIB, false, &*volume);
    room.disk_protection = false;
    let mut ledger = Ledger::new(None);
    for _ in 0..3 {
        ledger.pass(std::slice::from_ref(&current), &current, &room);
    }
    assert_eq!(wait(&current, 1), None);
    assert!(ledger.take_fillers(&current).is_empty());
}

/// D-GOOD3: replays a recorded hour of a machine's real write rates (one JSON
/// line per second: `free`, `total` and bytes/s per process group) through the
/// stop decision. Each group is one agent command writing all it writes to the
/// recorded volume, the harshest attribution the samples allow. A stop is a
/// false stop: nothing filled that volume. Run with
/// `DH_REPLAY=<file> cargo test --lib replay_recorded -- --ignored --nocapture`.
#[test]
#[ignore = "needs a recorded rates file in DH_REPLAY"]
fn replay_recorded_write_rates_stops_nothing() {
    let path = std::env::var("DH_REPLAY").expect("DH_REPLAY names the recorded rates");
    let text = std::fs::read_to_string(path).unwrap();
    let space = Arc::new(Mutex::new((0u64, 1u64)));
    let volume: Box<Volume> = {
        let space = space.clone();
        Box::new(move |_| {
            let (free, total) = *space.lock().unwrap();
            Some(Space { id: 1, free, total })
        })
    };
    let mut ledger = Ledger::new(None);
    let mut pids = BTreeMap::<String, u32>::new();
    let (mut seconds, mut stops, mut busiest, mut tightest) = (0u64, Vec::new(), 0u64, u64::MAX);
    let mut written = BTreeMap::<String, u64>::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let sample: serde_json::Value = serde_json::from_str(line).unwrap();
        let free = sample["free"].as_u64().unwrap();
        *space.lock().unwrap() = (free, sample["total"].as_u64().unwrap());
        tightest = tightest.min(free);
        let groups = sample["groups"].as_object().unwrap();
        let mut members = Vec::new();
        let mut all = 0;
        for (group, rate) in groups {
            let rate = rate.as_u64().unwrap();
            all += rate;
            let next = pids.len() as u32 + 1;
            let pid = *pids.entry(group.clone()).or_insert(next);
            let total = written.entry(group.clone()).or_default();
            *total += rate;
            let (_, entry, usage) = writing(pid, *total, rate);
            let member = owner(group, true, vec![usage], vec![(pid, entry)]);
            member
                .lock()
                .unwrap()
                .disk_writes
                .insert(pid, between_files());
            members.push(member);
        }
        busiest = busiest.max(all);
        for member in &members {
            ledger.pass(&members, member, &room(GIB, false, &*volume));
            for (pid, filling) in ledger.take_fillers(member) {
                stops.push((seconds, pid, filling.rate, filling.free));
            }
        }
        seconds += 1;
    }
    println!(
        "replayed {seconds} s: busiest second {} MB/s on the volume, least free {} GB; a stop needs less than {} GB free at that rate",
        busiest / 1_000_000,
        tightest / 1_000_000_000,
        busiest.saturating_mul(FILL_HORIZON_SECONDS) / 1_000_000_000
    );
    assert!(seconds >= 60, "too short a recording: {seconds} s");
    assert!(
        stops.is_empty(),
        "false stops (second, pid, rate, free): {stops:?}"
    );
}

/// A healthy machine: MemAvailable is above the margin, so no emergency.
fn healthy<'a>(memory: u64, volume: &'a Volume) -> Room<'a> {
    let mut room = room(memory, false, volume);
    room.pressured = false;
    room
}

/// A heavy command already running: it is the oldest and holds `resident`.
fn running(arrived: u64, resident: u64) -> Entry {
    let mut running = entry(arrived, Peak::default());
    running.admitted = true;
    running.resident = resident;
    running
}

fn heavy(memory: u64) -> Peak {
    Peak {
        memory,
        ..Peak::default()
    }
}

fn pass_after_settle(ledger: &mut Ledger, current: &Arc<Mutex<Observation>>, room: &Room) {
    unsettle(ledger);
    ledger.pass(std::slice::from_ref(current), current, room);
}

#[test]
fn a_known_peak_that_does_not_fit_waits_before_it_starts_on_a_healthy_machine() {
    let volume = volume(&Arc::new(AtomicU64::new(100 * GIB)));
    let current = owner(
        "agent",
        true,
        vec![command(1, 3 * GIB, 0), command(2, 0, 0)],
        vec![(1, running(1, 3 * GIB)), (2, entry(2, heavy(45 * GIB)))],
    );
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &healthy(20 * GIB, &*volume),
    );
    assert_eq!(wait(&current, 1), None, "running work is never stopped");
    assert_eq!(
        wait(&current, 2),
        Some(Wait::Held(WaitReason::Memory)),
        "a 45 GiB peak did not fit 20 GiB of room"
    );
    // The room does not come: it stays held, however many passes.
    for _ in 0..5 {
        pass_after_settle(&mut ledger, &current, &healthy(20 * GIB, &*volume));
    }
    assert_eq!(wait(&current, 2), Some(Wait::Held(WaitReason::Memory)));
    // The room comes: it starts, and keeps running.
    pass_after_settle(&mut ledger, &current, &healthy(60 * GIB, &*volume));
    assert_eq!(wait(&current, 2), None);
    pass_after_settle(&mut ledger, &current, &healthy(20 * GIB, &*volume));
    assert_eq!(
        wait(&current, 2),
        None,
        "a started command is not held again"
    );
}

#[test]
fn a_known_peak_that_fits_starts_on_a_healthy_machine() {
    let volume = volume(&Arc::new(AtomicU64::new(100 * GIB)));
    let current = owner(
        "agent",
        true,
        vec![command(1, 3 * GIB, 0), command(2, 0, 0)],
        vec![(1, running(1, 3 * GIB)), (2, entry(2, heavy(45 * GIB)))],
    );
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &healthy(60 * GIB, &*volume),
    );
    assert_eq!(wait(&current, 2), None);
}

#[test]
fn held_commands_start_in_turn_as_the_room_frees_and_a_light_one_never_waits() {
    let volume = volume(&Arc::new(AtomicU64::new(100 * GIB)));
    let current = owner(
        "agent",
        true,
        vec![
            command(1, 3 * GIB, 0),
            command(2, 0, 0),
            command(3, 0, 0),
            command(4, 0, 0),
            command(5, 0, 0),
        ],
        vec![
            (1, running(1, 3 * GIB)),
            (2, entry(2, heavy(8 * GIB))),
            (3, entry(3, heavy(8 * GIB))),
            (4, entry(4, heavy(8 * GIB))),
            // The fifth ran light last time: it never waits.
            (5, entry(5, heavy(100 * MIB))),
        ],
    );
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &healthy(9 * GIB, &*volume),
    );
    assert_eq!(wait(&current, 2), None, "the first of three fits");
    assert_eq!(wait(&current, 3), Some(Wait::Held(WaitReason::Memory)));
    assert_eq!(wait(&current, 4), Some(Wait::Held(WaitReason::Memory)));
    assert_eq!(wait(&current, 5), None, "a light command never waits");
    pass_after_settle(&mut ledger, &current, &healthy(17 * GIB, &*volume));
    assert_eq!(wait(&current, 3), None, "the next in line starts first");
    assert_eq!(wait(&current, 4), Some(Wait::Held(WaitReason::Memory)));
    pass_after_settle(&mut ledger, &current, &healthy(25 * GIB, &*volume));
    assert_eq!(wait(&current, 4), None);
}

#[test]
fn memory_protection_off_starts_a_held_command_on_a_healthy_machine() {
    let volume = volume(&Arc::new(AtomicU64::new(100 * GIB)));
    let current = owner(
        "agent",
        true,
        vec![command(1, 3 * GIB, 0), command(2, 0, 0)],
        vec![(1, running(1, 3 * GIB)), (2, entry(2, heavy(45 * GIB)))],
    );
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &healthy(20 * GIB, &*volume),
    );
    assert!(wait(&current, 2).is_some());
    let mut off = healthy(20 * GIB, &*volume);
    off.memory_protection = false;
    ledger.pass(std::slice::from_ref(&current), &current, &off);
    assert_eq!(wait(&current, 2), None);
}

#[test]
fn every_hold_start_and_release_is_logged_with_its_reason() {
    let capture = crate::logging::capture::start();
    let volume = volume(&Arc::new(AtomicU64::new(100 * GIB)));
    let mut heldline = entry(2, heavy(45 * GIB));
    heldline.seen.as_mut().unwrap().line = "frame-analysis-541 --all".into();
    let current = owner(
        "agent",
        true,
        vec![command(1, 3 * GIB, 0), command(2, 0, 0)],
        vec![(1, running(1, 3 * GIB)), (2, heldline)],
    );
    let mut ledger = Ledger::new(None);
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &healthy(20 * GIB, &*volume),
    );
    pass_after_settle(&mut ledger, &current, &healthy(60 * GIB, &*volume));
    let lines = capture
        .records()
        .into_iter()
        .filter(|line| line.contains("frame-analysis-541"))
        .collect::<Vec<_>>();
    assert!(
        lines.iter().any(
            |line| line.starts_with("process_resources.admission admission held")
                && line.contains("its last run peaked above the room left")
                && line.contains("\"need_bytes\"")
                && line.contains("\"free_bytes\"")
        ),
        "no held line: {lines:?}"
    );
    assert!(
        lines.iter().any(
            |line| line.starts_with("process_resources.admission admission started")
                && line.contains("next in line")
        ),
        "no started line: {lines:?}"
    );
}

/// Row 541, A6: a typed command's peak is kept when its run ends at the
/// shell's prompt, and the next run of it is held when the pool cannot fit it.
#[cfg(target_os = "linux")]
#[test]
fn a_shells_command_that_ends_leaves_its_peak_and_its_next_run_waits() {
    let capture = crate::logging::capture::start();
    let mut ledger = Ledger::new(None);
    let other = oldest(&mut ledger);
    let terminal = owner("terminal", true, Vec::new(), Vec::new());
    let shell = 4_100_500u32;
    let at = |effective: u32, resident: u64| {
        let mut command = command(shell, resident, 0);
        command.effective = effective;
        command
    };
    let show = |commands: Vec<pool::CommandUse>| terminal.lock().unwrap().commands = commands;
    // The sampler registers every tick: a command line unreadable for a
    // moment (a process mid-exec) is read on the next one.
    let register = |ledger: &mut Ledger| {
        for _ in 0..200 {
            ledger.register(&terminal, 512 * MIB);
            if terminal
                .lock()
                .unwrap()
                .admission
                .get(&shell)
                .is_some_and(|entry| {
                    entry
                        .seen
                        .as_ref()
                        .is_some_and(|seen| seen.line.starts_with("sleep"))
                })
            {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the command line was never read");
    };
    // The child has exec'd the program once its command line names it.
    let started = |child: &std::process::Child| {
        for _ in 0..500 {
            let line = std::fs::read(format!("/proc/{}/cmdline", child.id())).unwrap_or_default();
            if line.starts_with(b"sleep") {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("sleep did not start");
    };
    let mut first = std::process::Command::new("sleep")
        .arg("5410")
        .spawn()
        .unwrap();
    started(&first);
    show(vec![at(first.id(), 3 * GIB)]);
    register(&mut ledger);
    let volume = volume(&Arc::new(AtomicU64::new(100 * GIB)));
    ledger.pass(
        &[other.clone(), terminal.clone()],
        &terminal,
        &healthy(40 * GIB, &*volume),
    );
    assert_eq!(wait(&terminal, shell), None, "the first run fits");
    first.kill().unwrap();
    first.wait().unwrap();
    // The shell is back at its prompt.
    show(vec![at(shell, 10 * MIB)]);
    ledger.register(&terminal, 512 * MIB);
    let key = seen_argv(
        0,
        &["sleep".to_string(), "5410".to_string()],
        std::env::current_dir().ok(),
    )
    .key;
    assert_eq!(
        ledger.peaks.get(&key).map(|peak| peak.memory),
        Some(3 * GIB),
        "the ended run's peak was not kept"
    );
    // The same command is typed again while the pool has 1 GiB of room.
    let mut second = std::process::Command::new("sleep")
        .arg("5410")
        .spawn()
        .unwrap();
    started(&second);
    show(vec![at(second.id(), 4 * MIB)]);
    register(&mut ledger);
    ledger.pass(
        &[other.clone(), terminal.clone()],
        &terminal,
        &healthy(GIB, &*volume),
    );
    assert_eq!(
        wait(&terminal, shell),
        Some(Wait::Held(WaitReason::Memory)),
        "the next run of a command that peaked at 3 GiB did not wait"
    );
    second.kill().unwrap();
    second.wait().unwrap();
    assert!(
        capture
            .records()
            .iter()
            .any(|line| line.contains("admission remembered") && line.contains("sleep 5410")),
        "the kept peak is not logged"
    );
}

/// Row 541, A6 (terminal): a job whose own peak is unknown holds the pool; a
/// shell command that peaked heavy before waits for it, though the job has no
/// admission entry of its own.
#[test]
fn a_command_that_peaked_heavy_waits_while_a_job_of_unknown_peak_holds_the_pool() {
    let volume = volume(&Arc::new(AtomicU64::new(100 * GIB)));
    let job = owner(
        "job-1",
        true,
        vec![{
            let mut job = command(7, 9 * GIB, 0);
            job.root = true;
            job
        }],
        Vec::new(),
    );
    let shell = owner(
        "terminal",
        true,
        vec![command(8, 4 * MIB, 0)],
        vec![(8, entry(8, heavy(6 * GIB)))],
    );
    let launches = BTreeMap::from([(
        "job-1".to_string(),
        super::super::launch::Reservation {
            memory: 16 * MIB,
            writes: 0,
            volume: 0,
        },
    )]);
    let mut room = healthy(5 * GIB, &*volume);
    room.launches = &launches;
    let mut ledger = Ledger::new(None);
    ledger.pass(&[job.clone(), shell.clone()], &shell, &room);
    assert_eq!(
        wait(&shell, 8),
        Some(Wait::Held(WaitReason::Memory)),
        "a 6 GiB peak did not wait for the job that holds the pool"
    );
    // The job ends: nothing heavy runs and the command starts.
    job.lock().unwrap().commands.clear();
    unsettle(&mut ledger);
    let mut room = healthy(5 * GIB, &*volume);
    room.launches = &launches;
    ledger.pass(&[job.clone(), shell.clone()], &shell, &room);
    assert_eq!(wait(&shell, 8), None);
}

#[cfg(target_os = "linux")]
fn r7_sample_streams(
    growth: &mut disk_use::WriteGrowth,
    at: u64,
    inodes: &[u64],
    scale: u64,
) -> Vec<disk_use::VolumeWrites> {
    growth
        .sample(&[std::process::id()], at)
        .into_iter()
        .find_map(|mut output| {
            if !output.open.iter().any(|inode| inodes.contains(inode)) {
                return None;
            }
            output.open.retain(|inode| inodes.contains(inode));
            output.files.retain(|inode| inodes.contains(inode));
            output
                .written_by_inode
                .retain(|inode, _| inodes.contains(inode));
            output
                .position_written_by_inode
                .retain(|inode, _| inodes.contains(inode));
            output
                .stream_progress_by_inode
                .retain(|inode, _| inodes.contains(inode));
            for upper in output.stream_progress_by_inode.values_mut() {
                *upper *= scale;
            }
            for written in output.written_by_inode.values_mut() {
                *written *= scale;
            }
            for written in output.position_written_by_inode.values_mut() {
                *written *= scale;
            }
            // Sample real private descriptors; the ledger's two volumes and
            // byte scale are synthetic. Never replace this test process's stdio.
            output.id = 2;
            output.path = "/log/out".into();
            output.written = output.written_by_inode.values().sum();
            output.rate *= scale;
            output.receiving = false;
            Some(vec![output])
        })
        .unwrap()
}

#[cfg(target_os = "linux")]
enum R7StatusOutput {
    Append,
    SparseAppend,
    Seek,
    ReadWrite,
}

#[cfg(target_os = "linux")]
fn r7_copy_with_status_output(mode: R7StatusOutput) {
    use std::io::{Seek, SeekFrom, Write};
    use std::os::unix::fs::MetadataExt;
    let dir = crate::test_support::TestTempDir::new("stream-status-evidence");
    let path = dir.join("status");
    {
        let mut initial = std::fs::File::create(&path).unwrap();
        initial.write_all(&vec![0; 2 * MIB as usize]).unwrap();
        initial.sync_all().unwrap();
    }
    let mut options = std::fs::OpenOptions::new();
    match mode {
        R7StatusOutput::Append | R7StatusOutput::SparseAppend => {
            options.append(true);
        }
        R7StatusOutput::Seek => {
            options.write(true);
        }
        R7StatusOutput::ReadWrite => {
            options.read(true).write(true);
        }
    }
    let mut status = options.open(&path).unwrap();
    assert_eq!(status.stream_position().unwrap(), 0);
    let inode = status.metadata().unwrap().ino();
    let mut growth = disk_use::WriteGrowth::default();
    let (entry, mut command, _) = stream_writer(1, 2, 350 * MIB);
    command.writes = 0;
    let current = owner("agent", true, vec![command], vec![(1, entry)]);
    let free = Arc::new(AtomicU64::new(10 * GIB));
    let volume = r6_volumes(&free);
    let mut ledger = Ledger::new(None);
    let mut written = 0;
    let mut scratch = ScratchEvidence::new();
    for step in 0..=8 {
        let at = 1000 + step * 250;
        if step > 0 {
            let bytes = match mode {
                R7StatusOutput::Append => {
                    status.write_all(&[7; 4096]).unwrap();
                    4096
                }
                R7StatusOutput::SparseAppend => {
                    if step == 1 {
                        status
                            .set_len(status.metadata().unwrap().len() + 2 * MIB)
                            .unwrap();
                    }
                    status.write_all(&[7; 4096]).unwrap();
                    4096
                }
                R7StatusOutput::Seek if step == 1 => {
                    status.seek(SeekFrom::Start(MIB)).unwrap();
                    status.write_all(&[7]).unwrap();
                    1
                }
                R7StatusOutput::ReadWrite if step % 2 == 0 => {
                    status.write_all(&[7]).unwrap();
                    1
                }
                _ => 0,
            };
            status.sync_all().unwrap();
            written += 75 * MIB + bytes * 1000;
        }
        let mut output = r7_sample_streams(&mut growth, at, &[inode], 1000);
        output.push(scratch.sample(at, if step > 0 { 4096 } else { 0 }, 19200));
        {
            let mut observation = current.lock().unwrap();
            observation.samples = vec![write_sample(1, at)];
            observation.commands[0].writes = written;
            observation.disk_writes.insert(1, output);
        }
        if step == 8 {
            free.store(GIB, Ordering::SeqCst);
        }
        ledger.pass(
            std::slice::from_ref(&current),
            &current,
            &room(GIB, false, &*volume),
        );
        let chosen = ledger
            .take_fillers(&current)
            .into_iter()
            .map(|(pid, _)| pid)
            .collect::<Vec<_>>();
        if step == 8 {
            assert_eq!(
                chosen,
                vec![1],
                "status output erased the sustained scratch filler"
            );
        } else {
            assert!(chosen.is_empty(), "a roomy volume stopped the copy");
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn r7_existing_append_prefix_does_not_erase_the_scratch_filler() {
    r7_copy_with_status_output(R7StatusOutput::Append);
}

#[cfg(target_os = "linux")]
#[test]
fn r7_seek_and_a_small_write_do_not_erase_the_scratch_filler() {
    r7_copy_with_status_output(R7StatusOutput::Seek);
}

#[cfg(target_os = "linux")]
#[test]
fn r7_periodic_read_write_stderr_preserves_valid_filler_intervals() {
    r7_copy_with_status_output(R7StatusOutput::ReadWrite);
}

#[cfg(target_os = "linux")]
fn r7_shared_stream_inode(duplicate: bool) {
    use std::io::{Seek, Write};
    use std::os::unix::fs::MetadataExt;
    let dir = crate::test_support::TestTempDir::new("stream-open-descriptions");
    let path = dir.join("log");
    let mut stdout = std::fs::File::create(&path).unwrap();
    stdout.write_all(&vec![0; 4 * MIB as usize]).unwrap();
    stdout.sync_all().unwrap();
    stdout.rewind().unwrap();
    let inode = stdout.metadata().unwrap().ino();
    let blocks = stdout.metadata().unwrap().blocks();
    let mut stderr = if duplicate {
        stdout.try_clone().unwrap()
    } else {
        std::fs::OpenOptions::new().write(true).open(&path).unwrap()
    };
    let mut growth = disk_use::WriteGrowth::default();
    let first = r7_sample_streams(&mut growth, 1000, &[inode], 500);
    let (entry, mut command, _) = stream_writer(1, 2, 501 * MIB);
    command.writes = 0;
    let current = owner("agent", true, vec![command], vec![(1, entry)]);
    let free = Arc::new(AtomicU64::new(10 * GIB));
    let volume = r6_volumes(&free);
    let mut ledger = Ledger::new(None);
    {
        let mut observation = current.lock().unwrap();
        observation.samples = vec![write_sample(1, 1000)];
        observation.disk_writes.insert(1, first);
    }
    ledger.pass(
        std::slice::from_ref(&current),
        &current,
        &room(GIB, false, &*volume),
    );
    assert!(ledger.take_fillers(&current).is_empty());
    stdout.write_all(&[1; 4096]).unwrap();
    stderr.write_all(&vec![2; 2 * MIB as usize]).unwrap();
    stdout.sync_all().unwrap();
    stderr.sync_all().unwrap();
    assert_eq!(
        stdout.metadata().unwrap().blocks(),
        blocks,
        "both streams overwrite existing blocks"
    );
    let written = (2 * MIB + 4096) * 500;
    for at in [2000, 3000] {
        let output = r7_sample_streams(&mut growth, at, &[inode], 500);
        let uncertain = !output[0].position_written_by_inode.contains_key(&inode);
        if at == 2000 {
            assert!(uncertain, "moving aliases remain ambiguous");
        }
        if at == 3000 {
            assert_eq!(output[0].position_written_by_inode[&inode], 0);
        }
        {
            let mut observation = current.lock().unwrap();
            observation.samples = vec![write_sample(1, at)];
            observation.commands[0].writes = written;
            observation.disk_writes.insert(1, output);
            if at == 3000 {
                let (filler, usage, scratch) = stream_writer(2, 1, 300 * MIB);
                observation.samples.push(write_sample(2, at));
                observation.commands.push(usage);
                observation.admission.insert(2, filler);
                observation.disk_writes.insert(2, vec![scratch]);
            }
        }
        std::thread::sleep(Duration::from_millis(250));
        if at == 3000 {
            free.store(GIB, Ordering::SeqCst);
        }
        ledger.pass(
            std::slice::from_ref(&current),
            &current,
            &room(GIB, false, &*volume),
        );
        let chosen = ledger
            .take_fillers(&current)
            .into_iter()
            .map(|(pid, _)| pid)
            .collect::<Vec<_>>();
        if at == 3000 {
            assert_eq!(
                chosen,
                vec![2],
                "an incomplete stream inode charged the healthy logger to scratch"
            );
            assert!(
                !uncertain,
                "stable idle aliases must provide measurable zero progress"
            );
        } else {
            assert!(chosen.is_empty());
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn r7_independent_stream_descriptions_on_one_inode_never_stop_the_logger() {
    r7_shared_stream_inode(false);
}

#[cfg(target_os = "linux")]
#[test]
fn r7_duplicated_stream_descriptors_are_not_independent_write_evidence() {
    r7_shared_stream_inode(true);
}

#[cfg(target_os = "linux")]
fn r8_idle_stdio_aliases_leave_the_scratch_filler_visible(non_stdio: bool) {
    use crate::runtime::process_resources::pressure_tests::{
        domain as process_domain, pool as process_pool, Workload, DIE_WITH_PARENT,
    };
    let alias = if non_stdio {
        "fd=fcntl.fcntl(1,fcntl.F_DUPFD_CLOEXEC,3)"
    } else {
        "os.dup2(1,2); fd=2"
    };
    let script = format!(
        r#"{DIE_WITH_PARENT}import os,fcntl,time
{alias}
with open(os.path.join(sys.argv[1],"ready.tmp"),"w") as f: f.write(str(fd))
os.rename(os.path.join(sys.argv[1],"ready.tmp"),os.path.join(sys.argv[1],"ready"))
end=time.monotonic()+10
while not os.path.exists(os.path.join(sys.argv[1],"done")):
 assert time.monotonic()<end; time.sleep(0.01)
"#
    );
    let pool = process_pool(4096);
    let workload = Workload::run(
        process_domain(&pool, "stdio-alias", false),
        &[(
            "job",
            format!("python3 -c '{script}' \"$0\" > \"$0/status\""),
        )],
    );
    let ready = workload.dir.join("ready");
    let ready_by = std::time::Instant::now() + Duration::from_secs(5);
    while !ready.exists() {
        assert!(
            std::time::Instant::now() < ready_by,
            "stdio alias setup did not finish"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let fd: u32 = std::fs::read_to_string(&ready).unwrap().parse().unwrap();
    assert!(if non_stdio { fd >= 3 } else { fd == 2 });
    let mut growth = disk_use::WriteGrowth::default();
    let (entry, mut usage, _) = stream_writer(1, 2, 300 * MIB);
    usage.writes = 0;
    let current = owner("agent", true, vec![usage], vec![(1, entry)]);
    let free = Arc::new(AtomicU64::new(10 * GIB));
    let volume = r6_volumes(&free);
    let mut ledger = Ledger::new(None);
    let mut received = false;
    let mut scratch = ScratchEvidence::new();
    for (at, written) in [(1000, 0), (2000, 300 * MIB), (3000, 600 * MIB)] {
        let mut outputs = growth.sample(&[workload.pid("job") as u32], at);
        assert!(
            !outputs.is_empty(),
            "actual redirected standard streams were not sampled"
        );
        received |= outputs.iter().any(|output| output.receiving);
        for output in &mut outputs {
            // Preserve the real sampler's receiving flag and descriptor data.
            // Only volume identity/path and command traffic are synthetic.
            output.id = 2;
            output.path = "/log/status".into();
        }
        outputs.push(scratch.sample(at, if at > 1000 { 4096 } else { 0 }, 76800));
        {
            let mut observation = current.lock().unwrap();
            observation.samples = vec![write_sample(1, at)];
            observation.commands[0].writes = written;
            observation.disk_writes.insert(1, outputs);
        }
        if at == 3000 {
            free.store(GIB, Ordering::SeqCst);
        }
        ledger.pass(
            std::slice::from_ref(&current),
            &current,
            &room(GIB, false, &*volume),
        );
        let chosen = ledger
            .take_fillers(&current)
            .into_iter()
            .map(|(pid, _)| pid)
            .collect::<Vec<_>>();
        if at == 3000 {
            assert_eq!(
                chosen,
                vec![1],
                "idle redirected aliases hid the scratch filler"
            );
            assert!(
                !received,
                "a standard-stream alias became a receiving destination"
            );
        } else {
            assert!(chosen.is_empty());
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    std::fs::write(workload.dir.join("done"), "").unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn r8_idle_shared_stdout_stderr_keeps_the_scratch_filler_visible() {
    r8_idle_stdio_aliases_leave_the_scratch_filler_visible(false);
}

#[cfg(target_os = "linux")]
#[test]
fn r8_non_stdio_alias_does_not_place_the_generator_on_the_log_volume() {
    r8_idle_stdio_aliases_leave_the_scratch_filler_visible(true);
}

#[test]
fn r8_late_allocation_after_an_unknown_interval_preserves_confirmed_filler_bytes() {
    let (entry, mut usage, mut log) = stream_writer(1, 2, 600 * MIB);
    usage.writes = 0;
    log.open = [11].into();
    log.files.clear();
    log.written = 0;
    log.rate = 0;
    log.written_by_inode = [(11, 0)].into();
    log.position_written_by_inode = [(11, 0)].into();
    let current = owner("agent", true, vec![usage], vec![(1, entry)]);
    current.lock().unwrap().disk_writes.insert(1, vec![log]);
    let free = Arc::new(AtomicU64::new(10 * GIB));
    let volume = r6_volumes(&free);
    let mut ledger = Ledger::new(None);
    for (at, written, allocated, known) in [
        (1000, 0, 0, true),
        (2000, 550 * MIB, 0, true),
        (2500, 1050 * MIB, 0, false),
        (3000, 1200 * MIB, 500 * MIB, true),
    ] {
        {
            let mut observation = current.lock().unwrap();
            observation.samples = vec![write_sample(1, at)];
            observation.commands[0].writes = written;
            let output = &mut observation.disk_writes.get_mut(&1).unwrap()[0];
            output.written = allocated;
            output.written_by_inode = [(11, allocated)].into();
            output.position_written_by_inode = if known {
                [(11, 0)].into()
            } else {
                Default::default()
            };
            if allocated > 0 {
                output.files = [11].into();
                output.rate = 1000 * MIB;
            }
        }
        if at == 3000 {
            free.store(GIB, Ordering::SeqCst);
        }
        observed_scratch(
            &current,
            written.min(700 * MIB),
            if at == 3000 { 350 * MIB } else { 0 },
        );
        ledger.pass(
            std::slice::from_ref(&current),
            &current,
            &room(GIB, false, &*volume),
        );
        let fillers = ledger.take_fillers(&current);
        let chosen = fillers.iter().map(|(pid, _)| *pid).collect::<Vec<_>>();
        if at == 3000 {
            assert_eq!(
                chosen,
                vec![1],
                "late allocation erased confirmed scratch writes"
            );
            assert_eq!(
                fillers[0].1.rate,
                350 * MIB,
                "all 550+150 MiB of confirmed filler bytes must remain in the two-second window"
            );
        } else {
            assert!(chosen.is_empty());
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn r8_sparse_extension_then_append_does_not_erase_the_scratch_filler() {
    r7_copy_with_status_output(R7StatusOutput::SparseAppend);
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum R9Output {
    SubBlockAppend,
    ActiveAliases,
    Reassigned,
    PriorFiller,
    PositionalSingle,
    PositionalAliases,
    MixedAppendAliases,
    MixedAppendIndependent,
}

#[cfg(target_os = "linux")]
struct ScratchEvidence {
    _directory: crate::test_support::TestTempDir,
    file: std::fs::File,
    inode: u64,
    growth: disk_use::WriteGrowth,
    start: u64,
}

#[cfg(target_os = "linux")]
impl ScratchEvidence {
    fn new() -> Self {
        use std::os::unix::fs::MetadataExt;
        let directory = crate::test_support::TestTempDir::new("attributed-scratch");
        let file = std::fs::File::create(directory.join("output")).unwrap();
        let inode = file.metadata().unwrap().ino();
        Self {
            _directory: directory,
            file,
            inode,
            growth: Default::default(),
            start: 1000,
        }
    }

    fn sample(&mut self, at: u64, added: usize, scale: u64) -> disk_use::VolumeWrites {
        use std::io::Write;
        if added > 0 {
            self.file.write_all(&vec![1; added]).unwrap();
            self.file.sync_all().unwrap();
        }
        let mut output = self
            .growth
            .sample(&[std::process::id()], at)
            .into_iter()
            .find(|output| output.open.contains(&self.inode))
            .expect("scratch FD observed");
        assert!(
            output.receiving,
            "scratch evidence must be a real receiving file"
        );
        let allocated = output.written_by_inode[&self.inode];
        let length = self.file.metadata().unwrap().len();
        let written = allocated.min(length).saturating_mul(scale);
        // As in the existing two-volume ledger fixtures, only the device ID and
        // byte scale are synthetic; the writable inode and its allocation are observed.
        output.id = 1;
        output.path = "/scratch/output".into();
        output.open = [self.inode].into();
        output.files = (written > 0).then_some(self.inode).into_iter().collect();
        output.written = written;
        output.rate = written.saturating_mul(1000) / at.saturating_sub(self.start).max(2000);
        output.written_by_inode = [(self.inode, written)].into();
        output.position_written_by_inode.clear();
        output.stream_progress_by_inode.clear();
        output
    }
}

#[cfg(target_os = "linux")]
fn r9_progress_keeps_the_filler_visible(mode: R9Output) {
    r9_progress_with_scratch_evidence(mode, true);
}

#[cfg(target_os = "linux")]
fn r9_progress_with_scratch_evidence(mode: R9Output, attributed: bool) {
    use crate::runtime::process_resources::pressure_tests::{
        domain as process_domain, pool as process_pool, Workload, DIE_WITH_PARENT,
    };
    use std::os::unix::fs::MetadataExt;
    let (number, alias, redirect, last) = match mode {
        R9Output::SubBlockAppend => (0, "", ">>", 8),
        R9Output::ActiveAliases => (1, "os.dup2(1,2)", ">", 8),
        R9Output::Reassigned => (2, "saved=fcntl.fcntl(1,fcntl.F_DUPFD_CLOEXEC,3)", ">", 8),
        R9Output::PriorFiller => (3, "os.dup2(1,2)", ">", 2),
        R9Output::PositionalSingle => (4, "", ">", 2),
        R9Output::PositionalAliases => (5, "os.dup2(1,2)", ">", 2),
        R9Output::MixedAppendAliases => (6, "os.dup2(1,2)", ">>", 8),
        R9Output::MixedAppendIndependent => (
            7,
            "other=os.open(os.path.join(sys.argv[1],\"status\"),os.O_WRONLY|os.O_APPEND); os.dup2(other,2); os.close(other)",
            ">>",
            8,
        ),
    };
    let script = format!(
        r#"{DIE_WITH_PARENT}import os,fcntl,time
{alias}
if {number} in (4,5): os.write(1,b"x"*(2*1024*1024))
else: os.write(1,b"x"*100)
os.fsync(1)
with open(os.path.join(sys.argv[1],"ready.tmp"),"w") as f: f.write("ready")
os.rename(os.path.join(sys.argv[1],"ready.tmp"),os.path.join(sys.argv[1],"ready"))
end=time.monotonic()+15
for step in range(1,{last}+1):
 while not os.path.exists(os.path.join(sys.argv[1],"go-"+str(step))):
  assert time.monotonic()<end; time.sleep(0.005)
 if {number} in (0,1): os.write(1,b"x"*100); os.fsync(1)
 if {number}==2 and step==2:
  null=os.open("/dev/null",os.O_WRONLY); os.dup2(null,1); os.close(null)
 if {number}==3 and step==2: os.write(1,b"x"*(512*1024)); os.fsync(1)
 if {number} in (4,5) and step==1:
  before=os.lseek(1,0,os.SEEK_CUR)
  assert os.pwrite(1,b"p"*(1024*1024),0)==1024*1024
  assert os.lseek(1,0,os.SEEK_CUR)==before
  os.write(1,b"a"*4096); os.fsync(1)
 if {number}==6: os.write(1,b"a"*(20*1024)); os.fsync(1)
 if {number}==7:
  os.write(1,b"a"*(10*1024)); os.write(2,b"b"*(10*1024)); os.fsync(1)
 ack=os.path.join(sys.argv[1],"ack-"+str(step))
 with open(ack+".tmp","w") as f: f.write("ready")
 os.rename(ack+".tmp",ack)
while not os.path.exists(os.path.join(sys.argv[1],"done")):
 assert time.monotonic()<end; time.sleep(0.005)
"#
    );
    let pool = process_pool(4096);
    let workload = Workload::run(
        process_domain(&pool, "progress-stream-evidence", false),
        &[(
            "job",
            format!("python3 -c '{script}' \"$0\" {redirect} \"$0/status\""),
        )],
    );
    let wait_for = |name: &str| {
        let path = workload.dir.join(name);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !path.exists() {
            assert!(std::time::Instant::now() < deadline, "missing {name}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait_for("ready");
    let initial_blocks = std::fs::metadata(workload.dir.join("status"))
        .unwrap()
        .blocks();
    assert!(initial_blocks > 0);
    let positional = matches!(
        mode,
        R9Output::PositionalSingle | R9Output::PositionalAliases
    );
    let mixed = matches!(
        mode,
        R9Output::MixedAppendAliases | R9Output::MixedAppendIndependent
    );
    let scale = if positional {
        768
    } else if mixed {
        2560
    } else {
        1
    };
    let io_baseline = positional.then(|| super::disk_io(workload.pid("job") as u32).unwrap().1);
    let (entry, mut command, _) = stream_writer(1, 2, 600 * MIB);
    command.writes = 0;
    let mut commands = vec![command];
    let mut entries = vec![(1, entry)];
    if positional {
        let (filler, mut usage, _) = stream_writer(2, 1, 300 * MIB);
        usage.writes = 0;
        commands.push(usage);
        entries.push((2, filler));
    }
    let current = owner("agent", true, commands, entries);
    let free = Arc::new(AtomicU64::new(10 * GIB));
    let volume = r6_volumes(&free);
    let mut growth = disk_use::WriteGrowth::default();
    let mut ledger = Ledger::new(None);
    let mut receiving = false;
    let mut scratch = ScratchEvidence::new();
    for step in 0..=last {
        if step > 0 {
            std::fs::write(workload.dir.join(format!("go-{step}")), "").unwrap();
            wait_for(&format!("ack-{step}"));
        }
        let at = match mode {
            R9Output::PriorFiller | R9Output::PositionalSingle | R9Output::PositionalAliases => {
                1000 + step * 1000
            }
            R9Output::ActiveAliases => 1000 + (step / 2) * 500,
            _ => 1000 + step * 250,
        };
        let io_delta = io_baseline.map(|before| {
            super::disk_io(workload.pid("job") as u32)
                .unwrap()
                .1
                .saturating_sub(before)
        });
        if positional && step == 1 {
            assert!(
                io_delta.unwrap() >= MIB,
                "positional overwrite was not charged to the sampled command"
            );
        }
        let written = if let Some(bytes) = io_delta {
            bytes * scale
        } else if mixed {
            step * (30 + 20) * 1024 * scale
        } else if mode == R9Output::PriorFiller {
            match step {
                0 => 0,
                1 => 550 * MIB,
                _ => 550 * MIB + 512 * 1024,
            }
        } else {
            step * 75 * MIB
                + if matches!(mode, R9Output::SubBlockAppend | R9Output::ActiveAliases) {
                    step * 100
                } else {
                    0
                }
        };
        let mut outputs = growth.sample(&[workload.pid("job") as u32], at);
        assert!(!outputs.is_empty(), "redirected stream was not sampled");
        receiving |= outputs.iter().any(|output| output.receiving);
        for output in &mut outputs {
            // Descriptor attribution is real; volume identity and byte scale are synthetic.
            output.written *= scale;
            output.rate *= scale;
            for value in output.written_by_inode.values_mut() {
                *value *= scale;
            }
            for value in output.position_written_by_inode.values_mut() {
                *value *= scale;
            }
            for value in output.stream_progress_by_inode.values_mut() {
                *value *= scale;
            }
            output.id = 2;
            output.path = "/log/status".into();
        }
        if mode == R9Output::MixedAppendAliases && step > 0 && attributed {
            assert_eq!(
                outputs
                    .iter()
                    .flat_map(|output| output.stream_progress_by_inode.values())
                    .sum::<u64>(),
                20 * 1024 * scale,
                "one shared stream description must contribute its progress once"
            );
        }
        if mode == R9Output::MixedAppendIndependent && step > 0 {
            assert!(
                outputs
                    .iter()
                    .all(|output| output.stream_progress_by_inode.is_empty()),
                "independent descriptions must not be represented as shared progress"
            );
        }
        if attributed && !positional {
            let (added, scratch_scale) = if mode == R9Output::PriorFiller {
                (if step == 1 { 550 * 4096 } else { 0 }, 256)
            } else {
                (if step > 0 { 4096 } else { 0 }, 19200)
            };
            outputs.push(scratch.sample(at, added, scratch_scale));
        }
        {
            let mut observation = current.lock().unwrap();
            observation.samples = vec![write_sample(1, at)];
            observation.commands[0].writes = written;
            observation.disk_writes.insert(1, outputs);
            if positional {
                observation.samples.push(write_sample(2, at));
                observation.commands[1].writes = step * 300 * MIB;
                observation.disk_writes.get_mut(&2).unwrap()[0].written = step * 300 * MIB;
            }
        }
        if step == last {
            free.store(GIB, Ordering::SeqCst);
        }
        ledger.pass(
            std::slice::from_ref(&current),
            &current,
            &room(GIB, false, &*volume),
        );
        let fillers = ledger.take_fillers(&current);
        let chosen = fillers.iter().map(|(pid, _)| *pid).collect::<Vec<_>>();
        if step == last {
            assert_eq!(
                chosen,
                if positional {
                    vec![2]
                } else if attributed {
                    vec![1]
                } else {
                    vec![]
                },
                "progress output hid or displaced the scratch filler"
            );
            assert!(!receiving, "a saved stream alias became a receiver");
            if mode == R9Output::PriorFiller && attributed {
                assert_eq!(
                    fillers[0].1.rate,
                    275 * MIB,
                    "a conservative stream bound debited earlier confirmed filler bytes"
                );
            } else if positional {
                let status = std::fs::metadata(workload.dir.join("status")).unwrap();
                assert_eq!(status.len(), 2 * MIB + 4096);
                assert!(
                    status.blocks().saturating_sub(initial_blocks) * 512 < MIB,
                    "the overwrite was not inside preallocated blocks"
                );
            } else if mixed {
                assert_eq!(
                    std::fs::metadata(workload.dir.join("status"))
                        .unwrap()
                        .len(),
                    100 + last * 20 * 1024
                );
            } else {
                assert_eq!(
                    std::fs::metadata(workload.dir.join("status"))
                        .unwrap()
                        .blocks(),
                    initial_blocks,
                    "the small progress fixture allocated another block"
                );
            }
        } else {
            assert!(chosen.is_empty(), "a roomy volume stopped the copy");
            std::thread::sleep(Duration::from_millis(300));
        }
    }
    std::fs::write(workload.dir.join("done"), "").unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn r9_sub_block_progress_appends_keep_the_scratch_filler_visible() {
    r9_progress_keeps_the_filler_visible(R9Output::SubBlockAppend);
}

#[cfg(target_os = "linux")]
#[test]
fn r9_active_duplicated_streams_keep_the_scratch_filler_visible() {
    r9_progress_keeps_the_filler_visible(R9Output::ActiveAliases);
}

#[cfg(target_os = "linux")]
#[test]
fn r9_saved_stream_role_survives_stdout_reassignment() {
    r9_progress_keeps_the_filler_visible(R9Output::Reassigned);
}

#[cfg(target_os = "linux")]
#[test]
fn r9_conservative_stream_bounds_preserve_earlier_filler_history() {
    r9_progress_keeps_the_filler_visible(R9Output::PriorFiller);
}

#[cfg(target_os = "linux")]
#[test]
fn r10_positional_writes_through_duplicated_streams_never_stop_the_healthy_logger() {
    r9_progress_keeps_the_filler_visible(R9Output::PositionalAliases);
}

#[cfg(target_os = "linux")]
#[test]
fn r10_positional_writes_through_one_stream_never_stop_the_healthy_logger() {
    r9_progress_keeps_the_filler_visible(R9Output::PositionalSingle);
}

#[cfg(target_os = "linux")]
#[test]
fn r10_substantial_shared_append_counts_once_and_stops_the_scratch_filler() {
    r9_progress_keeps_the_filler_visible(R9Output::MixedAppendAliases);
}

#[cfg(target_os = "linux")]
#[test]
fn r10_substantial_independent_appends_keep_the_scratch_filler_visible() {
    r9_progress_keeps_the_filler_visible(R9Output::MixedAppendIndependent);
}

#[cfg(target_os = "linux")]
#[test]
fn stream_only_sub_block_never_places_unexplained_bytes_on_the_filling_volume() {
    r9_progress_with_scratch_evidence(R9Output::SubBlockAppend, false);
}

#[cfg(target_os = "linux")]
#[test]
fn stream_only_duplicated_never_places_unexplained_bytes_on_the_filling_volume() {
    r9_progress_with_scratch_evidence(R9Output::ActiveAliases, false);
}

#[cfg(target_os = "linux")]
#[test]
fn stream_only_shared_append_never_places_unexplained_bytes_on_the_filling_volume() {
    r9_progress_with_scratch_evidence(R9Output::MixedAppendAliases, false);
}

#[cfg(target_os = "linux")]
#[test]
fn stream_only_independent_append_never_places_unexplained_bytes_on_the_filling_volume() {
    r9_progress_with_scratch_evidence(R9Output::MixedAppendIndependent, false);
}

#[test]
fn a_never_observed_generator_is_not_chosen_from_a_filling_volumes_free_loss() {
    let (_, generator, usage) = writing(1, 3 * GIB, 300 * MIB);
    let current = owner("agent", true, vec![usage], vec![(1, generator)]);
    current.lock().unwrap().disk_writes.clear();
    assert!(fillers_after_two_passes(GIB + 512 * MIB, 75 * MIB, &current).is_empty());
}

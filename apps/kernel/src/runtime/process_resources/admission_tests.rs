//! Admission (OF-01, OF-04, OF-05): a known heavy command waits in line
//! before it grows and starts by itself when room frees; Start now admits it
//! at once; a command filling a nearly full disk is stopped with its reason.
use super::pressure_tests::{domain, pool, settle, writer_command, Workload, DIE_WITH_PARENT};
use super::*;

/// Sleeps `delay` seconds (a build's start), takes `mib`, holds it `seconds`.
fn heavy(mib: u64, delay: u64, seconds: u64) -> String {
    format!("python3 -c '{DIE_WITH_PARENT}import time,sys; time.sleep({delay}); b=bytearray({mib}*1048576); time.sleep({seconds})' heavy")
}

fn state(workload: &Workload, name: &str) -> SessionProcessState {
    let key = format!("admission-{:016x}", rand::random::<u64>());
    workload.domain.bind_key(&key);
    let pid = workload.pid(name) as u32;
    let state = projection::states_for_key(&key)
        .remove(&pid)
        .unwrap_or_default();
    workload.domain.unbind_key(&key);
    state
}

/// A 1536 MiB pool that has seen `heavy(600, ..)` peak at 600 MiB, with A
/// holding 900 MiB: B's run of that command does not fit and is held.
fn held() -> (Workload, Workload, Arc<pool::Pool>) {
    let pool = pool(1536);
    let mut first = Workload::run(domain(&pool, "first", false), &[("job", heavy(600, 0, 2))]);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while first.alive("job") || first.root_alive() {
        assert!(
            std::time::Instant::now() < deadline,
            "first run did not end"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    settle(1);
    drop(first);
    let a = Workload::start(domain(&pool, "a", false), &[("big", 900, 0, 0)]);
    settle(1);
    let b = Workload::run(domain(&pool, "b", false), &[("job", heavy(600, 1, 2))]);
    settle(2);
    (a, b, pool)
}

#[cfg(target_os = "linux")]
#[test]
fn a_known_heavy_command_waits_in_line_then_starts_by_itself() {
    take_wait_events();
    let (a, mut b, _pool) = held();
    assert!(b.waiting("job"), "the heavy command was not held");
    match state(&b, "job") {
        SessionProcessState::Held(Waiting {
            reason: WaitReason::Memory,
            position: 1,
            need_bytes,
            command_line,
            since_ms,
            ..
        }) => {
            assert!(need_bytes >= 590 * MIB, "need {need_bytes}");
            assert!(command_line.starts_with("python3 -c"), "{command_line}");
            assert!(since_ms > 0, "the row does not say since when it waits");
        }
        other => panic!("held command reads {other:?}"),
    }
    assert!(b.alive("job"), "a held command was stopped");
    // Its own error stream says it waits, why and its place in line.
    b.assert_told("job", "waiting to start for memory (1st in line");
    let began = take_wait_events()
        .into_iter()
        .filter(|event| matches!(event.state, SessionProcessState::Held(_)))
        .collect::<Vec<_>>();
    assert_eq!(began.len(), 1, "the room was not told: {began:?}");
    assert_eq!(began[0].change, WaitChange::Began);
    // A's job ends: B starts by itself and finishes normally.
    unsafe { libc::kill(a.pid("big"), libc::SIGKILL) };
    settle(3);
    assert!(
        !b.waiting("job"),
        "the held command did not start with room"
    );
    b.assert_told("job", "continues after waiting");
    let resumed = take_wait_events()
        .into_iter()
        .filter(|event| event.process_id == began[0].process_id)
        .collect::<Vec<_>>();
    assert!(
        matches!(resumed.as_slice(), [event] if matches!(event.change, WaitChange::Resumed { .. })
            && event.state == SessionProcessState::Running),
        "the room was not told it runs again: {resumed:?}"
    );
    assert_eq!(state(&b, "job"), SessionProcessState::Running);
    settle(3);
    assert!(
        !b.alive("job"),
        "the started command did not run to its end"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn start_now_admits_a_held_command_whatever_the_room() {
    let (_a, b, _pool) = held();
    assert!(b.waiting("job"), "the heavy command was not held");
    let key = format!("admission-{:016x}", rand::random::<u64>());
    b.domain.bind_key(&key);
    let process_id = samples_for_key(&key)
        .into_iter()
        .find(|sample| sample.pid == b.pid("job") as u32)
        .unwrap()
        .process_id;
    assert_eq!(
        start_now_for_key(&key, process_id.clone()),
        Ok(vec![process_id.clone()])
    );
    settle(1);
    assert!(!b.waiting("job"), "Start now did not start it");
    assert!(
        start_now_for_key(&key, process_id).is_err(),
        "a running command reads as waiting"
    );
}

const GIB: u64 = 1024 * MIB;

/// The volume's free space is the test's to change (a 100 GiB volume has a
/// 10 GiB floor, so 4 GiB is below half of it).
#[cfg(target_os = "linux")]
fn volume_with(free: u64) -> Arc<pool::Pool> {
    Arc::new(pool::Pool::with_volume(
        1 << 40,
        Box::new(move |path| {
            use std::os::unix::fs::MetadataExt;
            Some(admission::Space {
                id: std::fs::metadata(path).ok()?.dev(),
                free,
                total: 100 * GIB,
            })
        }),
    ))
}

/// A volume of `total` bytes whose free space starts at `free` and falls by
/// `per_second` from its first reading: the files a copy removes between two
/// samples in these tests would have stayed, as in the 11-22 runaway.
#[cfg(target_os = "linux")]
fn losing_volume(free: u64, per_second: u64, total: u64) -> Arc<pool::Pool> {
    let started = Arc::new(std::sync::OnceLock::<std::time::Instant>::new());
    Arc::new(pool::Pool::with_volume(
        1 << 40,
        Box::new(move |path| {
            use std::os::unix::fs::MetadataExt;
            let lost = started
                .get_or_init(std::time::Instant::now)
                .elapsed()
                .as_millis() as u64
                * per_second
                / 1000;
            Some(admission::Space {
                id: std::fs::metadata(path).ok()?.dev(),
                free: free.saturating_sub(lost),
                total,
            })
        }),
    ))
}

#[cfg(target_os = "linux")]
#[test]
fn a_command_filling_the_disk_is_stopped_with_its_reason_never_paused() {
    take_wait_events();
    let pool = volume_with(128 * MIB);
    let mut writer = Workload::run(
        domain(&pool, "writer", false),
        &[("write", writer_command())],
    );
    settle(4);
    assert!(
        !writer.alive("write"),
        "a writer filling the disk kept writing"
    );
    let events = take_wait_events();
    assert!(
        events.iter().any(|event| matches!(
            &event.change,
            WaitChange::Stopped { reason, .. } if reason.contains("was filling it")
        )),
        "the room was not told why the writer ended: {events:?}"
    );
    assert!(
        events
            .iter()
            .all(|event| !matches!(event.change, WaitChange::Began)),
        "the writer was paused first: {events:?}"
    );
}

/// A copy of many files (the 11-22 runaway's shape): 8 MiB files, each
/// written, closed and removed between two samples, at about 200 MiB/s for
/// at most 8 s. No single file is ever seen growing.
fn many_file_writer() -> String {
    format!(
        "python3 -c '{DIE_WITH_PARENT}import os,sys,time\nchunk=bytes(8388608)\nend=time.time()+8\ni=0\nwhile time.time()<end and os.path.isdir(sys.argv[1]):\n p=os.path.join(sys.argv[1],\"copy-%d\" % i); i+=1\n with open(p,\"wb\") as f: f.write(chunk)\n os.unlink(p); time.sleep(0.04)' \"$0\""
    )
}

#[cfg(target_os = "linux")]
#[test]
fn a_fast_many_file_copy_is_stopped_while_the_disk_still_has_room() {
    take_wait_events();
    // 512 MiB free is above half the floor: only the rate says the disk is
    // seconds from full: the copy's 200 MiB/s is what the volume really loses.
    // A between-files copy needs a destination observed once. Do not rely on
    // a short-lived descriptor overlapping a monitor tick by chance.
    let filling_at = Arc::new(std::sync::OnceLock::<std::time::Instant>::new());
    let clock = filling_at.clone();
    let pool = Arc::new(pool::Pool::with_volume(
        1 << 40,
        Box::new(move |path| {
            use std::os::unix::fs::MetadataExt;
            let lost = clock
                .get()
                .map_or(0, |at| at.elapsed().as_millis() as u64 * 200 * MIB / 1000);
            Some(admission::Space {
                id: std::fs::metadata(path).ok()?.dev(),
                // Keep free space at or above half the floor: only the
                // predictive fill-horizon branch may stop this copy.
                free: (512 * MIB).saturating_sub(lost).max(256 * MIB),
                total: 100 * GIB,
            })
        }),
    ));
    let command = many_file_writer().replace(
        "end=time.time()+8",
        r#"f=open(os.path.join(sys.argv[1],"first"),"r+b")
until=time.monotonic()+10
while not os.path.exists(os.path.join(sys.argv[1],"prime")):
 assert time.monotonic()<until; time.sleep(0.01)
f.write(chunk); f.flush(); os.fsync(f.fileno())
while not os.path.exists(os.path.join(sys.argv[1],"copy")):
 assert time.monotonic()<until; time.sleep(0.01)
f.close(); os.unlink(os.path.join(sys.argv[1],"first"))
end=time.time()+8"#,
    ).replace(
        "os.unlink(p); time.sleep(0.04)",
        "os.unlink(p); open(os.path.join(sys.argv[1],\"copied\"),\"w\").close(); time.sleep(0.04)",
    );
    let mut writer = Workload::gated(domain(&pool, "copy", false), &[("copy", command)]);
    use std::io::Write;
    use std::os::unix::fs::MetadataExt;
    let first = writer.dir.join("first");
    let mut file = std::fs::File::create(&first).unwrap();
    file.write_all(&vec![0; 8 * MIB as usize]).unwrap();
    file.sync_all().unwrap();
    let inode = file.metadata().unwrap().ino();
    drop(file);
    writer.go(&["copy"]);
    let pid = writer.pid("copy") as u32;
    let ready_by = std::time::Instant::now() + Duration::from_secs(5);
    while !writer
        .domain
        .state
        .lock()
        .unwrap()
        .commands
        .iter()
        .any(|c| c.pid == pid)
    {
        assert!(
            std::time::Instant::now() < ready_by,
            "copy was not sampled before setup"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    std::fs::write(writer.dir.join("prime"), "").unwrap();
    while !writer
        .domain
        .state
        .lock()
        .unwrap()
        .disk_writes
        .get(&pid)
        .is_some_and(|outputs| {
            outputs
                .iter()
                .any(|o| o.receiving && o.open.contains(&inode) && o.files.is_empty())
        })
    {
        assert!(
            std::time::Instant::now() < ready_by,
            "copy destination was not sampled"
        );
        assert!(writer.alive("copy"), "copy ended during setup");
        std::thread::sleep(Duration::from_millis(20));
    }
    // The preallocated first output never grew; pressure and the unchanged
    // four-second stop deadline start with the original short-lived copy loop.
    filling_at.set(std::time::Instant::now()).unwrap();
    std::fs::write(writer.dir.join("copy"), "").unwrap();
    settle(4);
    assert!(
        !writer.alive("copy"),
        "a copy filling the disk in seconds kept writing"
    );
    assert!(
        writer.dir.join("copied").exists(),
        "copy loop never wrote a file"
    );
    writer.assert_told("copy", "was filling it");
    writer.assert_told("copy", "at the rate it fills");
    assert!(
        take_wait_events().iter().any(|event| matches!(
            &event.change,
            WaitChange::Stopped { reason, .. } if reason.contains("was filling it") && reason.contains("at the rate it fills")
        )),
        "the room was not told why the copy ended"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_fast_writer_on_a_roomy_disk_and_a_slow_one_near_the_floor_keep_running() {
    take_wait_events();
    let roomy = volume_with(50 * GIB);
    let mut fast = Workload::run(
        domain(&roomy, "fast", false),
        &[("copy", many_file_writer())],
    );
    let tight = volume_with(512 * MIB);
    let mut slow = Workload::run(
        domain(&tight, "slow", false),
        &[("write", writer_command())],
    );
    settle(4);
    assert!(fast.alive("copy"), "a fast writer with room was stopped");
    assert!(slow.alive("write"), "a slow writer with room was stopped");
    assert!(
        take_wait_events()
            .iter()
            .all(|event| !matches!(event.change, WaitChange::Stopped { .. })),
        "a writer was stopped without pressure"
    );
}

/// A 3 GiB volume (floor 64 MiB) with `free` bytes left.
#[cfg(target_os = "linux")]
fn small_volume_with(free: u64) -> Arc<pool::Pool> {
    Arc::new(pool::Pool::with_volume(
        1 << 40,
        Box::new(move |path| {
            use std::os::unix::fs::MetadataExt;
            Some(admission::Space {
                id: std::fs::metadata(path).ok()?.dev(),
                free,
                total: 3 * GIB,
            })
        }),
    ))
}

#[cfg(target_os = "linux")]
#[test]
fn a_writer_in_bursts_with_room_for_its_average_keeps_running() {
    take_wait_events();
    // 8 MiB at once every 0.8 s: one sample reads 32 MiB/s, five seconds of
    // which would not fit in 120 MiB; its 10 MiB/s average does.
    let pool = small_volume_with(120 * MIB);
    let command = format!(
        "python3 -c '{DIE_WITH_PARENT}import os,sys,time\nf=open(sys.argv[1],\"wb\")\nfor i in range(8):\n f.write(bytes(8388608)); f.flush(); os.fsync(f.fileno()); time.sleep(0.8)\n if i % 2: f.seek(0); f.truncate()' \"$0/out\""
    );
    let mut writer = Workload::run(domain(&pool, "bursts", false), &[("write", command)]);
    settle(5);
    assert!(
        writer.alive("write"),
        "a writer with room for its average was stopped: {}",
        writer.told("write")
    );
    assert!(
        take_wait_events()
            .iter()
            .all(|event| !matches!(event.change, WaitChange::Stopped { .. })),
        "a bursty writer was stopped without pressure"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_writer_of_short_lived_files_is_stopped_on_the_volume_it_was_last_seen_on() {
    take_wait_events();
    // One output held open long enough to be seen, a pause, then 8 MiB files
    // each open for a few milliseconds, twice a second: almost no sample
    // sees one open, and 40 MiB lasts less than five seconds at that pace
    // (16 MiB/s, which the volume really loses).
    let pool = losing_volume(40 * MIB, 16 * MIB, 3 * GIB);
    let command = format!(
        "python3 -c '{DIE_WITH_PARENT}import os,sys,time\nd=sys.argv[1]\nf=open(os.path.join(d,\"first\"),\"wb\")\nfor _ in range(8):\n f.write(bytes(1048576)); f.flush(); time.sleep(0.1)\nf.close(); time.sleep(3)\nend=time.time()+10\ni=0\nwhile time.time()<end and os.path.isdir(d):\n p=os.path.join(d,\"part-%d\" % i); i+=1\n with open(p,\"wb\") as g: g.write(bytes(8388608))\n os.unlink(p); time.sleep(0.5)' \"$0\""
    );
    let mut writer = Workload::run(domain(&pool, "parts", false), &[("parts", command)]);
    settle(9);
    assert!(
        !writer.alive("parts"),
        "a writer filling a nearly full volume through short-lived files kept writing"
    );
    writer.assert_told("parts", "was filling it");
}

#[cfg(target_os = "linux")]
#[test]
fn an_anonymous_memory_writer_is_not_stopped_as_a_disk_filler() {
    take_wait_events();
    let pool = pool(1536);
    let command = format!(
        "python3 -c '{DIE_WITH_PARENT}import os,sys,time\nf=os.memfd_create(\"browser-frame\"); disk=open(sys.argv[1],\"wb\")\nfor _ in range(16):\n os.write(f,bytes(1048576)); disk.write(bytes(1048576)); disk.flush(); os.fsync(disk.fileno()); time.sleep(0.25)\ntime.sleep(6)' \"$0/out\""
    );
    let mut writer = Workload::run(domain(&pool, "memory-writer", false), &[("write", command)]);
    settle(4);
    assert!(
        writer.alive("write"),
        "memory-backed output was treated as a full disk"
    );
    assert!(
        take_wait_events()
            .iter()
            .all(|event| !matches!(event.change, WaitChange::Stopped { .. })),
        "memory-backed output triggered a disk stop"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn an_anonymous_memory_file_has_no_disk_capacity_observation() {
    use std::os::fd::{AsRawFd, FromRawFd};
    let name = std::ffi::CString::new("browser-frame").unwrap();
    // SAFETY: the name is NUL-terminated; a successful descriptor is owned below.
    let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    assert!(fd >= 0, "{}", std::io::Error::last_os_error());
    // SAFETY: memfd_create returned this fresh descriptor.
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    let path = std::path::PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
    assert!(file.metadata().unwrap().is_file());
    assert!(admission::statvfs(&path).is_none());
}

/// What the previous program's admission handed over for a held command.
#[cfg(target_os = "linux")]
fn reload(command: &Workload, handed_over: Vec<admission::HeldCommand>) {
    admission::adopt_admission(handed_over);
    command.domain.state.lock().unwrap().admission.clear();
}

#[cfg(target_os = "linux")]
#[test]
fn a_held_command_is_handed_over_and_still_startable_after_a_hot_reload() {
    let (_a, b, pool) = held();
    let handed_over: Vec<admission::HeldCommand> =
        serde_json::from_slice(&serde_json::to_vec(&pool.held_commands()).unwrap()).unwrap();
    assert_eq!(handed_over.len(), 1);
    reload(&b, handed_over);
    settle(2);
    assert!(
        matches!(state(&b, "job"), SessionProcessState::Held(_)),
        "the reload forgot the command was held"
    );
    let key = format!("admission-{:016x}", rand::random::<u64>());
    b.domain.bind_key(&key);
    let process_id = samples_for_key(&key)
        .into_iter()
        .find(|sample| sample.pid == b.pid("job") as u32)
        .unwrap()
        .process_id;
    assert_eq!(
        start_now_for_key(&key, process_id.clone()),
        Ok(vec![process_id])
    );
    settle(1);
    assert!(!b.waiting("job"), "Start now did not start it");
}

/// How the terminal's shell found the line that started the writer.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
enum Launch {
    PersonInTheForeground,
    PersonInTheBackground,
    PersonInAShellWithoutMarks,
    AgentInTheForeground,
}

/// A terminal's writer crosses a hot reload onto a volume below half its
/// floor: whether the next program's admission stopped it.
#[cfg(target_os = "linux")]
fn stopped_after_a_hot_reload(launch: Launch) -> bool {
    let mut writer = Workload::gated(
        domain(&volume_with(50 * GIB), "writer", false),
        &[("write", writer_command())],
    );
    let key = format!("admission-{:016x}", rand::random::<u64>());
    writer.domain.bind_key(&key);
    let (reports_lines, agent) = match launch {
        Launch::PersonInAShellWithoutMarks => (false, false),
        Launch::AgentInTheForeground => (true, true),
        _ => (true, false),
    };
    bind_terminal_for_key(&key, reports_lines);
    if reports_lines {
        line_finished_for_key(&key, &[]);
    }
    submit_line_for_key(&key, agent);
    if reports_lines {
        line_started_for_key(&key);
    }
    writer.go(&["write"]);
    if matches!(launch, Launch::PersonInTheBackground) {
        line_finished_for_key(&key, &[writer.pid("write") as u32]);
    }
    settle(2);
    // The next program reads what the previous one handed over, then watches
    // the same processes on a volume past its floor.
    let handed_over: Submissions =
        serde_json::from_slice(&serde_json::to_vec(&writer.domain.submissions()).unwrap()).unwrap();
    let _next = writer
        .watched_again(domain(&volume_with(128 * MIB), "writer", false).launched_by(handed_over));
    settle(4);
    writer.domain.unbind_key(&key);
    !writer.alive("write")
}

#[cfg(target_os = "linux")]
#[test]
fn a_persons_foreground_command_is_still_never_stopped_after_a_hot_reload() {
    assert!(
        !stopped_after_a_hot_reload(Launch::PersonInTheForeground),
        "the reload made a person's running command stoppable"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_persons_background_writer_is_still_never_stopped_after_a_hot_reload() {
    assert!(
        !stopped_after_a_hot_reload(Launch::PersonInTheBackground),
        "the reload made a person's background writer stoppable"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_persons_command_in_a_shell_without_marks_is_still_never_stopped_after_a_hot_reload() {
    assert!(
        !stopped_after_a_hot_reload(Launch::PersonInAShellWithoutMarks),
        "the reload forgot that the shell reports no lines"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn an_agents_command_is_still_stopped_when_it_fills_the_disk_after_a_hot_reload() {
    assert!(
        stopped_after_a_hot_reload(Launch::AgentInTheForeground),
        "the reload exempted an agent's command from the disk stop"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_persons_own_terminal_command_never_waits() {
    let pool = pool(1536);
    let _a = Workload::start(domain(&pool, "a", false), &[("big", 1100, 0, 0)]);
    settle(1);
    let prepared = domain(&pool, "person", false);
    let person = Workload::gated(
        prepared,
        &[(
            "grow",
            "sleep 1; exec python3 \"$0/alloc.py\" 200 48 520".into(),
        )],
    );
    let key = format!("admission-{:016x}", rand::random::<u64>());
    person.domain.bind_key(&key);
    // The person submits the line, the shell starts it, then the command starts.
    bind_terminal_for_key(&key, true);
    line_finished_for_key(&key, &[]);
    submit_line_for_key(&key, false);
    line_started_for_key(&key);
    person.go(&["grow"]);
    settle(6);
    assert!(!person.waiting("grow"), "a person's own command was paused");
    person.domain.unbind_key(&key);
}

#[cfg(target_os = "linux")]
#[test]
fn an_agents_command_stays_pausable_when_a_person_submits_before_its_first_sample() {
    let pool = pool(1536);
    let _a = Workload::start(domain(&pool, "a", false), &[("big", 1100, 0, 0)]);
    settle(1);
    let agent = Workload::gated(
        domain(&pool, "agent", false),
        &[(
            "grow",
            "sleep 1; exec python3 \"$0/alloc.py\" 200 48 520".into(),
        )],
    );
    let key = format!("admission-{:016x}", rand::random::<u64>());
    agent.domain.bind_key(&key);
    // The agent submits the line that starts a background build and the
    // person queues `true` behind it; both lines have run before the sampler
    // sees the build.
    bind_terminal_for_key(&key, true);
    line_finished_for_key(&key, &[]);
    submit_line_for_key(&key, true);
    submit_line_for_key(&key, false);
    line_started_for_key(&key);
    agent.go(&["grow"]);
    let build = agent.pid("grow") as u32;
    line_finished_for_key(&key, &[build]);
    line_started_for_key(&key);
    line_finished_for_key(&key, &[build]);
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !agent.waiting("grow") && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        agent.waiting("grow"),
        "the agent's build took the person's later line and ran unpaused"
    );
    agent.domain.unbind_key(&key);
}

#[cfg(target_os = "linux")]
#[test]
fn a_launcher_chain_is_the_harness_and_only_its_later_commands_wait() {
    // A wrapper that runs the provider's server (`node` → `codex app-server`)
    // starts with the root; the commands come from the server.
    let pool = pool(1536);
    let mut first = Workload::launched(domain(&pool, "first", false), &[("job", heavy(600, 0, 2))]);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while first.alive("job") {
        assert!(
            std::time::Instant::now() < deadline,
            "first run did not end"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    settle(1);
    drop(first);
    let a = Workload::start(domain(&pool, "a", false), &[("big", 900, 0, 0)]);
    settle(1);
    let b = Workload::launched(domain(&pool, "b", false), &[("job", heavy(600, 1, 2))]);
    settle(2);
    assert!(
        b.waiting("job"),
        "the heavy command under the launcher was not held"
    );
    let parent = |pid: String| {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .unwrap()
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(1).map(str::to_string))
            .unwrap()
    };
    // The job's shell is its command; the shell's parent is the server.
    let server = parent(parent(b.pid("job").to_string()));
    let server_state = std::fs::read_to_string(format!("/proc/{server}/stat")).unwrap();
    assert!(
        server_state.contains("(python3)")
            && !server_state
                .rsplit_once(')')
                .unwrap()
                .1
                .trim_start()
                .starts_with('T'),
        "the harness itself was stopped: {server_state}"
    );
    unsafe { libc::kill(a.pid("big"), libc::SIGKILL) };
    settle(3);
    assert!(
        !b.waiting("job"),
        "the held command did not start with room"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_long_wait_inside_the_limit_does_not_emit_a_notice() {
    let (_a, writer, _pool) = held();
    take_wait_events();
    {
        let mut observation = writer.domain.state.lock().unwrap();
        for entry in observation.admission.values_mut() {
            entry.since_ms = crate::session::unix_epoch_ms() - 50_000;
        }
    }
    settle(2);
    assert!(
        take_wait_events().is_empty(),
        "an unchanged wait must not emit the retired long-wait notice"
    );
    assert!(
        writer.waiting("job"),
        "the waiting row must remain available"
    );
}

#[cfg(target_os = "linux")]
/// A build: grows to `top` MiB at `rate` MiB/s, holds it a moment and ends.
fn build(rate: u64, top: u64) -> String {
    format!("python3 -c '{DIE_WITH_PARENT}import os,time\nb=[]\nfor _ in range({top}//4):\n t0=time.monotonic(); b.append(bytearray(4*1048576)); d=4/{rate}-(time.monotonic()-t0)\n if d>0: time.sleep(d)\ntime.sleep(1.5); print(\"BUILD_FINISHED\", file=sys.stderr, flush=True); os._exit(0)' build")
}

/// The scheduler state letter of a command (`T` once admission stopped it),
/// `None` once it ended.
#[cfg(target_os = "linux")]
fn letter(pid: i32) -> Option<char> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let state = stat.rsplit_once(')')?.1.trim().chars().next()?;
    (state != 'Z' && state != 'X').then_some(state)
}

/// Five builds that together need 2 GB start one after another in a 1.5 GB
/// pool: the incident of 2026-11-10 on b3, with real processes. The oldest
/// is never paused and finishes first, the pool is never left with every
/// build paused, the paused ones continue in line when memory frees, and no
/// build is stopped again right after it continued.
#[cfg(target_os = "linux")]
fn five_growing_builds(cgroup: bool) {
    const BUILDS: usize = 5;
    let run_id = rand::random::<u64>();
    let wait_events = waits::tap_wait_events();
    let pool = pool(1500);
    let mut keys = std::collections::BTreeSet::new();
    let mut builds = (0..BUILDS)
        .map(|index| {
            let workload = Workload::gated(
                domain(&pool, &format!("build-{index}"), cgroup),
                &[("job", build(100, 400))],
            );
            let key = format!("five-builds-{run_id:016x}-{index}");
            workload.domain.bind_key(&key);
            keys.insert(key);
            workload
        })
        .collect::<Vec<_>>();
    // A terminal's resource watch is already running when its commands start.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while builds
        .iter()
        .any(|build| build.domain.state.lock().unwrap().samples.is_empty())
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the build watches never sampled their roots"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // Start all five builds in order, waiting for each to register in admission
    // so arrival order is strictly 0 < 1 < 2 < 3 < 4 while keeping build 0 far
    // enough below its 400 MiB plateau that its remaining growth drives free
    // memory well below growth_room after builds 1..4 pause.
    for build in &builds {
        build.go(&["job"]);
        let pid = build.pid("job") as u32;
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while !build
            .domain
            .state
            .lock()
            .unwrap()
            .admission
            .contains_key(&pid)
        {
            assert!(
                std::time::Instant::now() < deadline,
                "build was never observed by admission"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let pids = builds
        .iter()
        .map(|build| build.pid("job"))
        .collect::<Vec<_>>();
    let started = std::time::Instant::now();
    let mut paused = [false; BUILDS];
    let mut exited = [false; BUILDS];
    let mut finished_at = vec![None::<Duration>; BUILDS];
    let mut stops = vec![Vec::<Duration>::new(); BUILDS];
    let mut resumes = vec![Vec::<Duration>::new(); BUILDS];
    let mut all_paused_since = None::<Duration>;
    let mut longest_all_paused = Duration::ZERO;
    let mut oldest_stopped = false;
    while exited.iter().any(|done| !done) && started.elapsed() < Duration::from_secs(90) {
        let now = started.elapsed();
        let mut waiting = 0;
        let mut running = 0;
        let mut states = [None::<char>; BUILDS];
        for index in 0..BUILDS {
            if exited[index] {
                continue;
            }
            // Reap an ended build so it reads as gone.
            let mut status = 0;
            unsafe { libc::waitpid(pids[index], &mut status, libc::WNOHANG) };
            states[index] = letter(pids[index]);
            if states[index].is_none() {
                exited[index] = true;
                finished_at[index].get_or_insert(now);
            } else if finished_at[index].is_none()
                && builds[index].told("job").contains("BUILD_FINISHED")
            {
                // The build flushed BUILD_FINISHED right before os._exit(0):
                // exit_mm can free its 400 MiB and wake the next build before
                // /proc transitions the task to Z.
                finished_at[index] = Some(now);
            }
        }
        for index in 0..BUILDS {
            let Some(state) = states[index] else {
                continue;
            };
            let stopped = state == 'T';
            if stopped && !paused[index] {
                stops[index].push(now);
                oldest_stopped |= index == 0;
            }
            if !stopped && paused[index] {
                resumes[index].push(now);
            }
            paused[index] = stopped;
            if stopped {
                waiting += 1;
            } else {
                running += 1;
            }
        }
        if waiting > 0 && running == 0 {
            let since = *all_paused_since.get_or_insert(now);
            longest_all_paused = longest_all_paused.max(now - since);
        } else {
            all_paused_since = None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let notices = builds
        .iter()
        .map(|build| build.told("job"))
        .collect::<Vec<_>>();
    let evidence = format!(
        "finished {finished_at:?}\nstops {stops:?}\nresumes {resumes:?}\nlongest all paused {longest_all_paused:?}\nnotices {notices:?}"
    );
    if let Ok(path) = std::env::var("HEALTHPAUSE_EVIDENCE") {
        let _ = std::fs::write(path, &evidence);
    }
    assert!(
        finished_at.iter().all(Option::is_some),
        "a build never finished: {evidence}"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut outcomes = Vec::with_capacity(BUILDS);
    for build in &mut builds {
        loop {
            if let Some(outcome) = build.exit_status() {
                outcomes.push(outcome);
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "a finished build's shell never exited: {evidence}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    assert!(
        outcomes.iter().all(std::process::ExitStatus::success),
        "a build was ended instead of finishing: {outcomes:?}\n{evidence}"
    );
    for build in &builds {
        build.assert_told("job", "BUILD_FINISHED");
    }
    // (a) The pool was never left with every build paused for long.
    assert!(
        longest_all_paused < Duration::from_secs(3),
        "every build was paused for {longest_all_paused:?}: {evidence}"
    );
    // (b) The oldest build never waited and ended first.
    assert!(!oldest_stopped, "the oldest build was paused: {evidence}");
    let first_end = *finished_at.iter().flatten().min().unwrap();
    assert_eq!(finished_at[0], Some(first_end), "{evidence}");
    // (c) Memory frees when the oldest ends: the paused builds continue
    // then, one at a time, never before.
    let mut continued = (1..BUILDS)
        .flat_map(|index| resumes[index].iter().copied())
        .collect::<Vec<_>>();
    continued.sort();
    assert!(
        continued.first().is_some_and(|first| *first >= first_end),
        "a build continued before memory freed: {evidence}"
    );
    assert!(
        continued
            .windows(2)
            .all(|pair| pair[1] - pair[0] >= Duration::from_millis(900)),
        "builds continued less than a second apart: {evidence}"
    );
    // (d) No build is stopped within a second of continuing.
    for index in 0..BUILDS {
        for resumed in &resumes[index] {
            assert!(
                !stops[index].iter().any(|stop| stop > resumed),
                "build {index} was stopped again right after it continued: {evidence}"
            );
        }
    }
    // The stopped builds were told, and the room too.
    let began = wait_events
        .try_iter()
        .filter(|event| {
            event.keys.iter().any(|key| keys.contains(key))
                && matches!(event.change, WaitChange::Began)
        })
        .count();
    let paused_builds = (1..BUILDS)
        .filter(|index| !stops[*index].is_empty())
        .count();
    assert!(paused_builds > 0, "no build was paused: {evidence}");
    assert!(
        began >= paused_builds,
        "{began} events for {paused_builds} pauses"
    );
    for index in (1..BUILDS).filter(|index| !stops[*index].is_empty()) {
        builds[index].assert_told("job", "is paused while it grows");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn five_growing_builds_in_a_small_pool_finish_without_a_deadlock() {
    five_growing_builds(false);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a writable cgroup-v2 delegated parent"]
fn five_growing_builds_in_a_small_pool_finish_without_a_deadlock_in_cgroups() {
    five_growing_builds(true);
}

/// A tool shell that runs one job whose peak (1000 MiB) is known and is now at
/// 600 MiB, then a second one after a sampling barrier: the shell becomes a launcher and the first job a command
/// of its own. Its admission came with it, so the job is not held for room
/// the shell still reserves.
#[cfg(target_os = "linux")]
#[test]
fn a_known_heavy_job_keeps_its_admission_when_its_shell_runs_a_second_job() {
    let pool = pool(1536);
    let mut first = Workload::run(domain(&pool, "first", false), &[("job", heavy(1000, 0, 2))]);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while first.alive("job") || first.root_alive() {
        assert!(
            std::time::Instant::now() < deadline,
            "first run did not end"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    settle(1);
    drop(first);

    let mut shell = Workload::gated(
        domain(&pool, "agent", false),
        &[("jobs", "sh \"$0/jobs.sh\" \"$0\"".into())],
    );
    std::fs::write(
        shell.dir.join("jobs.sh"),
        format!(
            "{} 2>\"$1/first.err\" &\necho $! > \"$1/first.pid\"\nwhile [ ! -e \"$1/second\" ]; do :; done\nsleep 1 2>\"$1/second.err\" &\necho $! > \"$1/second.pid\"\nwait\n",
            heavy(600, 0, 8)
        ),
    )
    .unwrap();
    shell.go(&["jobs"]);
    while !shell.dir.join("first.pid").exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    settle(3);
    {
        let observation = shell.domain.state.lock().unwrap();
        let entry = &observation.admission[&(shell.pid("jobs") as u32)];
        assert_eq!(
            entry.admitted_with_prediction(),
            (true, true),
            "the shell did not start as the heavy job's command"
        );
    }

    // The sampling barrier is behind: the shell starts its second job.
    std::fs::write(shell.dir.join("second"), "").unwrap();
    while !shell.dir.join("second.pid").exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    settle(3);
    assert!(
        !shell.waiting("first"),
        "the first job was held for room its own shell still reserved"
    );
    {
        let observation = shell.domain.state.lock().unwrap();
        let shell_entry = &observation.admission[&(shell.pid("jobs") as u32)];
        assert!(
            !shell_entry.admitted_with_prediction().1,
            "the shell still counts as the job it handed to its own command"
        );
        let job = &observation.admission[&(shell.pid("first") as u32)];
        assert!(
            job.admitted_with_prediction().0 && job.wait.is_none(),
            "the job lost its admission"
        );
    }
    settle(5);
    assert!(
        !shell.alive("first"),
        "the first job did not run to its end without Start now"
    );
    assert!(!shell.alive("second"), "the short second job did not exit");
}

/// A command held before it started has no outcome either while the room
/// does not come: after the limit it ends naming what it needs.
#[cfg(target_os = "linux")]
#[test]
fn a_held_command_whose_room_does_not_come_ends_with_the_room_and_need() {
    let (mut a, mut b, _pool) = held();
    assert!(b.waiting("job"), "the heavy command was not held");
    {
        let mut observation = b.domain.state.lock().unwrap();
        for entry in observation
            .admission
            .values_mut()
            .filter(|e| e.wait.is_some())
        {
            entry.since_ms = crate::session::unix_epoch_ms() - 61_000;
        }
    }
    settle(3);
    assert!(
        !b.alive("job"),
        "the held command stayed held with no outcome"
    );
    let notice = b.told("job");
    assert!(
        notice.contains("it still needs ") && notice.contains("are left"),
        "the notice does not explain the block: {notice:?}"
    );
    assert!(a.root_alive(), "the other workload was stopped");
}

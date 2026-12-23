use super::*;
use crate::test_temp_dir::TestTempDir;
use std::io::{BufRead as _, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A machine whose hardware description says `kind`, with cores of these sizes.
fn machine(kind: Option<&str>, sizes: &[u32]) -> TestTempDir {
    let machine = TestTempDir::new("phone-cores");
    if let Some(kind) = kind {
        std::fs::write(machine.path().join("chassis-type"), format!("{kind}\0")).unwrap();
    }
    for (core, size) in sizes.iter().enumerate() {
        let core = machine.path().join(format!("cpus/cpu{core}"));
        std::fs::create_dir_all(&core).unwrap();
        std::fs::write(core.join("cpu_capacity"), format!("{size}\n")).unwrap();
    }
    machine
}

fn chosen(kind: Option<&str>, sizes: &[u32]) -> Option<Vec<usize>> {
    let machine = machine(kind, sizes);
    let (chassis, cpus) = (
        machine.path().join("chassis-type"),
        machine.path().join("cpus"),
    );
    SpeechCores::of(&chassis, &cpus)
        .0
        .map(|cores| cores.to_vec())
}

#[test]
fn row_1409_only_a_phone_keeps_speech_to_its_small_cores() {
    let phone = [407, 407, 407, 407, 1024, 1024, 1024, 1024];
    assert_eq!(chosen(Some("handset"), &phone), Some(vec![0, 1, 2, 3]));
    // Laptops and computers also have cores of two sizes, but a fan.
    assert_eq!(chosen(Some("laptop"), &phone), None);
    assert_eq!(chosen(None, &phone), None);
    assert_eq!(chosen(Some("handset"), &[1024; 8]), None);
}

/// The cores every thread of the program may use, each kind once.
fn cores_of(pid: u32) -> Vec<Vec<usize>> {
    let mut cores: Vec<_> = std::fs::read_dir(format!("/proc/{pid}/task"))
        .unwrap()
        .filter_map(|thread| affinity(thread.ok()?.file_name().to_str()?.parse().ok()?))
        .collect();
    cores.sort();
    cores.dedup();
    cores
}

#[test]
fn row_1409_a_program_that_takes_all_cores_while_it_loads_is_held_to_its_own() {
    // As Piper does it: a little later, one thread for each core, each of which chooses its cores by itself.
    let mut program = Command::new("/usr/bin/python3")
        .args([
            "-c",
            "import os, threading, time\n\
             time.sleep(0.2)\n\
             ready = threading.Barrier(4)\n\
             every = range(os.cpu_count())\n\
             def work():\n    os.sched_setaffinity(0, every)\n    ready.wait()\n    time.sleep(60)\n\
             for _ in range(3): threading.Thread(target=work, daemon=True).start()\n\
             ready.wait()\n\
             print('loaded', flush=True)\n\
             time.sleep(60)",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let own = own_core();
    let cores = SpeechCores::only(&[own]);
    cores.hold(program.id());
    assert_eq!(cores_of(program.id()), [[own]]);
    cores.hold_while_loading(program.id());

    let mut line = String::new();
    BufReader::new(program.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let loaded = Instant::now();
    let held = loop {
        let held = cores_of(program.id());
        if held == [[own]] || loaded.elapsed() > Duration::from_secs(5) {
            break held;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    program.kill().unwrap();
    program.wait().unwrap();
    assert_eq!((line.as_str(), held), ("loaded\n", vec![vec![own]]));
}

#[test]
fn row_1409_whisper_gives_the_thread_its_cores_back() {
    let before = affinity(0).unwrap();
    let own = before[0];
    {
        let _held = SpeechCores::only(&[own]).hold_this_thread();
        assert_eq!(affinity(0).unwrap(), [own]);
        // The threads it starts are held too.
        let started = std::thread::spawn(|| affinity(0).unwrap());
        assert_eq!(started.join().unwrap(), [own]);
    }
    assert_eq!(affinity(0).unwrap(), before);
    drop(SpeechCores(None).hold_this_thread());
    assert_eq!(affinity(0).unwrap(), before);
}

#[test]
fn row_1409_a_phone_works_on_few_threads_and_on_fewer_when_it_is_warm() {
    let phone = SpeechCores::only(&[0, 1, 2, 3]);
    assert_eq!(phone.threads_at(Some(48.0)), 3);
    assert_eq!(phone.threads_at(Some(60.0)), 3);
    assert_eq!(phone.threads_at(Some(60.5)), 2);
    assert_eq!(phone.threads_at(None), 3, "it does not say how warm it is");
    assert_eq!(SpeechCores(None).threads_at(Some(90.0)), 4, "a computer");
}

#[test]
fn row_1409_on_a_phone_one_model_loads_after_the_other() {
    let phone = SpeechCores::only(&[0]);
    let first = phone.loading_turn();
    assert!(first.is_some());
    // Not held up by a phone's model, and not counted as one.
    assert!(SpeechCores(None).loading_turn().is_none());
    let (loads, seen) = std::sync::mpsc::channel();
    let second = std::thread::spawn(move || {
        let _turn = phone.loading_turn();
        loads.send(()).unwrap();
    });
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
    drop(first);
    seen.recv_timeout(Duration::from_secs(20)).unwrap();
    second.join().unwrap();
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::test_temp_dir::TestTempDir;
use std::sync::Arc;
use std::time::Instant;

/// A stand-in for the speech library. It says on how many threads and cores it loads, and hears "2 samples".
fn runtime(loads_for: &str) -> TestTempDir {
    let runtime = TestTempDir::new("parakeet");
    std::fs::write(
        runtime.path().join("numpy.py"),
        "def frombuffer(audio, dtype): return audio\n",
    )
    .unwrap();
    let library = r#"
import os, time, types
def note(line):
    with open(os.path.dirname(__file__) + "/notes", "a") as file: file.write(line + "\n")
class Stream:
    def accept_waveform(self, rate, audio): self.result = types.SimpleNamespace(text=f"{len(audio) // 4} samples")
class OfflineRecognizer:
    @staticmethod
    def from_transducer(**given):
        note(f"loads on {given['num_threads']} threads, cores {sorted(os.sched_getaffinity(0))}")
        time.sleep(LOADS_FOR)
        note("loaded")
        return OfflineRecognizer()
    def create_stream(self): return Stream()
    def decode_stream(self, stream): note(f"works on cores {sorted(os.sched_getaffinity(0))}")
"#;
    std::fs::write(
        runtime.path().join("sherpa_onnx.py"),
        library.replace("LOADS_FOR", loads_for),
    )
    .unwrap();
    runtime
}

fn notes(runtime: &TestTempDir) -> Vec<String> {
    let notes = std::fs::read_to_string(runtime.path().join("notes")).unwrap_or_default();
    notes.lines().map(str::to_owned).collect()
}

fn on_a_phone(runtime: &TestTempDir) -> (Arc<Parakeet>, usize) {
    let own = crate::phone_cores::own_core();
    let mut engine = Parakeet::new(runtime.path().to_owned());
    engine.cores = SpeechCores::only(&[own]);
    (Arc::new(engine), own)
}

#[test]
fn row_1409_a_phone_loads_the_recogniser_once_on_its_small_cores() {
    let runtime = runtime("0.3");
    let (engine, own) = on_a_phone(&runtime);
    engine.warm(Path::new("model")).unwrap();
    // It has loaded when `warm` comes back.
    let loads = format!("cores [{own}]");
    let threads = engine.cores.threads();
    assert_eq!(
        notes(&runtime),
        [
            format!("loads on {threads} threads, {loads}"),
            "loaded".into()
        ]
    );
    assert!(engine.is_loaded());
    let english = RecognitionLanguages::Only(vec!["en".into()]);
    let heard = engine.transcribe(Path::new("model"), &[0.0, 0.1], &english);
    assert_eq!(heard.map(|heard| heard.text), Ok("2 samples".into()));
    assert_eq!(notes(&runtime)[2..], [format!("works on {loads}")]);
}

#[test]
fn row_1409_a_load_ends_when_the_phone_is_used_again_and_the_next_one_works() {
    let runtime = runtime("60");
    let (engine, _) = on_a_phone(&runtime);
    engine.stop_loading();
    let started = Instant::now();
    let loads = {
        let engine = Arc::clone(&engine);
        std::thread::spawn(move || engine.warm(Path::new("model")))
    };
    while notes(&runtime).is_empty() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "it never loaded"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // Asking does not wait for it.
    assert!(!engine.is_loaded());
    engine.stop_loading();
    assert!(loads.join().unwrap().is_err());
    assert!(started.elapsed() < Duration::from_secs(30));

    let library = runtime.path().join("sherpa_onnx.py");
    let text = std::fs::read_to_string(&library).unwrap();
    std::fs::write(&library, text.replace("sleep(60)", "sleep(0)")).unwrap();
    engine.warm(Path::new("model")).unwrap();
    // Nothing loads any more, so nothing is ended.
    engine.stop_loading();
    assert!(engine.is_loaded());
}

#[test]
fn row_1409_a_load_that_waits_for_its_turn_does_not_begin_once_the_phone_is_used() {
    let runtime = runtime("0");
    let (engine, _) = on_a_phone(&runtime);
    let turn = engine.cores.loading_turn();
    let waiting = {
        let engine = Arc::clone(&engine);
        std::thread::spawn(move || engine.warm(Path::new("model")))
    };
    // It holds the place of the loaded model while it waits.
    let started = Instant::now();
    while engine.worker.try_lock().is_ok() {
        assert!(started.elapsed() < Duration::from_secs(20), "it never came");
        std::thread::sleep(Duration::from_millis(5));
    }
    engine.stop_loading();
    drop(turn);
    assert!(waiting.join().unwrap().is_err());
    assert!(notes(&runtime).is_empty(), "no program was started");
    // The next question loads it.
    engine.warm(Path::new("model")).unwrap();
    assert!(engine.is_loaded());
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn row_1974_an_interrupted_unpacking_leaves_nothing_behind() {
    use super::super::catalog::ModelSpec;

    const FILES: [&str; 4] = [
        "decoder.int8.onnx",
        "encoder.int8.onnx",
        "joiner.int8.onnx",
        "tokens.txt",
    ];
    let dir = TestTempDir::new("unpacking");
    let dir = dir.path();
    let (model, new) = (dir.join(ID), dir.join(format!("{ID}.new")));
    let interrupted = |folder: &Path| {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("encoder.int8.onnx"), "half").unwrap();
    };
    let make_parts = |names: &[&str], body: &[u8]| -> Vec<(ModelSpec, PathBuf)> {
        names
            .iter()
            .map(|name| {
                let spec = ModelSpec {
                    id: (*name).into(),
                    file_name: (*name).into(),
                    url: String::new(),
                    sha256: String::new(),
                    size_bytes: body.len() as u64,
                };
                let partial = spec.partial_path(dir);
                std::fs::write(&partial, body).unwrap();
                (spec, partial)
            })
            .collect()
    };

    // An incomplete install leaves the existing model untouched and removes staging.
    interrupted(&new);
    interrupted(&model);
    let mut bad = make_parts(&FILES[..3], b"new");
    bad[0].0.size_bytes = 99;
    let bad_refs: Vec<_> = bad.iter().map(|(s, p)| (s, p.clone())).collect();
    assert!(install_files(&bad_refs, &model).is_err());
    assert!(!new.exists());
    assert_eq!(names_in(&model), FILES[1..2]);

    // A complete four-file install atomically replaces the model with no leftovers.
    interrupted(&new);
    let good = make_parts(&FILES, b"new");
    let good_refs: Vec<_> = good.iter().map(|(s, p)| (s, p.clone())).collect();
    install_files(&good_refs, &model).unwrap();
    assert_eq!(names_in(dir), [ID]);
    assert_eq!(names_in(&model), FILES);
    assert_eq!(std::fs::read(model.join(FILES[1])).unwrap(), b"new");

    // Nobody tries again: interrupted staging dirs go on startup while .part files stay.
    std::fs::write(dir.join("encoder.int8.onnx.part"), b"partial").unwrap();
    interrupted(&new);
    interrupted(&dir.join(LIBRARY_NEW));
    clear_interrupted(dir);
    assert_eq!(names_in(dir), ["encoder.int8.onnx.part", ID]);
}

#[test]
fn row_1974_an_unpacking_ends_with_the_kernel_that_started_it() {
    let dir = TestTempDir::new("unpacking");
    let wheel = dir.path().join("wheel.part");
    // Nobody ever writes into it, so the library installer waits after creating `new`.
    let made = Command::new("/usr/bin/mkfifo").arg(&wheel).status();
    assert!(made.unwrap().success());
    let new = dir.path().join(LIBRARY_NEW);
    let mut unpacking = std::thread::spawn(move || {
        let mut unpacking = command("library").arg(&new).arg(wheel).spawn().unwrap();
        let waited = Instant::now();
        while !new.is_dir() {
            if let Some(status) = unpacking.try_wait().unwrap() {
                panic!("library helper exited before creating staging dir: {status}");
            }
            assert!(
                waited.elapsed() < Duration::from_secs(5),
                "library helper did not create staging dir"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        unpacking
    })
    .join()
    .unwrap();
    let started = Instant::now();
    let ended = loop {
        if let Some(status) = unpacking.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > Duration::from_secs(5) {
            unpacking.kill().unwrap();
            unpacking.wait().unwrap();
            panic!("it goes on alone");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&ended),
        Some(9)
    );
}

#[cfg(target_env = "gnu")]
fn private_dirty_kib(pid: u32) -> u64 {
    let smaps = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).unwrap();
    smaps
        .lines()
        .find_map(|line| {
            line.strip_prefix("Private_Dirty:")
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|value| value.parse::<u64>().ok())
        })
        .expect("Private_Dirty in smaps_rollup")
}

#[test]
#[cfg(target_env = "gnu")]
fn row_1972_a_loaded_recogniser_gives_freed_loading_memory_back_to_the_system() {
    let runtime = TestTempDir::new("parakeet-trim");
    std::fs::write(
        runtime.path().join("numpy.py"),
        "def frombuffer(audio, dtype): return audio\n",
    )
    .unwrap();
    let library = r#"
import ctypes, os, types
from pathlib import Path
def dirty_kib():
    for line in Path("/proc/self/smaps_rollup").read_text().splitlines():
        if line.startswith("Private_Dirty:"):
            return int(line.split()[1])
    raise RuntimeError("missing Private_Dirty")
class Stream:
    def accept_waveform(self, rate, audio): self.result = types.SimpleNamespace(text=f"{len(audio) // 4} samples")
class OfflineRecognizer:
    def __init__(self, sentinel):
        self._sentinel = sentinel
    @staticmethod
    def from_transducer(**given):
        libc = ctypes.CDLL(None)
        libc.malloc.argtypes = [ctypes.c_size_t]
        libc.malloc.restype = ctypes.c_void_p
        libc.memset.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_size_t]
        libc.memset.restype = ctypes.c_void_p
        libc.free.argtypes = [ctypes.c_void_p]
        # Allocate 64 MiB of heap chunks (< 128 KiB mmap threshold), pin the heap top with one live
        # chunk, then free the loading buffers so glibc retains them until malloc_trim(0) runs.
        chunks = []
        for _ in range(1024):
            ptr = libc.malloc(65536)
            assert ptr
            libc.memset(ptr, 1, 65536)
            chunks.append(ptr)
        sentinel = libc.malloc(65536)
        assert sentinel
        libc.memset(sentinel, 1, 65536)
        peak = dirty_kib()
        for ptr in chunks:
            libc.free(ptr)
        after_free = dirty_kib()
        Path(os.path.dirname(__file__), "mem.txt").write_text(f"{peak} {after_free}\n")
        return OfflineRecognizer(sentinel)
    def create_stream(self): return Stream()
    def decode_stream(self, stream): pass
"#;
    std::fs::write(runtime.path().join("sherpa_onnx.py"), library).unwrap();

    let (engine, _) = on_a_phone(&runtime);
    engine.warm(Path::new("model")).unwrap();
    let pid = engine
        .worker
        .lock()
        .unwrap()
        .as_ref()
        .expect("warm worker")
        .child
        .id();
    let recorded = std::fs::read_to_string(runtime.path().join("mem.txt")).unwrap();
    let mut parts = recorded.split_whitespace();
    let peak_kib: u64 = parts.next().unwrap().parse().unwrap();
    let after_free_kib: u64 = parts.next().unwrap().parse().unwrap();
    let after_load_kib = private_dirty_kib(pid);
    assert!(
        peak_kib >= 64 * 1024 && after_free_kib >= 64 * 1024,
        "expected glibc to retain the 64 MiB loading buffers before trim: peak={peak_kib} KiB, after_free={after_free_kib} KiB"
    );
    let reclaimed_kib = after_free_kib.saturating_sub(after_load_kib);
    assert!(
        reclaimed_kib >= 48 * 1024,
        "expected malloc_trim(0) after load to return at least 48 MiB to the OS, got {reclaimed_kib} KiB (after_free={after_free_kib} KiB, after_load={after_load_kib} KiB)"
    );

    let english = RecognitionLanguages::Only(vec!["en".into()]);
    let heard = engine.transcribe(Path::new("model"), &[0.0, 0.1], &english);
    assert_eq!(heard.map(|heard| heard.text), Ok("2 samples".into()));
}

#[test]
fn row_3219_hanging_decode_is_ended_and_next_talk_is_recognised_at_once() {
    let runtime = TestTempDir::new("parakeet-r3219-decode");
    std::fs::write(
        runtime.path().join("numpy.py"),
        "def frombuffer(audio, dtype): return audio\n",
    )
    .unwrap();
    // Stand-in recognizer: hangs forever on the first decode (recording its PID), then works on the restarted worker.
    let library = r#"
import os, time, types
from pathlib import Path
flag = Path(os.path.dirname(__file__), "hung_once")
class Stream:
    def accept_waveform(self, rate, audio): self.result = types.SimpleNamespace(text=f"{len(audio) // 4} samples")
class OfflineRecognizer:
    @staticmethod
    def from_transducer(**given):
        return OfflineRecognizer()
    def create_stream(self): return Stream()
    def decode_stream(self, stream):
        if not flag.exists():
            flag.write_text(str(os.getpid()))
            time.sleep(600)
"#;
    std::fs::write(runtime.path().join("sherpa_onnx.py"), library).unwrap();

    let own = crate::phone_cores::own_core();
    let mut engine = Parakeet::new(runtime.path().to_owned());
    engine.cores = SpeechCores::only(&[own]);
    engine.decode_timeout_override = Some(Duration::from_millis(300));
    let english = RecognitionLanguages::Only(vec!["en".into()]);

    let t0 = Instant::now();
    let first = engine
        .transcribe(Path::new("model"), &[0.0, 0.1], &english)
        .map(|h| h.text);
    assert!(
        first.is_err(),
        "hanging decode must fail with timeout, got {first:?}"
    );
    assert!(
        t0.elapsed() < Duration::from_secs(5),
        "hanging decode must end promptly instead of blocking for 60s: {:?}",
        t0.elapsed()
    );
    assert!(!engine.is_loaded(), "hung worker must be evicted from slot");
    let hung_pid: u32 = std::fs::read_to_string(runtime.path().join("hung_once"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        !Path::new(&format!("/proc/{hung_pid}")).exists(),
        "hung decode worker PID {hung_pid} must be reaped after timeout"
    );

    let t1 = Instant::now();
    let second = engine.transcribe(Path::new("model"), &[0.0, 0.1], &english);
    assert_eq!(second.map(|h| h.text), Ok("2 samples".into()));
    assert!(
        t1.elapsed() < Duration::from_secs(5),
        "next talk must be recognised at once on a fresh worker: {:?}",
        t1.elapsed()
    );
    assert!(engine.is_loaded());
}

#[test]
fn row_3219_hanging_load_is_ended_and_next_talk_recovers() {
    let runtime = TestTempDir::new("parakeet-r3219-load");
    std::fs::write(
        runtime.path().join("numpy.py"),
        "def frombuffer(audio, dtype): return audio\n",
    )
    .unwrap();
    let library = r#"
import os, time, types
from pathlib import Path
flag = Path(os.path.dirname(__file__), "hung_load")
class Stream:
    def accept_waveform(self, rate, audio): self.result = types.SimpleNamespace(text=f"{len(audio) // 4} samples")
class OfflineRecognizer:
    @staticmethod
    def from_transducer(**given):
        if not flag.exists():
            flag.write_text(str(os.getpid()))
            time.sleep(600)
        return OfflineRecognizer()
    def create_stream(self): return Stream()
    def decode_stream(self, stream): pass
"#;
    std::fs::write(runtime.path().join("sherpa_onnx.py"), library).unwrap();

    let own = crate::phone_cores::own_core();
    let mut engine = Parakeet::new(runtime.path().to_owned());
    engine.cores = SpeechCores::only(&[own]);
    engine.load_timeout = Duration::from_millis(300);
    let english = RecognitionLanguages::Only(vec!["en".into()]);

    let t0 = Instant::now();
    let first = engine
        .transcribe(Path::new("model"), &[0.0, 0.1], &english)
        .map(|h| h.text);
    assert!(
        first.is_err(),
        "hanging load must fail with timeout, got {first:?}"
    );
    assert!(
        t0.elapsed() < Duration::from_secs(5),
        "hanging load must end promptly: {:?}",
        t0.elapsed()
    );
    let hung_pid: u32 = std::fs::read_to_string(runtime.path().join("hung_load"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        !Path::new(&format!("/proc/{hung_pid}")).exists(),
        "hung load worker PID {hung_pid} must be reaped after timeout"
    );

    let second = engine.transcribe(Path::new("model"), &[0.0, 0.1], &english);
    assert_eq!(second.map(|h| h.text), Ok("2 samples".into()));
}

#[test]
fn row_3219_warm_worker_survives_spawning_thread_exit() {
    let runtime = runtime("0");
    let (engine, _) = on_a_phone(&runtime);
    let engine_for_warm = Arc::clone(&engine);
    std::thread::spawn(move || engine_for_warm.warm(Path::new("model")).unwrap())
        .join()
        .unwrap();
    // Give the kernel time to deliver any spurious PR_SET_PDEATHSIG if serve() had registered it.
    std::thread::sleep(Duration::from_millis(100));
    assert!(engine.is_loaded());
    let english = RecognitionLanguages::Only(vec!["en".into()]);
    let heard = engine.transcribe(Path::new("model"), &[0.0, 0.1], &english);
    assert_eq!(heard.map(|h| h.text), Ok("2 samples".into()));
}

#[test]
fn row_3219_decode_timeout_scales_with_audio_length() {
    let engine = Parakeet::new(PathBuf::from("runtime"));
    assert_eq!(
        engine.decode_timeout_for(2 * 16_000),
        Duration::from_secs(32)
    );
    assert_eq!(
        engine.decode_timeout_for(60 * 16_000),
        Duration::from_secs(90)
    );
    assert_eq!(
        engine.decode_timeout_for(120 * 16_000),
        Duration::from_secs(120)
    );
}

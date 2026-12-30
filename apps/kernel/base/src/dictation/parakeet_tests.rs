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
fn part3a_parakeet_context_window_skips_split_pause_segments_and_returns_word_timestamps() {
    let runtime = TestTempDir::new("parakeet-context-window");
    std::fs::write(
        runtime.path().join("numpy.py"),
        "def frombuffer(audio, dtype): return audio\n",
    )
    .unwrap();
    let library = r#"
import os, types
def note(line):
    with open(os.path.dirname(__file__) + "/calls", "a") as f:
        f.write(line + "\n")
class Stream:
    def accept_waveform(self, rate, audio):
        n = len(audio) // 4
        note(f"decode:{n}")
        self.result = types.SimpleNamespace(
            text="Set it to 1.5.",
            tokens=[" Set", " it", " to", " 1", ".", "5", "."],
            timestamps=[0.24, 0.48, 0.72, 1.12, 1.60, 2.56, 2.88],
        )
class OfflineRecognizer:
    @staticmethod
    def from_transducer(**given): return OfflineRecognizer()
    def create_stream(self): return Stream()
    def decode_stream(self, stream): pass
"#;
    std::fs::write(runtime.path().join("sherpa_onnx.py"), library).unwrap();

    let (engine, _) = on_a_phone(&runtime);
    // 3.6 s audio with a 0.7 s pause at 1.9..2.6 s (mid=2.25 s >= 1.8 s, tail=1.0 s):
    // `decode_spans_for_languages` under `Auto` splits this into 2 isolated segments, whereas
    // `transcribe_context_window` must keep it as ONE span and emit parsed word start timestamps.
    let mut samples = vec![0.0_f32; 16_000 * 36 / 10];
    for s in &mut samples[16_000 * 2 / 10..16_000 * 19 / 10] {
        *s = 0.25;
    }
    for s in &mut samples[16_000 * 26 / 10..16_000 * 35 / 10] {
        *s = 0.25;
    }
    let auto = RecognitionLanguages::Auto;
    assert_eq!(
        decode_spans_for_languages(&samples, &auto).len(),
        2,
        "whole multilingual decode splits this 3.6 s recording across the 0.7 s pause"
    );

    let heard = engine
        .transcribe_context_window(Path::new("model"), &samples, &auto, &[])
        .unwrap();
    assert_eq!(heard.text, "Set it to 1.5.");
    assert_eq!(
        heard
            .words
            .iter()
            .map(|w| (w.text.as_str(), (w.start_secs * 100.0).round() as i32))
            .collect::<Vec<_>>(),
        vec![("Set", 24), ("it", 48), ("to", 72), ("1.5.", 112)],
        "subword tokens must group into whitespace words carrying each word's start timestamp"
    );
    let calls = std::fs::read_to_string(runtime.path().join("calls")).unwrap();
    assert_eq!(
        calls.lines().count(),
        1,
        "transcribe_context_window must run ONE single decode without re-splitting internal pauses"
    );
}

#[test]
fn part3a_parakeet_context_window_bounds_long_pause_free_audio_with_overlap_and_zero_doubled_words()
{
    let runtime = TestTempDir::new("parakeet-long-bounded");
    std::fs::write(
        runtime.path().join("numpy.py"),
        "def frombuffer(audio, dtype): return audio\n",
    )
    .unwrap();
    let library = r#"
import os, types
def note(line):
    with open(os.path.dirname(__file__) + "/calls", "a") as f:
        f.write(line + "\n")
class Stream:
    idx = 0
    replies = [
        ("alpha beta gamma delta epsilon", [" alpha", " beta", " gamma", " delta", " epsilon"], [1.0, 5.0, 10.0, 18.2, 19.0]),
        ("delta epsilon zeta eta theta", [" delta", " epsilon", " zeta", " eta", " theta"], [0.2, 1.0, 8.0, 18.3, 19.1]),
        ("eta theta iota kappa", [" eta", " theta", " iota", " kappa"], [0.3, 1.1, 3.0, 5.0]),
    ]
    def accept_waveform(self, rate, audio):
        n = len(audio) // 4
        note(f"decode:{n}")
        text, tokens, ts = Stream.replies[Stream.idx]
        Stream.idx += 1
        self.result = types.SimpleNamespace(text=text, tokens=tokens, timestamps=ts)
class OfflineRecognizer:
    @staticmethod
    def from_transducer(**given): return OfflineRecognizer()
    def create_stream(self): return Stream()
    def decode_stream(self, stream): pass
"#;
    std::fs::write(runtime.path().join("sherpa_onnx.py"), library).unwrap();

    let (engine, _) = on_a_phone(&runtime);
    // 42 s of pause-free speech (> 20 s MAX_CONTEXT_WINDOW_SPAN_SAMPLES): must split into 3
    // bounded <= 20 s overlapped chunks (0..20 s, 18..38 s, 36..42 s) with zero doubled words.
    let samples = vec![0.2_f32; 16_000 * 42];
    let heard = engine
        .transcribe_context_window(
            Path::new("model"),
            &samples,
            &RecognitionLanguages::Auto,
            &[],
        )
        .unwrap();
    assert_eq!(
        heard.text,
        "alpha beta gamma delta epsilon zeta eta theta iota kappa"
    );
    let word_texts: Vec<&str> = heard.words.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(
        word_texts,
        vec!["alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota", "kappa"],
        "heard.words must contain each word exactly once (no duplicate epsilon@19.0 or theta@37.1)"
    );
    assert!(
        heard
            .words
            .windows(2)
            .all(|pair| pair[0].start_secs < pair[1].start_secs),
        "heard.words timestamps must strictly rise: {:?}",
        heard.words
    );
    let calls: Vec<usize> = std::fs::read_to_string(runtime.path().join("calls"))
        .unwrap()
        .lines()
        .map(|l| l.strip_prefix("decode:").unwrap().parse::<usize>().unwrap())
        .collect();
    assert_eq!(calls, vec![20 * 16_000, 20 * 16_000, 6 * 16_000]);
    assert!(
        calls.iter().all(|&n| n <= MAX_CONTEXT_WINDOW_SPAN_SAMPLES),
        "every Conformer encoder call must stay <= 20 s to keep memory flat"
    );
}

#[test]
fn part3a_merge_overlapped_timed_words_handles_midpoint_jitter_real_repeats_and_disjoint_seams() {
    let w = |text: &str, start_secs: f32| TimedWord {
        text: text.into(),
        start_secs,
    };

    // 1. Word start jitters forward across midpoint 19.0 s (18.92 -> 19.06): kept once, never doubled.
    let mut jitter_fwd = vec![w("delta", 18.20), w("epsilon", 18.92)];
    merge_overlapped_timed_words(
        &mut jitter_fwd,
        vec![w("delta", 18.22), w("epsilon", 19.06), w("zeta", 20.10)],
        18.0,
        20.0,
    );
    assert_eq!(
        jitter_fwd
            .iter()
            .map(|x| x.text.as_str())
            .collect::<Vec<_>>(),
        vec!["delta", "epsilon", "zeta"]
    );
    assert!(jitter_fwd
        .windows(2)
        .all(|p| p[0].start_secs <= p[1].start_secs));

    // 2. Word start jitters backward across midpoint 19.0 s (19.06 -> 18.92): kept once, never dropped.
    let mut jitter_back = vec![w("delta", 18.20), w("epsilon", 19.06)];
    merge_overlapped_timed_words(
        &mut jitter_back,
        vec![w("delta", 18.22), w("epsilon", 18.92), w("zeta", 20.10)],
        18.0,
        20.0,
    );
    assert_eq!(
        jitter_back
            .iter()
            .map(|x| x.text.as_str())
            .collect::<Vec<_>>(),
        vec!["delta", "epsilon", "zeta"]
    );

    // 3. Genuine spoken repeats ("no no" and "7 7") straddling midpoint 19.0 s: both kept!
    let mut repeat_no = vec![
        w("said", 18.20),
        w("no", 18.80),
        w("no", 19.15),
        w("stop", 19.70),
    ];
    merge_overlapped_timed_words(
        &mut repeat_no,
        vec![
            w("said", 18.22),
            w("no", 18.84),
            w("no", 19.18),
            w("stop", 19.72),
            w("now", 20.30),
        ],
        18.0,
        20.0,
    );
    assert_eq!(
        repeat_no
            .iter()
            .map(|x| x.text.as_str())
            .collect::<Vec<_>>(),
        vec!["said", "no", "no", "stop", "now"]
    );

    let mut repeat_seven = vec![w("code", 18.40), w("7", 18.90), w("7", 19.30)];
    merge_overlapped_timed_words(
        &mut repeat_seven,
        vec![w("7", 19.04), w("7", 19.32), w("done", 19.80)],
        18.0,
        20.0,
    );
    assert_eq!(
        repeat_seven
            .iter()
            .map(|x| x.text.as_str())
            .collect::<Vec<_>>(),
        vec!["code", "7", "7", "done"]
    );

    // 4. Disjoint wording across seam (0 matching tokens): both sides cut at exact midpoint 19.0 s.
    let mut disjoint = vec![w("before", 18.50), w("dropped", 19.20)];
    merge_overlapped_timed_words(
        &mut disjoint,
        vec![w("ignored", 18.60), w("after", 19.30)],
        18.0,
        20.0,
    );
    assert_eq!(
        disjoint.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(),
        vec!["before", "after"]
    );
}

#[test]
fn part3a_42s_pause_free_piece_after_earlier_piece_shows_each_word_once_end_to_end() {
    use super::super::streaming::StreamingPartialTracker;

    let runtime = TestTempDir::new("parakeet-42s-after-piece");
    std::fs::write(
        runtime.path().join("numpy.py"),
        "def frombuffer(audio, dtype): return audio\n",
    )
    .unwrap();
    // Pass 0 (piece 1, 2.0 s): "Intro clause."
    // Pass 1..3 ([piece 1 (2.0 s) + 42.0 s pause-free piece 2] = 44.0 s -> 3 chunks: 0..20, 18..38, 36..44):
    // Includes jittered boundary word ("epsilon" at 18.92 vs 19.06) and intentional "no no" / "7 7".
    let library = r#"
import types
class Stream:
    idx = 0
    replies = [
        ("Intro clause.", [" Intro", " clause", "."], [0.20, 0.80, 1.30]),
        (
            "Intro clause. alpha beta no no epsilon",
            [" Intro", " clause", ".", " alpha", " beta", " no", " no", " epsilon"],
            [0.20, 0.80, 1.30, 3.00, 10.00, 18.40, 18.70, 18.92],
        ),
        (
            "no no epsilon zeta 7 7 theta",
            [" no", " no", " epsilon", " zeta", " 7", " 7", " theta"],
            [0.42, 0.72, 1.06, 8.00, 18.40, 18.75, 19.10],
        ),
        (
            "7 7 theta iota kappa.",
            [" 7", " 7", " theta", " iota", " kappa", "."],
            [0.42, 0.77, 1.12, 3.00, 5.50, 6.00],
        ),
    ]
    def accept_waveform(self, rate, audio):
        text, tokens, ts = Stream.replies[Stream.idx]
        Stream.idx += 1
        self.result = types.SimpleNamespace(text=text, tokens=tokens, timestamps=ts)
class OfflineRecognizer:
    @staticmethod
    def from_transducer(**given): return OfflineRecognizer()
    def create_stream(self): return Stream()
    def decode_stream(self, stream): pass
"#;
    std::fs::write(runtime.path().join("sherpa_onnx.py"), library).unwrap();

    let (engine, _) = on_a_phone(&runtime);
    let mut tracker = StreamingPartialTracker::new();
    let p1_pcm = vec![1u8; 16_000 * 2 * 2]; // 2.0 s
    let p2_pcm = vec![2u8; 16_000 * 2 * 42]; // 42.0 s without pause

    // Piece 1 decoded and held provisionally.
    let samples1 = vec![0.2_f32; 16_000 * 2];
    let heard1 = engine
        .transcribe_context_window(
            Path::new("model"),
            &samples1,
            &RecognitionLanguages::Auto,
            &[],
        )
        .unwrap();
    let h1 = tracker.record_context_piece(
        "u1",
        "up-42s",
        1,
        p1_pcm.len() as u64,
        p1_pcm.len() as u64,
        0,
        false,
        &p1_pcm,
        &heard1.text,
        &heard1.words,
        false,
        "en",
        |raw| raw.to_owned(),
    );
    assert_eq!(h1.text, "Intro clause");
    assert_eq!(h1.stable_prefix, "");

    // Piece 2 (42 s pause-free) decoded together with piece 1 context (2 s -> 44 s total),
    // then split by `split_context_decode` via `heard2.words`.
    let ctx = tracker.provisional_context("u1", "up-42s", 1);
    assert_eq!(ctx.pcm.len(), p1_pcm.len());
    assert!(!ctx.sliced);
    let samples12 = vec![0.2_f32; 16_000 * 44];
    let heard2 = engine
        .transcribe_context_window(
            Path::new("model"),
            &samples12,
            &RecognitionLanguages::Auto,
            &[],
        )
        .unwrap();
    let h2 = tracker.record_context_piece(
        "u1",
        "up-42s",
        1,
        (p1_pcm.len() + p2_pcm.len()) as u64,
        (p1_pcm.len() + p2_pcm.len()) as u64,
        ctx.pcm.len(),
        ctx.sliced,
        &p2_pcm,
        &heard2.text,
        &heard2.words,
        false,
        "en",
        |raw| raw.to_owned(),
    );
    assert_eq!(h2.stable_prefix, "Intro clause.");
    assert_eq!(
        h2.text,
        "Intro clause. alpha beta no no epsilon zeta 7 7 theta iota kappa",
        "42 s pause-free piece after an earlier piece must show each word once while preserving real repeats"
    );
    let taken = tracker.take_committed("u1", "up-42s", 1).unwrap();
    assert_eq!(taken.confirmed_raw_text, "Intro clause.");
    assert_eq!(
        taken.provisional_raw_text,
        "alpha beta no no epsilon zeta 7 7 theta iota kappa."
    );
}

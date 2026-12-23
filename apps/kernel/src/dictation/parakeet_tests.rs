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

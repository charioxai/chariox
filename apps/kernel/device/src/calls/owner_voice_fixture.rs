use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use zeroize::Zeroizing;

use super::owner_voice::{OwnerVoice, VoiceModel};
use crate::voice::catalog::FileSpec;

/// Tells voices apart by loudness: quiet speech is one person, loud speech another.
#[derive(Default)]
pub struct FakeModel {
    /// How often it was made ready or used.
    pub loaded: AtomicUsize,
    pub released: AtomicUsize,
}

pub fn voice_of(loud: bool) -> Vec<f32> {
    let mut vector: Vec<f32> = (0..192)
        .map(|i| {
            if (i % 2 == 0) == loud {
                0.1 + i as f32 / 1000.0
            } else {
                0.0
            }
        })
        .collect();
    let length = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    vector.iter_mut().for_each(|v| *v /= length);
    vector
}

impl VoiceModel for FakeModel {
    fn prepare(&self, model: &Path) {
        assert!(model.is_file());
        self.loaded.fetch_add(1, Ordering::SeqCst);
    }

    fn vector(
        &self,
        model: &Path,
        speech: &[f32],
        _microphone: bool,
    ) -> Result<Zeroizing<Vec<f32>>, String> {
        assert!(model.is_file());
        self.loaded.fetch_add(1, Ordering::SeqCst);
        let peak = speech.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
        Ok(Zeroizing::new(voice_of(peak > 0.5)))
    }

    fn release(&self) {
        self.released.fetch_add(1, Ordering::SeqCst);
    }
}

pub fn speech(seconds: usize, loud: bool) -> Vec<u8> {
    let peak = if loud { 0.9 } else { 0.3 };
    (0..seconds * 16_000)
        .flat_map(|i| (((i as f32 * 0.1).sin() * peak * 32767.0) as i16).to_le_bytes())
        .collect()
}

/// The voice service of a test kernel. It never downloads: `put_model` places its small model file.
pub fn test_service(state: &Path) -> (Arc<OwnerVoice>, Arc<FakeModel>) {
    let model = Arc::new(FakeModel::default());
    let file = FileSpec {
        file_name: "model.onnx".into(),
        url: "http://127.0.0.1:9/never".into(),
        sha256: "0".repeat(64),
        size_bytes: 5,
    };
    (OwnerVoice::with_model(state, model.clone(), file), model)
}

pub fn put_model(state: &Path) {
    std::fs::create_dir_all(state.join("owner-voice")).unwrap();
    std::fs::write(state.join("owner-voice/model.onnx"), b"model").unwrap();
}

/// How the saved print looks inside any file.
pub struct PrintMarks {
    pub call: Vec<f32>,
    /// The digits that three of its numbers keep in every text form: a log line writes them longer than the print does.
    pub text: Vec<String>,
    pub raw: Vec<u8>,
}

pub fn marks_of_print(state: &Path) -> PrintMarks {
    let prints = std::fs::read_dir(state.join("owner-voice/prints")).unwrap();
    let saved: Vec<PathBuf> = prints.map(|entry| entry.unwrap().path()).collect();
    assert_eq!(saved.len(), 1);
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&saved[0]).unwrap()).unwrap();
    let call: Vec<f32> = serde_json::from_value(saved["call"].clone()).unwrap();
    let common = |number: &f32| {
        let (short, long) = (number.to_string(), f64::from(*number).to_string());
        let same = short.bytes().zip(long.bytes()).take_while(|(a, b)| a == b);
        let same = same.count();
        (same >= 8).then(|| short[..same].to_owned())
    };
    let text: Vec<String> = call.iter().filter_map(common).take(3).collect();
    assert_eq!(text.len(), 3);
    let raw = call[..4].iter().flat_map(|v| v.to_le_bytes()).collect();
    PrintMarks { call, text, raw }
}

/// Every file below `root` that holds the print, as text or as raw numbers.
pub fn files_with_print(root: &Path, marks: &PrintMarks) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut open = vec![root.to_path_buf()];
    while let Some(dir) = open.pop() {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                open.push(entry.path());
            } else if kind.is_file() {
                let bytes = std::fs::read(entry.path()).unwrap();
                let holds = |part: &[u8]| bytes.windows(part.len()).any(|w| w == part);
                if marks.text.iter().all(|part| holds(part.as_bytes())) || holds(&marks.raw) {
                    found.push(entry.path());
                }
            }
        }
    }
    found
}

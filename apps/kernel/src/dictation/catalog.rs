//! What the kernel downloads for speech, pinned by size and SHA-256.
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModelSpec {
    pub id: String,
    pub file_name: String,
    pub url: String,
    pub sha256: String,
    pub size_bytes: u64,
}

impl ModelSpec {
    /// whisper.cpp `base` multilingual, 5-bit quantized: about 57 MiB, clearly better
    /// than `tiny` on Spanish at roughly twice the time (see docs/DICTATION.md).
    /// The URL names an immutable revision of the upstream model repository.
    pub(crate) fn pinned() -> Self {
        Self {
            id: "whisper-base-q5_1".to_string(),
            file_name: "ggml-base-q5_1.bin".to_string(),
            url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-base-q5_1.bin".to_string(),
            sha256: "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898".to_string(),
            size_bytes: 59_707_625,
        }
    }

    /// Directory summary spec for Parakeet TDT 0.6B v3 int8; the four individually pinned files come from
    /// [`Self::parakeet_files`].
    pub(crate) fn parakeet() -> Self {
        let size_bytes = Self::parakeet_files()
            .iter()
            .map(|part| part.size_bytes)
            .sum();
        Self {
            id: super::parakeet::ID.into(),
            file_name: super::parakeet::ID.into(),
            url: String::new(),
            sha256: String::new(),
            size_bytes,
        }
    }

    /// NVIDIA Parakeet TDT 0.6B v3 int8 (CC BY 4.0) from an immutable Hugging Face commit of the publisher's
    /// repository (`47ae16ffe8296c615b38407145d645adf5f9e8c0`), each file pinned by size and SHA-256 (row 2435).
    pub(crate) fn parakeet_files() -> Vec<Self> {
        const BASE: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/47ae16ffe8296c615b38407145d645adf5f9e8c0";
        [
            (
                "encoder.int8.onnx",
                "269c3819b33395c9a85b68afa6378d76cb52ccb2f38cb9e657285c23e0a1ebe8",
                653_312_901,
            ),
            (
                "decoder.int8.onnx",
                "0222a86147299d4dee90edf95b6d13827edb42ad8b7c9cf0b2582f030937c0b5",
                11_845_274,
            ),
            (
                "joiner.int8.onnx",
                "cbd02f3696e9944970111fb439d9c3fd365a80374565f13f2b9c7007d253fc98",
                6_355_277,
            ),
            (
                "tokens.txt",
                "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
                93_939,
            ),
        ]
        .map(|(file_name, sha256, size_bytes)| Self {
            id: file_name.into(),
            file_name: file_name.into(),
            url: format!("{BASE}/{file_name}"),
            sha256: sha256.into(),
            size_bytes,
        })
        .into()
    }

    /// The packages the phone's speech programs need, for Python 3.13 on a 64-bit Arm phone: sherpa-onnx 2.0.4
    /// (Apache-2.0) and NumPy (BSD-3-Clause).
    pub(crate) fn speech_library() -> Vec<Self> {
        const FILES: &str = "https://files.pythonhosted.org/packages";
        [
            (
                "sherpa_onnx-2.0.4-cp313-cp313-manylinux2014_aarch64.manylinux_2_17_aarch64.whl",
                "1d/98/85fec18177d519e7a78f5dfea45455334785c65a99017c4231559c0aaac4",
                "e6d37cbc0c68f944e22dd920b26dcabf7a83c395ed05d99165c06ab8c1fc83e8",
                4_901_122,
            ),
            (
                "sherpa_onnx_core-2.0.4-py3-none-manylinux2014_aarch64.whl",
                "5a/70/2f2e7e829a55e445dd63ab1833e4fdb7853f22eb35d165dff7175356ffec",
                "a3660eb06de68740740877fc9362ef871f2ea37f9bc4b9daf1b6309f5ede54a0",
                14_456_127,
            ),
            (
                "numpy-2.5.5-cp313-cp313-manylinux_2_27_aarch64.manylinux_2_28_aarch64.whl",
                "57/06/de83b859944409bb9058bc6110581a3d7fc1f54d6df1222744911d7f6b19",
                "ae2b8285d0b4eed24739c3ca9ec0fa424a0247489c01e1d5fe2815a599e11d33",
                15_278_148,
            ),
        ]
        .map(|(file_name, folder, sha256, size_bytes)| Self {
            id: file_name.into(),
            file_name: file_name.into(),
            url: format!("{FILES}/{folder}/{file_name}"),
            sha256: sha256.into(),
            size_bytes,
        })
        .into()
    }

    pub(crate) fn path(&self, dir: &Path) -> PathBuf {
        dir.join(&self.file_name)
    }

    pub(crate) fn partial_path(&self, dir: &Path) -> PathBuf {
        dir.join(format!("{}.part", self.file_name))
    }
}

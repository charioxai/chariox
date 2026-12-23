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

    pub(crate) fn parakeet() -> Self {
        Self {
            id: super::parakeet::ID.into(),
            file_name: super::parakeet::ID.into(),
            url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2".into(),
            sha256: "a2bc508667e1016024d4a335627c1f3d866a0b9e70a2279fed299b18e756e3d1".into(),
            size_bytes: 488_251_891,
        }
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

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Pinned out-of-process local voice runtime archives and Public Domain voice models.
//!
//! All entries pin immutable upstream revisions by exact byte size and SHA-256.
//! Piper runs strictly out-of-process for licence isolation (`libespeak-ng` is
//! GPL-3.0-or-later) and only Public Domain voices are catalogued.
use std::path::{Path, PathBuf};

/// A single pinned downloadable file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSpec {
    pub file_name: String,
    pub url: String,
    pub sha256: String,
    pub size_bytes: u64,
}

impl FileSpec {
    pub fn partial_path(&self, dir: &Path) -> PathBuf {
        dir.join(format!("{}.part", self.file_name))
    }
}

/// How the downloaded out-of-process voice runtime binary is invoked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeKind {
    /// Standalone `rhasspy/piper --json-input` process (Linux x86_64/aarch64 and phone).
    Piper,
    /// Standalone `sherpa-onnx-offline-tts` process paired with `espeak-ng-data` (macOS).
    SherpaOnnx,
}

/// Pinned standalone out-of-process TTS runtime archive(s) for one host OS/architecture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSpec {
    pub id: String,
    pub kind: RuntimeKind,
    pub archive: FileSpec,
    /// Optional companion archive extracted alongside `archive` (e.g. `espeak-ng-data.tar.bz2`).
    pub extra_archive: Option<FileSpec>,
    pub executable_relpath: String,
    pub library_relpath: String,
    pub data_dir_relpath: Option<String>,
}

fn espeak_ng_data_archive() -> FileSpec {
    FileSpec {
        file_name: "espeak-ng-data.tar.bz2".to_string(),
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/espeak-ng-data.tar.bz2".to_string(),
        sha256: "4135ccf82e1f40613491c0874d4945ae9e9c7840933d8e25a6f9e003d9ebf533".to_string(),
        size_bytes: 7_252_012,
    }
}

impl RuntimeSpec {
    /// Returns the pinned out-of-process voice runtime archive(s) for `(os, arch)`.
    ///
    /// Linux uses `rhasspy/piper` `2023.11.14-2`; macOS uses native `k2-fsa/sherpa-onnx`
    /// `v1.13.8` (`sherpa-onnx-offline-tts`) + `espeak-ng-data.tar.bz2` because upstream
    /// `piper_macos_aarch64.tar.gz` ships an `x86_64` binary without its required dylibs
    /// (row 2203). Both run strictly out-of-process and are never linked into `chariox-kernel`.
    pub fn for_target(os: &str, arch: &str) -> Option<Self> {
        match (os, arch) {
            ("linux", "x86_64") => Some(Self {
                id: "piper-2023.11.14-2-linux-x86_64".to_string(),
                kind: RuntimeKind::Piper,
                archive: FileSpec {
                    file_name: "piper_linux_x86_64.tar.gz".to_string(),
                    url: "https://github.com/rhasspy/piper/releases/download/2023.11.14-2/piper_linux_x86_64.tar.gz".to_string(),
                    sha256: "a50cb45f355b7af1f6d758c1b360717877ba0a398cc8cbe6d2a7a3a26e225992".to_string(),
                    size_bytes: 26_460_462,
                },
                extra_archive: None,
                executable_relpath: "piper/piper".to_string(),
                library_relpath: "piper".to_string(),
                data_dir_relpath: None,
            }),
            ("linux", "aarch64") => Some(Self {
                id: "piper-2023.11.14-2-linux-aarch64".to_string(),
                kind: RuntimeKind::Piper,
                archive: FileSpec {
                    file_name: "piper_linux_aarch64.tar.gz".to_string(),
                    url: "https://github.com/rhasspy/piper/releases/download/2023.11.14-2/piper_linux_aarch64.tar.gz".to_string(),
                    sha256: "fea0fd2d87c54dbc7078d0f878289f404bd4d6eea6e7444a77835d1537ab88eb".to_string(),
                    size_bytes: 26_004_717,
                },
                extra_archive: None,
                executable_relpath: "piper/piper".to_string(),
                library_relpath: "piper".to_string(),
                data_dir_relpath: None,
            }),
            ("macos", "aarch64") => Some(Self {
                id: "sherpa-onnx-v1.13.8-osx-arm64".to_string(),
                kind: RuntimeKind::SherpaOnnx,
                archive: FileSpec {
                    file_name: "sherpa-onnx-v1.13.8-osx-arm64-shared.tar.bz2".to_string(),
                    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/v1.13.8/sherpa-onnx-v1.13.8-osx-arm64-shared.tar.bz2".to_string(),
                    sha256: "b10e5c7e2c30ea03de9c442655d14860d9edc475c6251d58a8f5f06e913a1d56".to_string(),
                    size_bytes: 20_314_448,
                },
                extra_archive: Some(espeak_ng_data_archive()),
                executable_relpath: "sherpa-onnx-v1.13.8-osx-arm64-shared/bin/sherpa-onnx-offline-tts".to_string(),
                library_relpath: "sherpa-onnx-v1.13.8-osx-arm64-shared/lib".to_string(),
                data_dir_relpath: Some("espeak-ng-data".to_string()),
            }),
            ("macos", "x86_64") => Some(Self {
                id: "sherpa-onnx-v1.13.8-osx-x64".to_string(),
                kind: RuntimeKind::SherpaOnnx,
                archive: FileSpec {
                    file_name: "sherpa-onnx-v1.13.8-osx-x64-shared.tar.bz2".to_string(),
                    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/v1.13.8/sherpa-onnx-v1.13.8-osx-x64-shared.tar.bz2".to_string(),
                    sha256: "54aad64acee9d2d596535a6080d6f22602a720af5460e1d50461b1e1b06bee40".to_string(),
                    size_bytes: 22_846_038,
                },
                extra_archive: Some(espeak_ng_data_archive()),
                executable_relpath: "sherpa-onnx-v1.13.8-osx-x64-shared/bin/sherpa-onnx-offline-tts".to_string(),
                library_relpath: "sherpa-onnx-v1.13.8-osx-x64-shared/lib".to_string(),
                data_dir_relpath: Some("espeak-ng-data".to_string()),
            }),
            _ => None,
        }
    }

    /// Returns the pinned runtime for the current host platform, if supported.
    pub fn for_host() -> Option<Self> {
        Self::for_target(std::env::consts::OS, std::env::consts::ARCH)
    }

    pub fn total_size_bytes(&self) -> u64 {
        self.archive.size_bytes
            + self
                .extra_archive
                .as_ref()
                .map_or(0, |extra| extra.size_bytes)
    }

    pub fn runtime_dir(dir: &Path) -> PathBuf {
        dir.join("runtime")
    }

    pub fn executable_path(&self, dir: &Path) -> PathBuf {
        Self::runtime_dir(dir).join(&self.executable_relpath)
    }

    pub fn library_dir(&self, dir: &Path) -> PathBuf {
        Self::runtime_dir(dir).join(&self.library_relpath)
    }

    pub fn data_dir_path(&self, dir: &Path) -> Option<PathBuf> {
        self.data_dir_relpath
            .as_ref()
            .map(|rel| Self::runtime_dir(dir).join(rel))
    }

    pub fn installed_marker_path(dir: &Path) -> PathBuf {
        Self::runtime_dir(dir).join(".installed-sha256")
    }

    pub fn installed_marker_value(&self) -> String {
        match &self.extra_archive {
            Some(extra) => format!("{}+{}", self.archive.sha256, extra.sha256),
            None => self.archive.sha256.clone(),
        }
    }

    /// Returns whether the runtime (and any companion data archive) has been verified and extracted cleanly.
    pub fn is_installed(&self, dir: &Path) -> bool {
        if !self.executable_path(dir).is_file() {
            return false;
        }
        if let Some(data_dir) = self.data_dir_path(dir) {
            if !data_dir.is_dir() {
                return false;
            }
        }
        std::fs::read_to_string(Self::installed_marker_path(dir))
            .is_ok_and(|marker| marker.trim() == self.installed_marker_value())
    }
}

/// Pinned Public Domain Piper voice model (`.onnx` weights + `.onnx.json` config).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceSpec {
    pub id: String,
    pub language: String,
    pub sample_rate_hz: u32,
    pub model: FileSpec,
    pub config: FileSpec,
}

impl VoiceSpec {
    /// Default English voice (`en_US-ljspeech-medium`, Public Domain, 22,050 Hz).
    pub fn default_en() -> Self {
        Self {
            id: "en_US-ljspeech-medium".to_string(),
            language: "en".to_string(),
            sample_rate_hz: 22_050,
            model: FileSpec {
                file_name: "en_US-ljspeech-medium.onnx".to_string(),
                url: "https://huggingface.co/rhasspy/piper-voices/resolve/0e65c26a78e9a841beb05f417d0240aca74d38cb/en/en_US/ljspeech/medium/en_US-ljspeech-medium.onnx".to_string(),
                sha256: "6f52a751e2349abe7a76735eb09dc1875298c77ea2342ffd2fef79ff81b87f22".to_string(),
                size_bytes: 63_531_379,
            },
            config: FileSpec {
                file_name: "en_US-ljspeech-medium.onnx.json".to_string(),
                url: "https://huggingface.co/rhasspy/piper-voices/resolve/0e65c26a78e9a841beb05f417d0240aca74d38cb/en/en_US/ljspeech/medium/en_US-ljspeech-medium.onnx.json".to_string(),
                sha256: "141d612cc0a95ed7efc1ca936b845c2364967f2e9217c5dbfcf69fc4d6c65860".to_string(),
                size_bytes: 4_972,
            },
        }
    }

    /// Spanish voice (`es_ES-carlfm-x_low`, Public Domain, 16,000 Hz).
    pub fn default_es() -> Self {
        Self {
            id: "es_ES-carlfm-x_low".to_string(),
            language: "es".to_string(),
            sample_rate_hz: 16_000,
            model: FileSpec {
                file_name: "es_ES-carlfm-x_low.onnx".to_string(),
                url: "https://huggingface.co/rhasspy/piper-voices/resolve/0e65c26a78e9a841beb05f417d0240aca74d38cb/es/es_ES/carlfm/x_low/es_ES-carlfm-x_low.onnx".to_string(),
                sha256: "d69677323a907cd4963f42b29c20a98b5d6bfa7f3e64df339915e4650c00d125".to_string(),
                size_bytes: 28_130_791,
            },
            config: FileSpec {
                file_name: "es_ES-carlfm-x_low.onnx.json".to_string(),
                url: "https://huggingface.co/rhasspy/piper-voices/resolve/0e65c26a78e9a841beb05f417d0240aca74d38cb/es/es_ES/carlfm/x_low/es_ES-carlfm-x_low.onnx.json".to_string(),
                sha256: "d9bdfa9ff01eb2bc9e62e7d2593939d1e4c4d8eb7cf75f972731539d12399966".to_string(),
                size_bytes: 4_159,
            },
        }
    }

    pub fn model_path(&self, dir: &Path) -> PathBuf {
        dir.join(&self.model.file_name)
    }

    pub fn config_path(&self, dir: &Path) -> PathBuf {
        dir.join(&self.config.file_name)
    }

    pub fn total_size_bytes(&self) -> u64 {
        self.model.size_bytes + self.config.size_bytes
    }

    pub fn is_installed(&self, dir: &Path) -> bool {
        let model_ok = std::fs::metadata(self.model_path(dir))
            .is_ok_and(|meta| meta.len() == self.model.size_bytes);
        let config_ok = std::fs::metadata(self.config_path(dir))
            .is_ok_and(|meta| meta.len() == self.config.size_bytes);
        model_ok && config_ok
    }
}

/// Catalog of the pinned local runtime and Public Domain voices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceCatalog {
    pub runtime: Option<RuntimeSpec>,
    pub voices: Vec<VoiceSpec>,
}

impl VoiceCatalog {
    pub fn pinned() -> Self {
        Self {
            runtime: RuntimeSpec::for_host(),
            voices: vec![VoiceSpec::default_en(), VoiceSpec::default_es()],
        }
    }

    pub fn resolve_voice(&self, voice_id: Option<&str>, language: Option<&str>) -> VoiceSpec {
        if let Some(id) = voice_id {
            if let Some(found) = self.voices.iter().find(|voice| voice.id == id) {
                return found.clone();
            }
        }
        if let Some(lang) = language {
            if let Some(found) = self.voices.iter().find(|voice| voice.language == lang) {
                return found.clone();
            }
        }
        self.voices
            .first()
            .cloned()
            .unwrap_or_else(VoiceSpec::default_en)
    }
}

//! Pinned Piper runtime archives and Public Domain voice models.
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

/// Pinned standalone Piper runtime archive for one host OS/architecture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSpec {
    pub id: String,
    pub archive: FileSpec,
    pub executable_relpath: String,
    pub library_relpath: String,
}

impl RuntimeSpec {
    /// Returns the pinned `rhasspy/piper` release `2023.11.14-2` archive for `(os, arch)`.
    pub fn for_target(os: &str, arch: &str) -> Option<Self> {
        let (id, file_name, url, size_bytes, sha256) = match (os, arch) {
            (
                "linux",
                "x86_64",
            ) => (
                "piper-2023.11.14-2-linux-x86_64",
                "piper_linux_x86_64.tar.gz",
                "https://github.com/rhasspy/piper/releases/download/2023.11.14-2/piper_linux_x86_64.tar.gz",
                26_460_462,
                "a50cb45f355b7af1f6d758c1b360717877ba0a398cc8cbe6d2a7a3a26e225992",
            ),
            (
                "linux",
                "aarch64",
            ) => (
                "piper-2023.11.14-2-linux-aarch64",
                "piper_linux_aarch64.tar.gz",
                "https://github.com/rhasspy/piper/releases/download/2023.11.14-2/piper_linux_aarch64.tar.gz",
                26_004_717,
                "fea0fd2d87c54dbc7078d0f878289f404bd4d6eea6e7444a77835d1537ab88eb",
            ),
            (
                "macos",
                "aarch64",
            ) => (
                "piper-2023.11.14-2-macos-aarch64",
                "piper_macos_aarch64.tar.gz",
                "https://github.com/rhasspy/piper/releases/download/2023.11.14-2/piper_macos_aarch64.tar.gz",
                19_146_957,
                "6b1eb03b3735946cb35216e063e7eebcc33a6bbf5dd96ec0217959bf1cdcb0cc",
            ),
            (
                "macos",
                "x86_64",
            ) => (
                "piper-2023.11.14-2-macos-x64",
                "piper_macos_x64.tar.gz",
                "https://github.com/rhasspy/piper/releases/download/2023.11.14-2/piper_macos_x64.tar.gz",
                19_146_927,
                "ced85c0a3df13945b1e623b878a48fdc2854d5c485b4b67f62857cf551deaf8b",
            ),
            _ => return None,
        };
        Some(Self {
            id: id.to_string(),
            archive: FileSpec {
                file_name: file_name.to_string(),
                url: url.to_string(),
                sha256: sha256.to_string(),
                size_bytes,
            },
            executable_relpath: "piper/piper".to_string(),
            library_relpath: "piper".to_string(),
        })
    }

    /// Returns the pinned Piper runtime for the current host platform, if supported.
    pub fn for_host() -> Option<Self> {
        Self::for_target(std::env::consts::OS, std::env::consts::ARCH)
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

    pub fn installed_marker_path(dir: &Path) -> PathBuf {
        Self::runtime_dir(dir).join(".installed-sha256")
    }

    /// Returns whether the runtime has been verified and extracted cleanly.
    pub fn is_installed(&self, dir: &Path) -> bool {
        if !self.executable_path(dir).is_file() {
            return false;
        }
        std::fs::read_to_string(Self::installed_marker_path(dir))
            .is_ok_and(|marker| marker.trim() == self.archive.sha256)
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

    /// Finnish voice (`fi_FI-harri-medium`, CC0 Public Domain, 22,050 Hz).
    pub fn default_fi() -> Self {
        Self {
            id: "fi_FI-harri-medium".to_string(),
            language: "fi".to_string(),
            sample_rate_hz: 22_050,
            model: FileSpec {
                file_name: "fi_FI-harri-medium.onnx".to_string(),
                url: "https://huggingface.co/rhasspy/piper-voices/resolve/0e65c26a78e9a841beb05f417d0240aca74d38cb/fi/fi_FI/harri/medium/fi_FI-harri-medium.onnx".to_string(),
                sha256: "315cd970fc5e3dbae98998cbe9926527196c0a3ebdc7e02e21bd9e7325fd085b".to_string(),
                size_bytes: 63_221_984,
            },
            config: FileSpec {
                file_name: "fi_FI-harri-medium.onnx.json".to_string(),
                url: "https://huggingface.co/rhasspy/piper-voices/resolve/0e65c26a78e9a841beb05f417d0240aca74d38cb/fi/fi_FI/harri/medium/fi_FI-harri-medium.onnx.json".to_string(),
                sha256: "716ad6fd8cadcdf2f926e76d6f5ce757a93a3fe55e78077319006ea27e60777f".to_string(),
                size_bytes: 6_079,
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
            voices: vec![
                VoiceSpec::default_en(),
                VoiceSpec::default_es(),
                VoiceSpec::default_fi(),
            ],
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

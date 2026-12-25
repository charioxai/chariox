// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The speech models of this machine: the small one, and on a phone a better one beside it. The better one is offered
//! with everything it needs, is fetched only when the person asks for it, and is used once all of it is there. Until
//! then, and whenever the person wants it back, the small one works.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use super::catalog::ModelSpec;
use super::engine::SpeechEngine;
use super::languages::LanguageChoice;
use super::{download, parakeet, Download};
use crate::local::{DictationBetterModel, DictationModelState};

/// The speech library in its own folder; `cp313` is the Python it is built for.
const LIBRARY: &str = "sherpa-onnx-2.0.4-cp313";
/// What the recogniser held at most in 40 minutes of speech on a phone.
const MEMORY_BYTES: u64 = 1_140_000_000;
/// The four model files take 672 MB (fetched directly, no archive copy beside them); the library takes 300 MB.
const MODEL_ROOM: u64 = 672_000_000;
const LIBRARY_ROOM: u64 = 300_000_000;
/// This much stays free for everything else on the phone.
const STAYS_FREE: u64 = 1_000_000_000;

pub(super) struct Model {
    pub(super) spec: ModelSpec,
    /// The pinned files that make up the model; for Parakeet, its four files fetched directly.
    pub(super) files: Vec<ModelSpec>,
    pub(super) engine: Arc<dyn SpeechEngine>,
}

impl Model {
    pub(super) fn new(spec: ModelSpec, engine: Arc<dyn SpeechEngine>) -> Self {
        let files = if spec.id == parakeet::ID {
            ModelSpec::parakeet_files()
        } else {
            vec![spec.clone()]
        };
        Self {
            spec,
            files,
            engine,
        }
    }

    pub(super) fn with_files(
        spec: ModelSpec,
        files: Vec<ModelSpec>,
        engine: Arc<dyn SpeechEngine>,
    ) -> Self {
        Self {
            spec,
            files,
            engine,
        }
    }

    pub(super) fn path(&self, dir: &Path) -> PathBuf {
        self.spec.path(dir)
    }

    pub(super) fn is_parakeet(&self) -> bool {
        self.spec.id == parakeet::ID
    }

    pub(super) fn ready(&self, dir: &Path) -> bool {
        if self.is_parakeet() {
            return parakeet::ready_for(&self.path(dir), &self.files);
        }
        std::fs::metadata(self.path(dir)).is_ok_and(|meta| meta.len() == self.spec.size_bytes)
    }
}

pub(super) struct Better {
    pub(super) model: Model,
    /// Where the library is, or will be.
    library: PathBuf,
    /// What the library is made of; nothing where the phone came with it.
    wheels: Vec<ModelSpec>,
    download: Mutex<Download>,
    /// The size of what the last download set out to fetch.
    total: AtomicU64,
    /// Why the running download has to end.
    stop: Mutex<Option<String>>,
    /// The small one works although this one is there: the person wants it, or this one does not know somebody's language.
    pub(super) unwanted: AtomicBool,
}

impl Better {
    /// `None` where only one model is offered: on every computer that is not a phone, and on a phone whose Python the
    /// library is not built for.
    pub(super) fn for_this_machine(dir: &Path) -> Option<Self> {
        let (library, wheels) = match given_library() {
            Some(library) => (library, Vec::new()),
            None if fits_this_machine() => (library_in(dir), ModelSpec::speech_library()),
            None => return None,
        };
        parakeet::clear_interrupted(dir);
        let engine = Arc::new(parakeet::Parakeet::new(library.clone()));
        Some(Self::with_files(
            ModelSpec::parakeet(),
            ModelSpec::parakeet_files(),
            engine,
            library,
            wheels,
        ))
    }

    #[cfg(test)]
    pub(super) fn with_parts(
        spec: ModelSpec,
        engine: Arc<dyn SpeechEngine>,
        library: PathBuf,
        wheels: Vec<ModelSpec>,
    ) -> Self {
        let files = vec![spec.clone()];
        Self::with_files(spec, files, engine, library, wheels)
    }

    pub(super) fn with_files(
        spec: ModelSpec,
        files: Vec<ModelSpec>,
        engine: Arc<dyn SpeechEngine>,
        library: PathBuf,
        wheels: Vec<ModelSpec>,
    ) -> Self {
        Self {
            model: Model::with_files(spec, files, engine),
            library,
            wheels,
            download: Mutex::new(Download::Idle),
            total: AtomicU64::new(0),
            stop: Mutex::default(),
            unwanted: AtomicBool::new(false),
        }
    }

    fn library_ready(&self) -> bool {
        self.wheels.is_empty() || self.library.is_dir()
    }

    pub(super) fn ready(&self, dir: &Path) -> bool {
        self.library_ready() && self.model.ready(dir)
    }

    fn download(&self) -> MutexGuard<'_, Download> {
        self.download.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn stop(&self) -> MutexGuard<'_, Option<String>> {
        self.stop.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn is_downloading(&self) -> bool {
        matches!(*self.download(), Download::Running(_))
    }

    /// What was fetched stays; the next download goes on from there.
    pub(super) fn stop_download(&self, reason: &str) {
        if self.is_downloading() {
            *self.stop() = Some(reason.to_owned());
        }
    }

    /// The parts that are still missing.
    fn missing(&self, dir: &Path) -> Vec<&ModelSpec> {
        let library = (!self.library_ready()).then_some(&self.wheels);
        let model = (!self.model.ready(dir)).then_some(&self.model.files);
        library
            .into_iter()
            .flatten()
            .chain(model.into_iter().flatten())
            .collect()
    }

    /// How much has to be free before the rest is fetched. What a stopped download left already takes its space.
    fn room(&self, dir: &Path) -> u64 {
        let library = if self.library_ready() {
            0
        } else {
            LIBRARY_ROOM
        };
        let model = if self.model.ready(dir) { 0 } else { MODEL_ROOM };
        let there: u64 = self
            .missing(dir)
            .iter()
            .filter_map(|part| Some((part, std::fs::metadata(part.partial_path(dir)).ok()?.len())))
            // A longer one is thrown away.
            .filter(|(part, there)| *there <= part.size_bytes)
            .map(|(_, there)| there)
            .sum();
        (library + model).saturating_sub(there) + STAYS_FREE
    }

    pub(super) fn status(
        &self,
        dir: &Path,
        small_ready: bool,
        in_use: bool,
    ) -> DictationBetterModel {
        let all: u64 = self.wheels.iter().map(|part| part.size_bytes).sum();
        let state = if self.ready(dir) {
            DictationModelState::Ready
        } else {
            self.download().state(self.total.load(Ordering::Relaxed))
        };
        DictationBetterModel {
            model_id: self.model.spec.id.clone(),
            size_bytes: all + self.model.spec.size_bytes,
            free_bytes_needed: self.room(dir),
            memory_bytes: MEMORY_BYTES,
            model: state,
            in_use,
            small_model_ready: small_ready,
        }
    }

    /// `free`: how much is free where the models are, `None` where the machine does not say.
    pub(super) fn begin(
        &self,
        dir: &Path,
        free: impl FnOnce() -> Option<u64>,
    ) -> Result<Option<Arc<AtomicU64>>, String> {
        let mut download = self.download();
        if self.ready(dir) || matches!(*download, Download::Running(_)) {
            return Ok(None);
        }
        // An interrupted staging folder left while the kernel went on takes no space from this one.
        parakeet::clear_interrupted(dir);
        let (room, free) = (self.room(dir), free());
        if free.is_some_and(|free| free < room) {
            return Err(format!(
                "The better speech model needs {} GB of free space, and this machine has {} GB. Free some space, then try again.",
                gigabytes(room),
                gigabytes(free.unwrap_or(0)),
            ));
        }
        *self.stop() = None;
        let total = self.missing(dir).iter().map(|part| part.size_bytes).sum();
        self.total.store(total, Ordering::Relaxed);
        let received = Arc::new(AtomicU64::new(0));
        *download = Download::Running(received.clone());
        Ok(Some(received))
    }

    /// Fetches what is missing and puts it in place, then `complete` lets it work. Blocks until it is done.
    pub(super) fn fetch(&self, dir: &Path, received: &AtomicU64, complete: impl FnOnce()) {
        let outcome = self.fetch_missing(dir, received);
        if outcome.is_ok() {
            complete();
        }
        *self.download() = match outcome {
            Ok(()) => Download::Idle,
            Err(reason) => Download::Failed(reason),
        };
    }

    fn fetch_missing(&self, dir: &Path, received: &AtomicU64) -> Result<(), String> {
        let go_on = || match self.stop().clone() {
            Some(reason) => Err(reason),
            None => Ok(()),
        };
        let mut before = 0;
        if !self.library_ready() {
            let mut wheels = Vec::new();
            for wheel in &self.wheels {
                wheels.push(download::fetch(wheel, dir, received, before, &go_on)?);
                before += wheel.size_bytes;
            }
            parakeet::install_library(&wheels, &self.library)?;
            for wheel in wheels {
                std::fs::remove_file(wheel)
                    .map_err(|error| format!("cannot remove a fetched file: {error}"))?;
            }
        }
        if !self.model.ready(dir) {
            if self.model.is_parakeet() {
                let mut fetched = Vec::with_capacity(self.model.files.len());
                for part in &self.model.files {
                    let partial = download::fetch(part, dir, received, before, &go_on)?;
                    fetched.push((part, partial));
                    before += part.size_bytes;
                }
                parakeet::install_files(&fetched, &self.model.path(dir))?;
            } else {
                download::download_with(&self.model.spec, dir, received, before, &go_on)?;
            }
        }
        Ok(())
    }
}

impl Download {
    pub(super) fn state(&self, total_bytes: u64) -> DictationModelState {
        match self {
            Download::Running(received) => DictationModelState::Downloading {
                received_bytes: received.load(Ordering::Relaxed),
                total_bytes,
            },
            Download::Failed(reason) => DictationModelState::Failed {
                reason: reason.clone(),
            },
            Download::Idle => DictationModelState::NotDownloaded,
        }
    }
}

/// Whether the better model knows the resolved recognition languages. Both `better_for`
/// (before downloading/enabling) and `better_knows` (when switching over after download)
/// ask this one question so an unset owner (`Auto`) is never offered a download that
/// `let_better_work` then silently refuses.
pub(super) fn better_knows_languages(
    languages: &super::languages::RecognitionLanguages,
) -> Result<(), String> {
    match languages {
        super::languages::RecognitionLanguages::Auto => Ok(()),
        super::languages::RecognitionLanguages::Only(codes) => parakeet::validate(codes),
    }
}

/// Whether the better model knows every explicit language chosen on this machine.
pub(super) fn better_knows(chosen: &HashMap<String, LanguageChoice>) -> bool {
    chosen.values().all(|choice| {
        better_knows_languages(&super::languages::RecognitionLanguages::of(Some(choice))).is_ok()
    })
}

/// The library this machine's speech programs use: the one the phone came with, or the one that was fetched.
pub(super) fn library(dir: &Path) -> Option<PathBuf> {
    given_library().or_else(|| Some(library_in(dir)).filter(|library| library.is_dir()))
}

pub(super) fn given_library() -> Option<PathBuf> {
    std::env::var_os("CHARIOX_PHONE_STT_RUNTIME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn library_in(dir: &Path) -> PathBuf {
    dir.join(LIBRARY)
}

/// The library is built for one kind of processor and one Python.
fn fits_this_machine() -> bool {
    cfg!(all(
        target_os = "linux",
        target_arch = "aarch64",
        target_env = "gnu"
    )) && crate::phone_cores::SpeechCores::default().are_few()
        && std::fs::canonicalize("/usr/bin/python3")
            .is_ok_and(|python| python.ends_with("python3.13"))
}

/// Rounded up, so that nobody frees too little.
fn gigabytes(bytes: u64) -> String {
    let tenths = bytes.div_ceil(100_000_000);
    format!("{}.{}", tenths / 10, tenths % 10)
}

#[cfg(all(test, target_os = "linux"))]
#[path = "models_tests.rs"]
mod tests;

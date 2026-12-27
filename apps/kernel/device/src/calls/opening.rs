// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The agent's first words, ready before the person hands a call over (row 1845). The words are the same on every
//! call, so their sound is made once and kept: at the hand-over the caller hears them at once, while the voice service
//! connects behind them. Making them needs no caller: a voice service learns nothing of the calls the person takes.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sha2::{Digest as _, Sha256};
use tokio::sync::broadcast;

use super::bridge::DEFAULT_CALL_SAMPLE_RATE_HZ;
use super::live_voice::{reason, LiveVoiceKit};
use super::resampler::{Pcm16Resampler, TelephonyHighPass};
use crate::dictation::streaming::{pcm16_rms_dbfs, VAD_FRAME_BYTES};
use crate::error::DaemonError;
use crate::voice::catalog::VoiceSpec;
use crate::voice::engine::{SynthesizedAudio, TtsEngine};
use crate::voice_capabilities::duplex::{AgentToolInvoker, BoxFuture, DuplexGuidance};
use crate::voice_capabilities::{
    DuplexAction, DuplexMark, DuplexSessionManager, StartDuplexSessionRequest, TurnEnd,
};

/// How long a voice service has to say the words.
const MAKE_LIMIT: Duration = Duration::from_secs(20);
/// Longer than any opening: a voice that goes on talking did not say just the words.
const MAX_BYTES: usize = DEFAULT_CALL_SAMPLE_RATE_HZ as usize * 2 * 20;
/// Kept sounds: both openings of a hand-over in a few voices.
const KEEP: usize = 8;
/// Quieter than this is the pause before the first word.
const SILENCE_DBFS: f32 = -50.0;

/// The words of one voice.
#[derive(Clone, Copy)]
pub struct OpeningOf<'a> {
    pub owner_id: &'a str,
    pub provider_id: &'a str,
    pub voice: Option<&'a str>,
    pub text: &'a str,
}

impl OpeningOf<'_> {
    fn file_name(&self) -> String {
        let mut hash = Sha256::new();
        for part in [
            self.owner_id,
            self.provider_id,
            self.voice.unwrap_or_default(),
            self.text,
        ] {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part.as_bytes());
        }
        format!("{:x}.pcm", hash.finalize())
    }
}

/// The kept sounds, in the call's own format (16 kHz mono s16le).
pub struct KeptOpenings {
    dir: PathBuf,
}

impl KeptOpenings {
    pub fn new(calls_dir: &Path) -> Self {
        Self {
            dir: calls_dir.join("openings"),
        }
    }

    pub fn get(&self, opening: OpeningOf<'_>) -> Option<Vec<u8>> {
        std::fs::read(self.dir.join(opening.file_name()))
            .ok()
            .filter(|pcm| !pcm.is_empty() && pcm.len() <= MAX_BYTES && pcm.len() % 2 == 0)
    }

    pub fn put(&self, opening: OpeningOf<'_>, pcm: &[u8]) -> Result<(), DaemonError> {
        crate::account_profile::write_private_machine_file(
            &self.dir.join(opening.file_name()),
            pcm,
        )?;
        self.drop_oldest();
        Ok(())
    }

    fn drop_oldest(&self) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let mut files: Vec<_> = entries
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "pcm"))
            .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
            .collect();
        files.sort();
        for (_, path) in files.iter().take(files.len().saturating_sub(KEEP)) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Nothing is asked of an agent while only the opening words are said.
struct NoTools;

impl AgentToolInvoker for NoTools {
    fn invoke_agent<'a>(
        &'a self,
        _session_id: &'a str,
        _agent_id: &'a str,
        _prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>> {
        Box::pin(async {
            Err(super::refuse(
                "call_opening_only",
                "Say the words only.",
                false,
            ))
        })
    }
}

/// Ends the session on every way out, also when the work is dropped: a hand-over needs its place.
struct Session {
    sessions: Arc<DuplexSessionManager>,
    owner_id: String,
    session_id: String,
}

impl Drop for Session {
    fn drop(&mut self) {
        let (sessions, owner_id, session_id) = (
            Arc::clone(&self.sessions),
            std::mem::take(&mut self.owner_id),
            std::mem::take(&mut self.session_id),
        );
        tokio::spawn(async move {
            let _ = sessions.stop_session(&owner_id, &session_id).await;
        });
    }
}

/// The words as compared: letters and digits only.
fn plain(text: &str) -> String {
    text.chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Cuts the pause before the first word, all but one frame of it.
fn without_leading_pause(mut pcm: Vec<u8>) -> Vec<u8> {
    let quiet = pcm
        .chunks(VAD_FRAME_BYTES)
        .take_while(|frame| pcm16_rms_dbfs(frame) < SILENCE_DBFS)
        .count();
    pcm.drain(..(quiet.saturating_sub(1) * VAD_FRAME_BYTES).min(pcm.len()));
    pcm
}

impl LiveVoiceKit {
    /// Has the voice service say the words once, with nothing about any call. The error is the reason, in plain words.
    pub async fn make_opening(&self, opening: OpeningOf<'_>) -> Result<Vec<u8>, String> {
        let started = self
            .sessions
            .start_session(StartDuplexSessionRequest {
                owner_id: opening.owner_id.to_owned(),
                provider_id: opening.provider_id.to_owned(),
                room_session_id: "call-opening".to_owned(),
                agent_id: "call-opening".to_owned(),
                voice: opening.voice.map(str::to_owned),
                instructions: Some(format!(
                    "You are the voice of an automated assistant on a phone call. Say exactly these words, friendly and \
                     calm, and nothing before or after them: \"{}\"",
                    opening.text
                )),
                tool_description: None,
                vault: self.vault.clone(),
                invoker: Arc::new(NoTools),
                turn_end: TurnEnd::Certain,
                interrupt_response: true,
                stream_handover_speech: false,
            })
            .await
            .map_err(|error| reason(&error))?;
        let session = Session {
            sessions: Arc::clone(&self.sessions),
            owner_id: opening.owner_id.to_owned(),
            session_id: started.summary.session_id,
        };
        let mut actions = started.actions;
        self.sessions
            .send_guidance(
                &session.owner_id,
                &session.session_id,
                DuplexGuidance::new("Say the words now.").with_speak_now(true),
            )
            .await
            .map_err(|error| reason(&error))?;
        let mut pcm = Vec::new();
        let mut said = String::new();
        let mut resampler: Option<Pcm16Resampler> = None;
        let mut high_pass = TelephonyHighPass::new(DEFAULT_CALL_SAMPLE_RATE_HZ);
        tokio::time::timeout(MAKE_LIMIT, async {
            loop {
                match actions.recv().await {
                    Ok(DuplexAction::PlayAudio {
                        pcm: chunk,
                        sample_rate_hz,
                    }) => {
                        let resampler = resampler.get_or_insert_with(|| {
                            Pcm16Resampler::new(sample_rate_hz, DEFAULT_CALL_SAMPLE_RATE_HZ)
                        });
                        pcm.extend(resampler.process(&chunk));
                        if pcm.len() > MAX_BYTES {
                            return Err("The voice went on talking.".to_owned());
                        }
                    }
                    Ok(DuplexAction::Transcript { role, text })
                        if !role.eq_ignore_ascii_case("user") =>
                    {
                        said.push_str(&text);
                    }
                    Ok(DuplexAction::Mark(DuplexMark::ResponseFinished)) => return Ok(()),
                    Ok(DuplexAction::Closed { reason }) => {
                        return Err(reason.unwrap_or_else(|| "The session was closed.".to_owned()))
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        return Err("Part of the sound was lost.".to_owned())
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err("The session ended unexpectedly.".to_owned())
                    }
                }
            }
        })
        .await
        .map_err(|_| "The voice did not finish the words in time.".to_owned())??;
        if let Some(mut resampler) = resampler {
            pcm.extend(resampler.flush());
        }
        high_pass.process_in_place(&mut pcm);
        if plain(&said) != plain(opening.text) {
            return Err("The voice said other words.".to_owned());
        }
        let pcm = without_leading_pause(pcm);
        if pcm.is_empty() {
            return Err("The voice made no sound.".to_owned());
        }
        Ok(pcm)
    }
}

/// The phone's own voice with the sentences it was asked to have ready.
pub struct ReadySentences<E> {
    engine: E,
    ready: Mutex<VecDeque<(String, String, SynthesizedAudio)>>,
}

impl<E: TtsEngine> ReadySentences<E> {
    pub fn new(engine: E) -> Self {
        Self {
            engine,
            ready: Mutex::default(),
        }
    }

    fn find(&self, voice: &VoiceSpec, text: &str) -> Option<SynthesizedAudio> {
        self.ready
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|(of, words, _)| *of == voice.id && words == text)
            .map(|(_, _, audio)| audio.clone())
    }

    /// Makes the sentence now unless it is ready.
    pub fn prepare(&self, dir: &Path, voice: &VoiceSpec, text: &str) -> Result<(), DaemonError> {
        if self.find(voice, text).is_some() {
            return Ok(());
        }
        let audio = self.engine.synthesize(dir, voice, text)?;
        let mut ready = self
            .ready
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ready.push_back((voice.id.to_string(), text.to_owned(), audio));
        while ready.len() > KEEP {
            ready.pop_front();
        }
        Ok(())
    }
}

impl<E: TtsEngine> TtsEngine for ReadySentences<E> {
    fn synthesize(
        &self,
        dir: &Path,
        voice: &VoiceSpec,
        text: &str,
    ) -> Result<SynthesizedAudio, DaemonError> {
        match self.find(voice, text) {
            Some(audio) => Ok(audio),
            None => self.engine.synthesize(dir, voice, text),
        }
    }

    fn release(&self) {
        self.engine.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_temp_dir::TestTempDir;

    fn opening(text: &str) -> OpeningOf<'_> {
        OpeningOf {
            owner_id: "owner",
            provider_id: "openai",
            voice: None,
            text,
        }
    }

    #[test]
    fn row_1845_openings_are_kept_per_voice_and_words_and_only_the_newest_stay() {
        let dir = TestTempDir::new("call-openings");
        let kept = KeptOpenings::new(dir.path());
        assert_eq!(kept.get(opening("Hello.")), None);
        kept.put(opening("Hello."), &[1, 2]).unwrap();
        assert_eq!(kept.get(opening("Hello.")), Some(vec![1, 2]));
        assert_eq!(kept.get(opening("Hello!")), None);
        let other = OpeningOf {
            voice: Some("cedar"),
            ..opening("Hello.")
        };
        assert_eq!(kept.get(other), None);
        for number in 0..KEEP {
            std::thread::sleep(Duration::from_millis(5));
            kept.put(opening(&format!("Number {number}.")), &[3, 4])
                .unwrap();
        }
        assert_eq!(kept.get(opening("Hello.")), None, "the oldest goes");
        assert!(kept.get(opening("Number 0.")).is_some());
    }

    #[test]
    fn row_1845_the_pause_before_the_first_word_is_cut() {
        let loud = super::super::voice_fixture::speech_frame();
        let mut pcm = vec![0; VAD_FRAME_BYTES * 10];
        pcm.extend(&loud);
        pcm.extend(vec![0; VAD_FRAME_BYTES * 3]);
        let cut = without_leading_pause(pcm);
        assert_eq!(cut.len(), VAD_FRAME_BYTES * 5);
        assert_eq!(cut[VAD_FRAME_BYTES..VAD_FRAME_BYTES * 2], loud);
        assert!(without_leading_pause(Vec::new()).is_empty());
    }
}

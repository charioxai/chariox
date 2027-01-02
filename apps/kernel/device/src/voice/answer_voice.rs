// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Who says an answer on the phone, and how streamed cloud PCM reaches the speaker.
//!
//! A chosen cloud voice can fail or stall: the Vault is locked, there is no internet, the account
//! has no credit, or mobile data hangs. Nobody can repair that mid-turn, so the phone's own loaded
//! local voice takes over: before first sound it speaks the sentence directly, and if a cloud
//! sentence breaks off mid-stream, playout fades cleanly to zero and the local voice replays that
//! sentence from its beginning so no words are lost.
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;

use tokio::sync::mpsc::error::TryRecvError;

use super::*;

/// How long a cloud voice has until the first sound of an answer. Somebody stands there and waits.
const FIRST_SOUND: Duration = Duration::from_secs(2);
/// The same for a later sentence, while an earlier one is still heard, and for the rest of a sentence that has begun.
const LATER_SOUND: Duration = Duration::from_secs(8);
/// Audio kept in hand before opening playout so brief network stalls cause neither gap nor click.
pub const PLAYOUT_PREBUFFER: Duration = Duration::from_millis(200);
/// Target audio lead kept ahead inside the player (`pw-play` pipe) so a busy 1-core kernel
/// delayed by up to 200 ms never causes an audible underrun; dropping `Speaker` kills `pw-play`
/// immediately so Power stop remains instant.
const PLAYOUT_PLAYER_LEAD: Duration = Duration::from_millis(240);
/// Frame cadence fed to the speaker once the player lead is established.
const PLAYOUT_FRAME: Duration = Duration::from_millis(20);
/// Linear ramp duration used to avoid audible clicks when a network stall exhausts the buffer.
const STALL_FADE: Duration = Duration::from_millis(5);
/// Short silence tail appended after a stall fade-out so the player settles cleanly at zero.
const STALL_SILENCE_TAIL: Duration = Duration::from_millis(10);
/// Remaining player audio threshold at which an exhausted stream fades out before `pw-play` dries.
const STALL_FADE_LEAD: Duration = Duration::from_millis(30);

const TOO_SLOW: &str = "voice_too_slow";

/// Sink for mono s16le PCM frames played by [`AnswerStream`].
pub trait AnswerPcmSink: Send {
    fn write_pcm<'a>(
        &'a mut self,
        pcm: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + 'a>>;
}

impl AnswerPcmSink for super::press_to_talk::Speaker {
    fn write_pcm<'a>(
        &'a mut self,
        pcm: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + 'a>> {
        Box::pin(self.say(pcm))
    }
}

/// Tracks when audio already handed to the player finishes playing across consecutive sentences.
#[derive(Default)]
pub struct PlayoutClock {
    played_until: Option<tokio::time::Instant>,
}

impl PlayoutClock {
    pub fn reset(&mut self) {
        self.played_until = None;
    }

    fn remaining_at(&self, now: tokio::time::Instant) -> Duration {
        self.played_until
            .map_or(Duration::ZERO, |until| until.saturating_duration_since(now))
    }

    fn advance(&mut self, now: tokio::time::Instant, span: Duration) {
        let base = self.played_until.map_or(now, |until| until.max(now));
        self.played_until = Some(base + span);
    }
}

/// Result of playing one streamed sentence to an [`AnswerPcmSink`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayOutcome {
    Finished,
    /// Cloud failed or stalled after playout of this sentence already began.
    /// The audio faded smoothly to zero; callers mark cloud failed and replay this
    /// sentence from its beginning with the local voice so no words are ever lost.
    CloudInterrupted {
        code: String,
    },
}

/// Future returned by [`AnswerAudioOutput::sink_for_rate`].
pub type AnswerSinkFuture<'a, S> =
    Pin<Box<dyn Future<Output = Result<(&'a mut S, bool), DaemonError>> + Send + 'a>>;

/// Manages the active speaker sink across rate changes (e.g. cloud 24 kHz -> local 22.05 kHz).
pub trait AnswerAudioOutput: Send {
    type Sink: AnswerPcmSink;

    /// Ensures the active sink matches `rate`, returning `(sink, rate_changed)`.
    fn sink_for_rate<'a>(&'a mut self, rate: u32) -> AnswerSinkFuture<'a, Self::Sink>;
}

/// A prefetched cloud stream for sentence N+1 started while sentence N plays.
pub struct PrefetchedCloud {
    sentence: String,
    stream: SpeakStream,
    first_sound: Option<tokio::sync::oneshot::Receiver<()>>,
}

impl PrefetchedCloud {
    /// Starts a cloud TTS stream for `sentence` using the owner's selected cloud provider.
    /// Callers must only invoke this once sentence 1 has begun on cloud and cloud has not failed.
    pub fn start(
        service: &Arc<VoiceService>,
        owner: &str,
        sentence: &str,
        vault: UserCredentialVaultConfig,
    ) -> Option<Self> {
        let chosen = service.selected_service();
        if chosen == VoiceProvider::Local {
            return None;
        }
        let (tell, first_sound) = tokio::sync::oneshot::channel();
        let stream = service
            .start_speak_stream_with_provider(
                owner,
                sentence,
                true,
                Some(vault),
                chosen,
                Speaks::Chosen(Some(tell)),
            )
            .ok()?;
        Some(Self {
            sentence: sentence.to_owned(),
            stream,
            first_sound: Some(first_sound),
        })
    }

    pub fn sentence(&self) -> &str {
        &self.sentence
    }

    /// Drops the in-flight cloud stream while keeping the sentence text for local takeover.
    pub fn into_sentence(self) -> String {
        self.sentence
    }
}

/// A ready-to-play sentence stream with `~0.2 s` prebuffered (or full audio if shorter).
pub struct AnswerStream {
    pub sample_rate_hz: u32,
    buffered: VecDeque<u8>,
    eof: bool,
    stream: Option<SpeakStream>,
    from_cloud: bool,
    stall_timeout: Option<Duration>,
}

impl std::fmt::Debug for AnswerStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnswerStream")
            .field("sample_rate_hz", &self.sample_rate_hz)
            .field("buffered_bytes", &self.buffered.len())
            .field("eof", &self.eof)
            .field("from_cloud", &self.from_cloud)
            .finish()
    }
}

impl AnswerStream {
    /// Bytes currently held in hand ahead of the speaker.
    pub fn buffered_bytes(&self) -> usize {
        self.buffered.len()
    }

    pub fn from_cloud(&self) -> bool {
        self.from_cloud
    }

    /// Drains all remaining PCM bytes of this sentence (primarily for tests).
    pub async fn collect_all(mut self) -> Result<Vec<u8>, DaemonError> {
        let mut out = Vec::with_capacity(self.buffered.len());
        out.extend(self.buffered.drain(..));
        if let Some(stream) = self.stream.as_mut() {
            while let Some(next) = stream.next_chunk().await {
                let chunk = next?;
                out.extend_from_slice(&chunk.pcm);
            }
        }
        self.eof = true;
        Ok(out)
    }

    /// Plays this sentence into `sink`.
    ///
    /// Local voice sentences are handed straight to `sink` (matching `main`'s pipe buffering so
    /// the next local sentence synthesizes while this one is still heard). Cloud streams keep a
    /// `~0.2 s` lead inside the player so busy-kernel scheduling delays do not cause holes, apply
    /// click-free fade-out/fade-in if the network stalls past the cushion, and on the first stall
    /// collect the entire rest of the sentence to EOF so slow lines do not chop or switch to local.
    ///
    /// Dropping the returned future (and `Speaker`) stops playback immediately.
    pub async fn play_into<S: AnswerPcmSink>(
        &mut self,
        sink: &mut S,
        clock: &mut PlayoutClock,
        mut on_first_write: impl FnMut(),
        mut on_poll: impl FnMut(),
    ) -> Result<PlayOutcome, DaemonError> {
        if !self.from_cloud {
            return self
                .play_local_into(sink, clock, on_first_write, on_poll)
                .await;
        }
        let failed =
            |error: std::io::Error| refuse("voice_playback_failed", &error.to_string(), true);
        let rate = self.sample_rate_hz.max(1);
        let frame_bytes = bytes_for_duration(rate, PLAYOUT_FRAME).max(2);
        let lead_bytes = bytes_for_duration(rate, PLAYOUT_PLAYER_LEAD).max(frame_bytes);
        let fade_samples = samples_for_duration(rate, STALL_FADE).max(1);
        let fade_bytes = fade_samples * 2;
        let silence_tail_bytes = bytes_for_duration(rate, STALL_SILENCE_TAIL);
        let steady_low_water = PLAYOUT_PLAYER_LEAD.saturating_sub(PLAYOUT_FRAME);
        let mut pending_cloud_error: Option<String> = None;
        let mut notified_first = false;
        let mut needs_fade_in = false;

        loop {
            let _ = self.drain_ready(&mut pending_cloud_error)?;
            on_poll();

            if let Some(code) = pending_cloud_error.take() {
                if notified_first {
                    let take = self.buffered.len().min(fade_bytes) & !1;
                    let mut tail = take_front(&mut self.buffered, take);
                    fade_out_tail(&mut tail, fade_samples);
                    tail.resize(tail.len() + silence_tail_bytes, 0);
                    sink.write_pcm(&tail).await.map_err(failed)?;
                    clock.reset();
                }
                self.buffered.clear();
                return Ok(PlayOutcome::CloudInterrupted { code });
            }

            if self.eof && self.buffered.len() < 2 {
                return Ok(PlayOutcome::Finished);
            }

            if needs_fade_in && self.buffered.len() >= 2 {
                fade_in_front(&mut self.buffered, fade_samples);
                needs_fade_in = false;
            }

            let safe_available = if self.eof {
                self.buffered.len() & !1
            } else {
                self.buffered.len().saturating_sub(fade_bytes) & !1
            };

            let now = tokio::time::Instant::now();
            let in_player = clock.remaining_at(now);

            if safe_available > 0 {
                if in_player <= steady_low_water || in_player < PLAYOUT_PREBUFFER {
                    let deficit = PLAYOUT_PLAYER_LEAD.saturating_sub(in_player);
                    let want =
                        bytes_for_duration(rate, deficit).clamp(frame_bytes, lead_bytes) & !1;
                    let take = safe_available.min(want) & !1;
                    if take > 0 {
                        let frame = take_front(&mut self.buffered, take);
                        if !notified_first {
                            notified_first = true;
                            on_first_write();
                        }
                        let write_at = tokio::time::Instant::now();
                        sink.write_pcm(&frame).await.map_err(failed)?;
                        clock.advance(write_at, duration_for_bytes(rate, take));
                        continue;
                    }
                }
                if let Some(played_until) = clock.played_until {
                    let wake_at = played_until.checked_sub(steady_low_water).unwrap_or(now);
                    if wake_at > now {
                        self.wait_until_while_draining(
                            wake_at,
                            &mut pending_cloud_error,
                            &mut on_poll,
                        )
                        .await?;
                    }
                }
                continue;
            }

            // No safe bytes beyond the held-back fade guard while stream is still open.
            if in_player > STALL_FADE_LEAD {
                if let Some(played_until) = clock.played_until {
                    let stall_deadline = played_until.checked_sub(STALL_FADE_LEAD).unwrap_or(now);
                    if stall_deadline > now {
                        self.wait_for_next_or_deadline(
                            stall_deadline,
                            &mut pending_cloud_error,
                            &mut on_poll,
                        )
                        .await?;
                        continue;
                    }
                }
            }

            // Player is about to run dry: smoothly fade out the held-back guard samples so there
            // is no click, then collect the entire rest of the sentence to EOF (waiting once,
            // never chopping a slow line or switching to local for slowness alone).
            let take = self.buffered.len() & !1;
            if take > 0 || notified_first {
                let mut tail = take_front(&mut self.buffered, take);
                fade_out_tail(&mut tail, fade_samples);
                tail.resize(tail.len() + silence_tail_bytes, 0);
                if !notified_first {
                    notified_first = true;
                    on_first_write();
                }
                sink.write_pcm(&tail).await.map_err(failed)?;
                needs_fade_in = true;
                clock.reset();
            }

            match self.collect_rest_of_sentence(&mut on_poll).await {
                Ok(()) => continue,
                Err(err) if code(&err) == "voice_cancelled" => return Err(err),
                Err(err) => {
                    self.buffered.clear();
                    clock.reset();
                    return Ok(PlayOutcome::CloudInterrupted {
                        code: code(&err).to_owned(),
                    });
                }
            }
        }
    }

    async fn play_local_into<S: AnswerPcmSink>(
        &mut self,
        sink: &mut S,
        clock: &mut PlayoutClock,
        mut on_first_write: impl FnMut(),
        mut on_poll: impl FnMut(),
    ) -> Result<PlayOutcome, DaemonError> {
        let failed =
            |error: std::io::Error| refuse("voice_playback_failed", &error.to_string(), true);
        let mut notified_first = false;
        let mut pending_err = None;
        let _ = self.drain_ready(&mut pending_err)?;
        if !self.buffered.is_empty() {
            let all: Vec<u8> = self.buffered.drain(..).collect();
            if !all.is_empty() {
                notified_first = true;
                on_first_write();
                sink.write_pcm(&all).await.map_err(failed)?;
                on_poll();
            }
        }
        if let Some(stream) = self.stream.as_mut() {
            while let Some(next) = stream.next_chunk().await {
                let chunk = next?;
                if !chunk.pcm.is_empty() {
                    if !notified_first {
                        notified_first = true;
                        on_first_write();
                    }
                    sink.write_pcm(&chunk.pcm).await.map_err(failed)?;
                    on_poll();
                }
            }
        }
        self.stream = None;
        self.eof = true;
        clock.reset();
        Ok(PlayOutcome::Finished)
    }

    fn drain_ready(
        &mut self,
        pending_cloud_error: &mut Option<String>,
    ) -> Result<bool, DaemonError> {
        let Some(stream) = self.stream.as_mut() else {
            return Ok(false);
        };
        loop {
            match stream.try_next_chunk() {
                Ok(Ok(chunk)) => self.buffered.extend(chunk.pcm),
                Ok(Err(err)) => {
                    self.stream = None;
                    self.eof = true;
                    if code(&err) == "voice_cancelled" || !self.from_cloud {
                        return Err(err);
                    }
                    *pending_cloud_error = Some(code(&err).to_owned());
                    return Ok(false);
                }
                Err(TryRecvError::Empty) => return Ok(true),
                Err(TryRecvError::Disconnected) => {
                    self.stream = None;
                    self.eof = true;
                    return Ok(false);
                }
            }
        }
    }

    async fn wait_until_while_draining(
        &mut self,
        deadline: tokio::time::Instant,
        pending_cloud_error: &mut Option<String>,
        on_poll: &mut impl FnMut(),
    ) -> Result<(), DaemonError> {
        let sleep = tokio::time::sleep_until(deadline);
        tokio::pin!(sleep);
        loop {
            if self.stream.is_none() || self.eof {
                sleep.await;
                return Ok(());
            }
            let stream = self.stream.as_mut().expect("checked above");
            tokio::select! {
                biased;
                () = &mut sleep => return Ok(()),
                next = stream.next_chunk() => match next {
                    Some(Ok(chunk)) => {
                        self.buffered.extend(chunk.pcm);
                        on_poll();
                    }
                    Some(Err(err)) => {
                        self.stream = None;
                        self.eof = true;
                        if code(&err) == "voice_cancelled" || !self.from_cloud {
                            return Err(err);
                        }
                        *pending_cloud_error = Some(code(&err).to_owned());
                    }
                    None => {
                        self.stream = None;
                        self.eof = true;
                    }
                }
            }
        }
    }

    async fn wait_for_next_or_deadline(
        &mut self,
        deadline: tokio::time::Instant,
        pending_cloud_error: &mut Option<String>,
        on_poll: &mut impl FnMut(),
    ) -> Result<(), DaemonError> {
        let Some(stream) = self.stream.as_mut() else {
            self.eof = true;
            return Ok(());
        };
        let sleep = tokio::time::sleep_until(deadline);
        tokio::pin!(sleep);
        tokio::select! {
            biased;
            next = stream.next_chunk() => match next {
                Some(Ok(chunk)) => {
                    self.buffered.extend(chunk.pcm);
                    on_poll();
                }
                Some(Err(err)) => {
                    self.stream = None;
                    self.eof = true;
                    if code(&err) == "voice_cancelled" || !self.from_cloud {
                        return Err(err);
                    }
                    *pending_cloud_error = Some(code(&err).to_owned());
                }
                None => {
                    self.stream = None;
                    self.eof = true;
                }
            },
            () = &mut sleep => {}
        }
        Ok(())
    }

    async fn collect_rest_of_sentence(
        &mut self,
        on_poll: &mut impl FnMut(),
    ) -> Result<(), DaemonError> {
        let collect = async {
            while !self.eof {
                let Some(stream) = self.stream.as_mut() else {
                    self.eof = true;
                    break;
                };
                match stream.next_chunk().await {
                    Some(Ok(chunk)) => {
                        self.buffered.extend(chunk.pcm);
                        on_poll();
                    }
                    Some(Err(err)) => {
                        self.stream = None;
                        self.eof = true;
                        return Err(err);
                    }
                    None => {
                        self.stream = None;
                        self.eof = true;
                        break;
                    }
                }
            }
            Ok(())
        };
        match self.stall_timeout {
            Some(limit) => tokio::time::timeout(limit, collect)
                .await
                .unwrap_or_else(|_| {
                    self.stream = None;
                    self.eof = true;
                    Err(too_slow())
                }),
            None => collect.await,
        }
    }
}

/// The voice of one answer: the chosen service, and from its first failure on the phone's own voice.
#[derive(Default)]
pub struct AnswerVoice {
    began: bool,
    /// Why the chosen service does not speak.
    failed: Option<String>,
    /// Why the phone's own voice does not speak either.
    silent: Option<String>,
}

impl AnswerVoice {
    /// Starts prefetching `sentence` from the chosen cloud service while an earlier sentence plays.
    /// Returns `None` before the first cloud sentence has begun, after a cloud failure, or when
    /// the local voice is selected — nothing extra is ever sent to a service.
    pub fn prefetch_cloud(
        &self,
        service: &Arc<VoiceService>,
        owner: &str,
        sentence: &str,
        vault: UserCredentialVaultConfig,
    ) -> Option<PrefetchedCloud> {
        if !self.began || self.failed.is_some() {
            return None;
        }
        PrefetchedCloud::start(service, owner, sentence, vault)
    }

    /// Records that the cloud stream failed or stalled mid-sentence after playout began so all
    /// remaining playback uses the local voice.
    pub fn note_cloud_interrupted(&mut self, failure_code: String) {
        if self.failed.is_none() {
            self.failed = Some(failure_code);
        }
    }

    /// Speaks one sentence into `output`, streaming cloud PCM as it arrives with a ~0.2 s cushion.
    /// If cloud breaks mid-sentence after playout began, fades cleanly to zero, replays this entire
    /// sentence from its beginning with the local voice so no words are lost, and returns `true`
    /// so callers drop any prefetched cloud stream for sentence N+1 while keeping its text.
    /// `on_poll` receives `true` only while a healthy cloud stream is playing (allowing N+1 prefetch).
    #[allow(clippy::too_many_arguments)]
    pub async fn speak_sentence<O: AnswerAudioOutput>(
        &mut self,
        service: &Arc<VoiceService>,
        owner: &str,
        sentence: &str,
        vault: UserCredentialVaultConfig,
        prefetched: Option<PrefetchedCloud>,
        output: &mut O,
        clock: &mut PlayoutClock,
        mut on_first_write: impl FnMut(),
        mut on_poll: impl FnMut(bool),
    ) -> Result<bool, DaemonError> {
        let mut ready = self
            .say_prefetched(service, owner, sentence, vault.clone(), prefetched)
            .await?;
        let can_prefetch = ready.from_cloud();
        let (sink, rate_changed) = output.sink_for_rate(ready.sample_rate_hz).await?;
        if rate_changed {
            clock.reset();
        }
        let outcome = ready
            .play_into(sink, clock, &mut on_first_write, || on_poll(can_prefetch))
            .await?;
        if can_prefetch && outcome == PlayOutcome::Finished {
            service.lock().own_voice_told = None;
        }
        if let PlayOutcome::CloudInterrupted { code } = outcome {
            self.note_cloud_interrupted(code);
            let mut replay = self
                .say_prefetched(service, owner, sentence, vault, None)
                .await?;
            let (local_sink, local_rate_changed) =
                output.sink_for_rate(replay.sample_rate_hz).await?;
            if local_rate_changed {
                clock.reset();
            }
            let _ = replay
                .play_into(local_sink, clock, &mut on_first_write, || on_poll(false))
                .await?;
            return Ok(true);
        }
        Ok(false)
    }

    pub async fn say(
        &mut self,
        service: &Arc<VoiceService>,
        owner: &str,
        sentence: &str,
        vault: UserCredentialVaultConfig,
    ) -> Result<AnswerStream, DaemonError> {
        self.say_prefetched(service, owner, sentence, vault, None)
            .await
    }

    pub async fn say_prefetched(
        &mut self,
        service: &Arc<VoiceService>,
        owner: &str,
        sentence: &str,
        vault: UserCredentialVaultConfig,
        prefetched: Option<PrefetchedCloud>,
    ) -> Result<AnswerStream, DaemonError> {
        let chosen = service.selected_service();
        if chosen != VoiceProvider::Local && self.failed.is_none() {
            let wait = if self.began { LATER_SOUND } else { FIRST_SOUND };
            let matched = prefetched.filter(|item| item.sentence == sentence);
            let said =
                chosen_voice_stream(service, owner, sentence, vault, chosen, wait, matched).await;
            match said {
                Ok(stream) => {
                    self.began = true;
                    return Ok(stream);
                }
                Err(error) if code(&error) == "voice_cancelled" => return Err(error),
                Err(error) => self.failed = Some(code(&error).to_owned()),
            }
        }
        let speaks = if chosen == VoiceProvider::Local {
            Speaks::Chosen(None)
        } else {
            Speaks::InPlaceOfChosen
        };
        let own = local_voice_stream(service, owner, sentence, speaks).await;
        if let Err(error) = &own {
            self.silent = Some(code(error).to_owned());
        }
        own
    }

    /// Title and text for the Room when the chosen voice did not speak. Each reason is told once, until that voice
    /// speaks again.
    pub fn notice(&self, service: &VoiceService) -> Option<(String, String)> {
        let failed = self.failed.as_ref()?;
        if service
            .lock()
            .own_voice_told
            .replace(failed.clone())
            .as_ref()
            == Some(failed)
        {
            return None;
        }
        let reason = worded(match failed.as_str() {
            "voice_vault_locked" => "vault_locked",
            "voice_network" => "network",
            TOO_SLOW => "slow",
            "voice_quota" => "quota",
            "voice_no_key" | "voice_bad_key" => "key",
            _ => "other",
        })?;
        Some(match self.silent.as_deref() {
            None => (worded("own_title")?.to_owned(), reason.to_owned()),
            Some(why) => {
                let own = worded(if why == "voice_model_missing" {
                    "own_missing"
                } else {
                    "own_failed"
                })?;
                (worded("none_title")?.to_owned(), format!("{reason} {own}"))
            }
        })
    }
}

/// The registered words of the notice.
fn worded(part: &str) -> Option<&'static str> {
    crate::session::runtime_card_copy(
        "notify_person_notice_origin_agent",
        &format!("locked_voice_{part}"),
    )
}

async fn local_voice_stream(
    service: &Arc<VoiceService>,
    owner: &str,
    sentence: &str,
    speaks: Speaks,
) -> Result<AnswerStream, DaemonError> {
    let mut stream = service.start_speak_stream_with_provider(
        owner,
        sentence,
        true,
        None,
        VoiceProvider::Local,
        speaks,
    )?;
    let first = match stream.next_chunk().await {
        Some(Ok(chunk)) => chunk,
        Some(Err(err)) => return Err(err),
        None => {
            return Err(refuse(
                "voice_synthesis_failed",
                "Local voice synthesis returned empty audio.",
                true,
            ));
        }
    };
    let sample_rate_hz = first.sample_rate_hz;
    let mut buffered = VecDeque::from(first.pcm);
    let mut eof = false;
    loop {
        match stream.try_next_chunk() {
            Ok(Ok(chunk)) => buffered.extend(chunk.pcm),
            Ok(Err(err)) => return Err(err),
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                eof = true;
                break;
            }
        }
    }
    Ok(AnswerStream {
        sample_rate_hz,
        buffered,
        eof,
        stream: (!eof).then_some(stream),
        from_cloud: false,
        stall_timeout: None,
    })
}

/// Starts or consumes a cloud stream and returns once `~0.2 s` of PCM is in hand (or EOF for
/// shorter sentences). When the local voice is ready, cloud gets `wait` until its first sound and
/// `LATER_SOUND` to fill the initial buffer; any failure or timeout before playout starts falls
/// back cleanly to the local voice without repeating or losing the sentence.
async fn chosen_voice_stream(
    service: &Arc<VoiceService>,
    owner: &str,
    sentence: &str,
    vault: UserCredentialVaultConfig,
    chosen: VoiceProvider,
    wait: Duration,
    prefetched: Option<PrefetchedCloud>,
) -> Result<AnswerStream, DaemonError> {
    let (mut stream, mut first_sound) = match prefetched {
        Some(ready) => (ready.stream, ready.first_sound),
        None => {
            let (tell, rx) = tokio::sync::oneshot::channel();
            let stream = service.start_speak_stream_with_provider(
                owner,
                sentence,
                true,
                Some(vault),
                chosen,
                Speaks::Chosen(Some(tell)),
            )?;
            (stream, Some(rx))
        }
    };
    let local_ready = service.local_model_ready(owner);

    // Phase 1: wait for the first sound (bounded by `wait` when local voice is ready).
    let first_chunk = if local_ready {
        let mut first_arrived = false;
        let step1 = async {
            loop {
                if let Some(rx) = first_sound.as_mut() {
                    tokio::select! {
                        biased;
                        next = stream.next_chunk() => return Some(next),
                        res = rx => {
                            first_sound = None;
                            if res.is_ok() {
                                first_arrived = true;
                                return None;
                            }
                        }
                    }
                } else {
                    return Some(stream.next_chunk().await);
                }
            }
        };
        match tokio::time::timeout(wait, step1).await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => {
                debug_assert!(first_arrived);
                tokio::time::timeout(LATER_SOUND, stream.next_chunk())
                    .await
                    .map_err(|_| too_slow())?
            }
            Err(_) => return Err(too_slow()),
        }
    } else {
        stream.next_chunk().await
    };

    let first = match first_chunk {
        Some(Ok(chunk)) => chunk,
        Some(Err(err)) => return Err(err),
        None => {
            return Err(refuse(
                "voice_synthesis_failed",
                "The voice service could not synthesize that reply. Try again.",
                true,
            ));
        }
    };

    let sample_rate_hz = first.sample_rate_hz;
    let prebuffer_bytes = bytes_for_duration(sample_rate_hz, PLAYOUT_PREBUFFER).max(2);
    let mut buffered = VecDeque::with_capacity(prebuffer_bytes.max(first.pcm.len()));
    buffered.extend(first.pcm);
    let mut eof = false;

    // Phase 2: accumulate up to `~0.2 s` in hand (or EOF for short sentences) before opening
    // playout to the speaker. Any failure here happens before a single sample is played, so local
    // voice can take over the whole sentence cleanly.
    let fill_prebuffer = async {
        while buffered.len() < prebuffer_bytes {
            match stream.next_chunk().await {
                Some(Ok(chunk)) => buffered.extend(chunk.pcm),
                Some(Err(err)) => return Err(err),
                None => {
                    eof = true;
                    break;
                }
            }
        }
        Ok(())
    };
    if local_ready {
        tokio::time::timeout(LATER_SOUND, fill_prebuffer)
            .await
            .map_err(|_| too_slow())??;
    } else {
        fill_prebuffer.await?;
    }

    Ok(AnswerStream {
        sample_rate_hz,
        buffered,
        eof,
        stream: (!eof).then_some(stream),
        from_cloud: true,
        stall_timeout: local_ready.then_some(LATER_SOUND),
    })
}

fn too_slow() -> DaemonError {
    refuse(TOO_SLOW, "The voice service took too long to answer.", true)
}

fn code(error: &DaemonError) -> &str {
    match error {
        DaemonError::RelayTransport { code, .. } => code,
        _ => "",
    }
}

fn samples_for_duration(sample_rate_hz: u32, duration: Duration) -> usize {
    let millis = duration.as_millis() as u64;
    ((u64::from(sample_rate_hz) * millis) / 1_000) as usize
}

fn bytes_for_duration(sample_rate_hz: u32, duration: Duration) -> usize {
    samples_for_duration(sample_rate_hz, duration) * 2
}

fn duration_for_bytes(sample_rate_hz: u32, bytes: usize) -> Duration {
    let bytes_per_sec = f64::from(sample_rate_hz.max(1)) * 2.0;
    Duration::from_secs_f64(bytes as f64 / bytes_per_sec)
}

fn take_front(queue: &mut VecDeque<u8>, count: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(count);
    out.extend(queue.drain(..count));
    out
}

/// Linearly fades the trailing `max_samples` s16le samples of `pcm` down to zero.
fn fade_out_tail(pcm: &mut [u8], max_samples: usize) {
    let total_samples = pcm.len() / 2;
    let count = total_samples.min(max_samples);
    if count == 0 {
        return;
    }
    let start_sample = total_samples - count;
    for i in 0..count {
        let offset = (start_sample + i) * 2;
        let sample = i16::from_le_bytes([pcm[offset], pcm[offset + 1]]);
        let gain = (count - 1 - i) as f64 / count as f64;
        let scaled = (f64::from(sample) * gain).round() as i16;
        let bytes = scaled.to_le_bytes();
        pcm[offset] = bytes[0];
        pcm[offset + 1] = bytes[1];
    }
}

/// Linearly fades the leading `max_samples` s16le samples of `queue` up from zero.
fn fade_in_front(queue: &mut VecDeque<u8>, max_samples: usize) {
    let total_samples = queue.len() / 2;
    let count = total_samples.min(max_samples);
    if count == 0 {
        return;
    }
    for i in 0..count {
        let offset = i * 2;
        let sample = i16::from_le_bytes([queue[offset], queue[offset + 1]]);
        let gain = (i + 1) as f64 / (count + 1) as f64;
        let scaled = (f64::from(sample) * gain).round() as i16;
        let bytes = scaled.to_le_bytes();
        queue[offset] = bytes[0];
        queue[offset + 1] = bytes[1];
    }
}

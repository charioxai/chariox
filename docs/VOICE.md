# Voice

Voice gives a person hands-free speech input, spoken agent answers, full-duplex
real-time voice conversations, and phone calls on any Chariox kernel—including a
Linux phone running Chariox directly (Mobian/Debian on ARM64, Chromium kiosk
under phoc, PipeWire, and ModemManager).

Every kernel is the same authority: the kernel owns speech models, synthesis,
transcription, spoken-version extraction, Vault keys, duplex orchestration, and
call policy. Clients (web terminal, TUI, iOS, kiosk) stay thin audio endpoints
and controls.

## Capabilities

Voice is modeled as three orthogonal capabilities, never as a new kind of agent
provider:

| Capability | Direction | What it does |
| --- | --- | --- |
| `listen` | audio → text | Turns speech into text (batch dictation and streaming partials). |
| `speak` | text → audio | Turns an agent's spoken answer into speech (local TTS or cloud voice). |
| `duplex` | audio ↔ audio | Full-duplex real-time speech front that converses directly with the person and invokes the Chariox agent as a tool. |

Agents still run only through their official provider harnesses (`AGENTS.md`).
A `duplex` model is **not** an agent provider: it is a low-latency voice front
that handles turn-taking, prosody, and barge-in, while delegating actual work,
tools, history, approvals, and state to the Chariox agent in the Room.

### Provider registry tags and Apps

- The kernel's provider registry tags providers with their supported voice
  capabilities (`listen`, `speak`, `duplex`). Local built-in speech engines
  (`local-whisper` for `listen`, `local-piper` for `speak`) and optional cloud
  speech providers (`openai`, `elevenlabs`, `gemini`) advertise the exact
  capabilities they support; agent harnesses that also provide a speech/duplex
  capability carry the corresponding tags once aligned with the unified provider
  registry (`chariox#1924–#1926`).
- Chariox Apps can declare required voice capabilities (for example `duplex`) in
  their manifest (`Capabilities.voice`).
- During App setup, Chariox filters the voice provider picker to only providers
  tagged with every capability the App requires, refusing setup cleanly when no
  matching provider is configured or available.

## Audio paths

Chariox separates **where intelligence and policy run** (always the kernel) from
**where microphones and speakers physically live**:

1. **Kernel ↔ Browser / Remote terminal (works everywhere, P1–P2)**
   - **Listen (client → kernel)**: The browser captures microphone audio via
     `getUserMedia`, resamples to 16 kHz mono signed 16-bit little-endian PCM,
     and uploads chunks over the E2EE local/relay RPC channel (`Dictation` /
     streaming `Listen`). No audio decoders are needed in the kernel.
   - **Speak (kernel → client)**: The kernel extracts the spoken version of the
     agent's answer, synthesizes mono signed 16-bit little-endian PCM (22,050 Hz
     for local Piper; 24,000 Hz for OpenAI/ElevenLabs), and delivers bounded
     audio chunks over the E2EE RPC channel. The client plays them through Web
     Audio (`AudioContext` + `AudioBufferSourceNode` queue) so stopping playback
     for mute or barge-in takes effect immediately (< 20 ms).
   - **Phone kiosk**: On the OnePlus 6 running Chromium kiosk under `phoc`,
     Chromium's Web Audio output and mic input route directly into the phone's
     PipeWire graph over loopback—using the exact same path as desktop web.

2. **Kernel ↔ Local devices via PipeWire (local / headless / phone calls, P1/P4)**
   - When audio must play or capture without a browser tab attached (for example
     a headless kernel, screen-off phone alerts, or cellular voice calls bridged
     from ModemManager), the kernel talks directly to the local PipeWire daemon
     (`pw-play` / `pw-record` or native PipeWire client streams via
     `PIPEWIRE_RUNTIME_DIR`).
   - Call audio bridges the modem's PipeWire voice sink/source with the kernel's
     `listen` / `speak` or `duplex` pipeline so the person's phone number runs
     real cellular/VoLTE calls without leaving PipeWire.

3. **Kernel ↔ Remote terminal real-time audio stream (P3 Duplex / low-latency remote)**
   - Batch/chunked RPC carries P1 Speak and P2 Listen over both loopback and the
     E2EE relay without new transport framing, keeping every subscription event
     well below the 16 KiB `event_envelope_bytes` budget.
   - Full-duplex interactive voice over WAN benefits from low-latency framing
     (Opus over WebRTC via `str0m` or dedicated binary relay frames), added in
     P3 while preserving E2EE and zero-knowledge relay isolation.

## Kernel vs client responsibilities

| Concern | Owner | Notes |
| --- | --- | --- |
| Speech model catalog, lazy download, SHA-256 verification, idle unload | Kernel | Under `<private runtime state>/dictation/` and `.../voice/`. Never bundled in the binary. |
| Spoken-version preparation (strip code, diffs, raw logs, truncate) | Kernel | Single implementation in `apps/kernel/src/voice/spoken.rs` shared by web, TUI, iOS, and calls. |
| Authoritative answer hook (including hidden panes) | Kernel | Hooks settled turns (`OperationalHistoryStore::record_prompt_settlement`), independent of mounted UI panes. |
| Local TTS / STT execution & cloud HTTP/WS calls | Kernel | Direct HTTP (`ureq` via `outbound_dial`, `redirects(0)`) / WS (`tokio-tungstenite`), never provider SDKs. |
| Vault keys for optional cloud voice providers | Kernel | Per-user Vault handles (`voice-<sha256(owner)>-<provider>`), read uncached into `Zeroizing<String>`. |
| Duplex tool bridge to Chariox agent | Kernel | Duplex front invokes the Room's agent through kernel tool dispatch; permissions still go through one owner card. |
| Phone call policy & ModemManager control | Kernel | Allowlist/rules evaluated in kernel; D-Bus / `mmcli` via `bounded_process`. |
| Mic capture, Web Audio playback, prompt-bar controls, Settings UI | Client | Lazy-loaded on first use in web so `web.initial_bundle_brotli_bytes` stays within budget. |
| Focused agent selection & mute/unmute state | Client + Kernel | Client tracks focused agent (retaining target while its pane is hidden); kernel serves the settled answer audio. |

## Privacy and security

- **Local by default**: Audio never leaves the kernel unless the person
  explicitly chooses a cloud voice provider (`openai`, `elevenlabs`, or a cloud
  `duplex` provider) in Settings.
- **No audio retention**: Captured microphone buffers and synthesized TTS audio
  live only in bounded in-memory buffers and are discarded as soon as the
  utterance completes, cancels, or expires.
- **Vault isolation**: Cloud voice API keys use owner-scoped Vault handles
  (`dictation-<sha256(owner)>-<provider>` and `voice-<sha256(owner)>-<provider>`),
  never cross users on a shared kernel, never leave the kernel, bypass the
  process secret cache so relock/delete applies immediately, and use
  `redirects(0)` with scrubbed errors so provider responses cannot echo keys.
- **No Vault secrets read aloud**: Because the kernel strips/masks Vault values
  before they ever reach model output or history, Vault secrets are never
  synthesized or sent to cloud TTS.
- **Caller authorization**: Voice RPCs follow the same terminal-caller boundary
  as Dictation (`is_terminal_caller()`); agents cannot silently enable audio
  capture, switch providers, or read another user's audio.

## Phase 1: Speak

### Local TTS engine

The kernel uses **Piper** (VITS ONNX) for local neural TTS—fast on both x86_64
and ARM64 CPU (OnePlus 6 Snapdragon 845), self-contained with zero system
packages or C++ compile dependencies added to `chariox-kernel`:

- **Runtime**: Pinned `rhasspy/piper` release `2023.11.14-2` archive for the
  host target (`linux_x86_64`, `linux_aarch64`, `macos_aarch64`, `macos_x64`),
  downloaded lazily on first use with HTTP `Range` resume, verified by exact
  byte size and SHA-256, and extracted safely (rejecting path traversal and
  unsafe links) into `<private runtime state>/voice/runtime/`.
- **Default English voice model**: `en_US-ljspeech-medium` (63,531,379 bytes,
  ~61 MiB, 22,050 Hz, **Public Domain** LJ Speech dataset) plus its JSON config
  (4,972 bytes) from immutable `rhasspy/piper-voices` commit
  `0e65c26a78e9a841beb05f417d0240aca74d38cb`, verified by exact byte size and
  SHA-256. Spanish (`es_ES-carlfm-x_low`, 28,130,791 bytes, 16,000 Hz,
  **Public Domain**) is supported via the same pinned catalog when language
  `es` is selected.
- **Downloaded component licences** (kept strictly out-of-process):
  - `rhasspy/piper` (`2023.11.14-2`): **MIT**.
  - `onnxruntime` (bundled in the Piper archive): **MIT**.
  - `piper-phonemize` (MIT) dynamically links `libespeak-ng` (**GPL-3.0-or-later**):
    for licence isolation, Piper MUST remain a separately downloaded standalone
    executable invoked out-of-process over stdin/stdout—never statically or
    dynamically linked into `chariox-kernel`.
  - `en_US-ljspeech-medium` and `es_ES-carlfm-x_low`: **Public Domain**
    (redistribution permitted without non-commercial or research-only limits;
    research-only voices such as Blizzard 2013 `lessac` are explicitly avoided).
  - `whisper-base-q5_1` (existing dictation model): **MIT** (`openai/whisper` /
    `ggerganov/whisper.cpp`).
- **Lifecycle**: Runs via `bounded_process` with hard timeouts and output byte
  caps; idle worker resources release after 5 minutes (matching Whisper's
  `RELEASE_MODEL_AFTER = 300s`).
- **Optional cloud voices**: OpenAI (`POST https://api.openai.com/v1/audio/speech`,
  `gpt-4o-mini-tts`, `response_format: "pcm"`, 24 kHz) and ElevenLabs
  (`POST https://api.elevenlabs.io/v1/text-to-speech/<voice_id>?output_format=pcm_24000`,
  `eleven_flash_v2_5`, 24 kHz).

### Spoken version of an agent's answer

Before synthesis, `apps/kernel/src/voice/spoken.rs` converts raw Markdown into
concise speech:

1. Remove fenced code blocks (` ``` ` / `~~~`), diffs (`diff --git`, `@@`, `+++`,
   `---`), ANSI escapes, stack traces, and raw log lines.
2. Simplify Markdown: keep link labels (`[text](url)` → `text`), strip bare URLs
   and images, remove formatting markers (`**`, `*`, `_`, `#`, `>`), keep short
   inline code tokens while dropping long command/path blobs, turn bullet lists
   into sentence breaks.
3. Trim at a clean sentence boundary within a short spoken budget (default 480
   characters, ~20–30 seconds of speech). If an answer consisted solely of code
   or logs with no prose, emit a short cue ("Done. I updated the code.") so the
   user still hears completion without raw syntax.

### Prompt bar UX and hidden panes

- Reuse the prompt mute control from mobile (`data-action="toggle-mute"`,
  matching `PhonePromptSound` in `chariox-cloud#934`) on desktop too, sitting
  beside the microphone button in `.prompt-toolbar`—no separate second button.
- Default state is muted. Clicking unmute lazily loads the voice chunk (keeping
  initial bundle bytes flat). If no voice is configured yet, it opens a compact
  portal menu matching `DictationModelMenu` (Download local voice / Voice
  settings / Not now). Settings holds one **Voice** section containing both
  Dictation and Speech output using the existing row components.
- When unmuted, the client subscribes to the focused agent's turn completions
  and requests spoken audio from the kernel. If the user hides that agent's pane
  (or switches desks), the active spoken target remains subscribed so completed
  answers still read aloud until the user focuses a different agent or clicks
  mute. Clicking mute while speaking aborts the in-flight request and stops Web
  Audio playback immediately.

## Phase 2: Listen (streaming dictation and barge-in)

- **Streaming dictation**: Rather than waiting for Stop to upload all audio, the
  browser streams 16 kHz mono PCM frames in small chunks (~0.5–1 s) as the user
  speaks. The kernel runs bounded rolling-window Whisper transcription on the
  growing upload buffer (`TranscribePartial`) and returns stable + tentative
  partial text so words appear in the prompt composer while speaking. On Stop,
  `Transcribe` produces the final text and discards the buffer.
- **Conversation mode with barge-in**: When both Listen and Speak are active in
  conversation mode, the browser monitors microphone voice activity (RMS energy
  threshold with hangover) while an answer is playing. Detecting user speech
  immediately stops Web Audio playback locally (< 50 ms), sends `CancelSpeak` to
  abort any remaining kernel synthesis, and starts capturing the user's
  interruption seamlessly.

## Phase 3: Duplex capability

- A duplex session connects the kernel to a `duplex`-tagged speech model (via
  `outbound_dial::connect_websocket` + user's Vault key, zero provider SDKs).
- The duplex model receives live audio from the person and speaks back directly
  with native turn-taking and barge-in, holding a single tool definition
  (`ask_chariox_agent`) routed through the normal kernel prompt path to the
  Room's Chariox agent (running on its official harness—never a second agent
  path).
- Apps declaring `capabilities.voice = ["duplex"]` trigger setup validation that
  shows only `duplex`-tagged providers.

## Phase 4: Calls (ModemManager + PipeWire)

- On Linux phones (Mobian/OnePlus 6), the kernel integrates with ModemManager
  (`org.freedesktop.ModemManager1.Modem.Voice` / `Call`, via `mmcli` / D-Bus
  behind a `ModemBackend` trait) and bridges call audio through PipeWire.
- **Person's rules (`CallPolicy`)**: Inbound and outbound calls are governed by
  explicit kernel-enforced rules—allowed numbers/contacts, auto-answer vs ask
  the owner first, quiet hours, maximum call duration, designated call agent
  (`CallAgentSpec`: provider, model, account, voice engine mode), and outbound
  call confirmation—tested deterministically against `MockModemBackend` and on
  the Debian VM (`lima-phone1-vm`).
- **Full-duplex voice engine under the designated call agent (row 1053)**:
  One designated call agent (Phone settings: provider/model/account, running on
  the phone's kernel) supervises calls while a live full-duplex voice model
  (**OpenAI Realtime** or **Gemini Live**, over official WebSocket JSON
  protocols with zero provider SDKs and owner-scoped Vault API keys) talks
  directly to the caller (`apps/kernel/src/calls/duplex_call.rs`,
  `apps/kernel/src/voice_capabilities/gemini_live.rs`).
  - **Matching agent restriction**: By default
    `CallAgentSpec.require_matching_agent_provider` pairs full-duplex voice with
    a matching agent provider via `VOICE_PROVIDERS` (`openai` ↔ `codex`,
    `gemini` ↔ `antigravity`). Through `CallService::start_call_voice` /
    `DaemonApp::start_call_voice`, `auto` mode automatically starts the local
    cascade `CallAgentSession` (`StartedCallVoice::Cascade`) when a matching
    Vault key is missing or locked or the agent mismatches; explicit `duplex`
    mode refuses with a plain actionable reason (`voice_no_key`,
    `voice_vault_locked`, or `calls_duplex_agent_mismatch`).
  - **Supervision**: The kernel speaks/enforces the mandatory disclosure first,
    streams live redacted caller and voice-model transcript lines to the
    supervising call agent, injects mid-call guidance (`inject_guidance`) via
    live protocol directives without reading internal headers aloud, delegates
    tool/context questions through `ask_chariox_agent` (`SpokenAgentToolBridge`),
    handles immediate barge-in (`sink.stop_playback()`), supports `hand_over()`
    (stopping the voice engine while leaving the modem call active for the
    person), and supports `hang_up()` + max-duration teardown.
- Hardware-only cells (`AP-11` VoLTE/call audio on O2 & Vodafone, `AP-12`
  on-device Snapdragon 845 TTS speed, `AP-13` kiosk mic) stay marked
  `BLOCKED: device` until the OnePlus 6 arrives.

## Protocol shapes (proposed; awaiting allocated local version > 1032)

Relay peer protocol stays unchanged (`460`) for P1 and P2.

### P1 Speak (`LocalDaemonRequest::Voice(VoiceRequest { command })`)

```text
VoiceCommand (serde tag = "op", snake_case, deny_unknown_fields):
  Status
  DownloadModel
  SetService { service: VoiceProvider }        // local | openai | elevenlabs
  ClearService
  SetVoice { voice: Option<String> }           // e.g. "en_US-ljspeech-medium", "alloy"
  SetLanguage { language: Option<String> }     // ISO 639-1, e.g. "en", "es"
  SpeakText {
    text: String,
    #[serde(default)] raw: bool,               // false => prepare_spoken_text()
    context: Option<VoiceContext>,             // { session_id, agent_id } for Vault unlock
  }
  SpeakAgentAnswer {
    session_id: String,
    agent_id: String,
    prompt_id: Option<String>,                 // None => latest settled completed turn
  }
  ReadAudioChunk {
    utterance_id: String,
    offset: u64,
  }
  CancelSpeak {
    utterance_id: Option<String>,              // None => cancel caller's active utterance
  }

VoiceResult (serde tag = "event", snake_case, deny_unknown_fields):
  Status { status: VoiceStatus }
  UtteranceReady {
    utterance_id: String,
    spoken_text: String,
    sample_rate_hz: u32,
    total_bytes: u64,
    truncated: bool,
  }
  AudioChunk {
    utterance_id: String,
    offset: u64,
    pcm_base64: String,                        // <= 128 KiB decoded per chunk
    eof: bool,
  }
  Cancelled {
    utterance_id: Option<String>,
  }
```

### P2 Listen streaming extension (additive on `DictationCommand`)

- `TranscribePartial { upload_id, context }` → `DictationResult::PartialTranscript { text, stable_prefix, language, processed_bytes }` (does **not** consume the upload buffer).

### P3 Duplex & P4 Calls (reserved shapes)

- `VoiceCommand::Capabilities` → lists registered providers with `{ id, display_name, capabilities: [listen | speak | duplex], configured, ready }`.
- `VoiceCommand::StartDuplex` / `StopDuplex` / `DuplexAudio` for P3.
- `CallCommand::{Status, SetPolicy, PlaceCall, AnswerCall, HangupCall, ListCalls}` for P4.

## Acceptance cells

Every non-device cell runs on a disposable kernel (`CHARIOX_HOME` under
`~/.chariox/dev/voice/`) with the real built web terminal and headless Chrome;
audio output is verified programmatically by recording PCM/WAV and transcribing
it back with Whisper (no human ears required):

| Cell | Phase | Verification |
| --- | --- | --- |
| `VO-01` | P1 | Local Piper download (size + SHA-256 verified), synthesize spoken agent answer, record audio, transcribe back with Whisper → matches expected sentence. |
| `VO-02` | P1 | Spoken version strips fenced code blocks, diffs, raw logs, URLs; truncates cleanly at sentence boundary; code-only reply yields concise cue. |
| `VO-03` | P1 | Web prompt bar unmute toggle (lazy-loaded, `web.initial_bundle_brotli_bytes` unchanged): focused agent finishes answer while its pane is hidden → Web Audio receives & plays spoken answer; mute stops playback immediately. |
| `VO-04` | P1 | Optional cloud TTS (OpenAI / ElevenLabs) uses per-user Vault key, `redirects(0)`, scrubbed errors, relocked Vault refused cleanly. |
| `VO-05` | P2 | Streaming dictation of recorded speech sample yields progressive partial transcripts while speaking and accurate final text on stop. |
| `VO-06` | P2 | Conversation mode barge-in: speaking while TTS plays stops playback within measured latency budget (< 150 ms) and captures the interruption. |
| `VO-07` | P3 | Provider registry tags (`listen` / `speak` / `duplex`), App declaring `duplex` filters setup to only duplex providers; duplex voice front calls Chariox agent as a tool. |
| `VO-08` | P4 | Mocked ModemManager + `CallPolicy` rules: inbound allowed call answered & bridged, disallowed caller declined/gated, outbound call obeys owner rules. |
| `AP-11` | P4 | Call audio + VoLTE on O2 and Vodafone — `BLOCKED: device` (awaiting OnePlus 6). |
| `AP-12` | P4 | On-device TTS speed on Snapdragon 845 — `BLOCKED: device` (awaiting OnePlus 6). |
| `AP-13` | P4 | Kiosk mic under phoc + PipeWire — `BLOCKED: device` (awaiting OnePlus 6). |

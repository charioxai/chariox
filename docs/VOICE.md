<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->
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
  their manifest (`Capabilities.voice`), which derives `RequiredFeature::Voice`.
- Until the kernel wires the `Voice` protocol, App voice setup gating, and App
  voice host APIs, `verify_app` (and `chariox-app-package` `pack`/`validate`)
  omits `RequiredFeature::Voice` so App installation refuses `capabilities.voice`
  packages with `IncompatibleProtocol` (`app_install_package_incompatible_protocol`)
  before any approval prompt or authority grant rather than promising an unwired
  capability.
- Once App voice setup and host APIs are wired, Chariox will re-enable
  `RequiredFeature::Voice` and filter the voice provider picker during App setup
  to only providers tagged with every capability the App requires, refusing
  setup cleanly when no matching provider is configured or available.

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

### How long models stay loaded

A model leaves memory five minutes after its last use. For a person who has turned on talking to the locked phone, the
speech recognition model, the voice check and the local voice stay without a time limit, because loading them takes longer
than a question; they are loaded a few seconds after the phone is locked. They go within seconds when less than an eighth
of the memory is left, when the phone warns of a low battery, and above 75 °C, but not while somebody talks
(`speech_rest.rs`).

A phone loads one model at a time, on its small cores: first the one for the words, then the voice check, then the voice
that answers. Unlocking the phone ends a load of the speech recognition model, and no further model begins to load.

### Local TTS engine

On a phone with the speech library (see [dictation](DICTATION.md)), that library speaks the same Piper voices, and only the
pronunciation comes from the small program in Piper's package, which stays a process of its own
(`calls/piper_voice.py`). Everywhere else Piper's own program speaks.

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
  caps; idle worker resources release after 5 minutes, as with
  the speech models. See [how long models stay](#how-long-models-stay-loaded).
- **Optional cloud voices**: OpenAI (`POST https://api.openai.com/v1/audio/speech`,
  `gpt-4o-mini-tts`, `response_format: "pcm"`, 24 kHz) and ElevenLabs
  (`POST https://api.elevenlabs.io/v1/text-to-speech/<voice_id>?output_format=pcm_24000`,
  `eleven_flash_v2_5`, 24 kHz). On the locked phone nobody can repair a cloud voice that fails, so the phone's own voice
  says the rest of the answer when the Vault is locked, the service refuses, or its first sound does not come within 2 s.
  A voice that has begun is heard to the end of its sentence, and without a voice of its own the phone waits for the
  chosen one. The agent's Room says why, once for each reason until the chosen voice speaks again (`answer_voice.rs`).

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

**Recognition languages (row 1246).** Dictation's `set_languages {languages,
auto_detect}` holds each person's languages (ISO 639-1, main first, 1 to 8) and, as
a separate explicit choice, detection of any language. Until the person chooses,
status reports the phone's language (the kernel host's locale, else `en`) with
`languages_chosen: false`. Recognition (`dictation/languages.rs`,
`RecognitionLanguages`): Whisper forces one selected language, with several it detects
among those only, and with `auto_detect` it detects any language. Remote speech
services get the language only when there is exactly one. The cascade reads the
same choice once when the conversation opens (`LocalCallTranscriber::for_phone_call`).
With Whisper it uses the primary language, or detects once on the first turn if the
person chose automatic detection, and keeps that language until hangup.
`DictationService::recognition_languages(owner)` is provided as the in-memory accessor
for kernel callers that hold a `DictationService` (such as live voice once wired). The
spoken output's `Voice set_language` is a separate setting.

**Measured on the OnePlus (public FLEURS audio, 6 clips per language, offline decode
after the endpoint):**

| model | EN WER | ES WER | time to text p50, EN / ES |
|---|---|---|---|
| Whisper base Q5_1 (deployed) | 8.9% | 9.1% | 4.8 / 5.3 s, about 4.7 s whatever the length |
| Whisper small Q8_0 | 6.5% | 5.2% | 15.8 / 16.8 s |
| Whisper large-v3-turbo Q8_0 | 4.8% | 2.6% | 89 / 91 s |
| Parakeet TDT 0.6B v3 int8 | 3.2% | 5.8% | 2.6 / 3.1 s (0.31 x audio) |
| Canary-180M-Flash int8 | 7.3% | 4.6% | 3.6 / 4.1 s |

Once the person has [fetched it](DICTATION.md#the-better-model-of-a-phone), the phone uses Parakeet for both local dictation and cascade
recognition. It recognizes its 25 supported languages jointly. It cannot force
a decoder language or identify the language of a result. The phone checks the
selected languages for support and leaves the transcript language tag empty.
The person's EN/ES replay still determines whether this choice meets the target.

The cascade starts loading the model during the greeting. During speech Parakeet
decodes one short caption at a time, at most once per second using the latest two
seconds. Tentative caller text updates the same sequence in the active phone view.
Only the full, final turn reaches the agent and history. After 160 ms of silence
it starts decoding while the 760 ms endpoint timer continues. Resumed speech
discards that hypothesis. Only a confirmed endpoint can deliver text.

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

## Live voice conversations (row 1248)

A person talks with one of their agents the way a caller talks with the call agent: a live voice model speaks with
them and the agent thinks and acts. It is the same engine as live calls (`DuplexSessionManager` in
`voice_capabilities`); only the audio ends differ. A call has the modem line; a conversation has a client's
microphone and speaker.

- **Start.** `VoiceConversation { command: { op: "start", target: { session_id, agent_id }, attachment_id } }` from
  the client that will hold the microphone. The conversation joins the agent's Room as the person. The kernel
  checks that the Room is the caller's and picks a live service whose key is saved: OpenAI Realtime first, then
  Gemini Live. It asks for a Vault unlock only when the Vault hides which keys exist. A person has one open
  conversation at a time.
- **Turns in the pane.** Each `ask_chariox_agent` call from the live model is submitted through the ordinary
  `SubmitPrompt` dispatch as that person from the conversation's own attachment (detached when it ends), so it lands as a normal turn in the agent's pane with the
  same access checks. The kernel waits for that prompt to settle and gives the live model the answer, stripped of code
  and logs by `SpokenAgentToolBridge`. A turn longer than 10 minutes answers "still working". A turn that ends with no
  output answers that too.
- **Audio up.** `push_audio { conversation_id, seq, pcm_base64 }`: 16 kHz mono s16le, at most 64 KiB per frame. A
  repeated `seq` is ignored. The kernel resamples to the live service's input rate.
- **Down: the `voice_conversation` feed** (`WatchKernelResources`, params `{ conversation_id }`). It sends `ready`
  (the view), `state` (`listening | thinking | speaking`), `caption { line, speaker: person | voice, text }` (the
  whole line so far; the same `line` replaces it), `audio { seq, sample_rate_hz, pcm_base64 }`, `stop_playback`
  (barge-in or speaker off: drop queued audio) and `ended { reason }`. When no client watches for 15 s the
  conversation ends, so a closed tab never leaves a paid session open.
- **Speaker.** `set_speaker { speaker: false }` stops audio frames and the conversation continues in captions.
  Mic mute is the client's: it stops sending frames.
- **Agents.** Agents get no voice tool yet: asking the person to talk needs its own card type (`<agent> wants to
  talk`, Talk / Not now), which waits for Miguel's decision, and ending a conversation comes with it as one on-demand
  tool so the agent catalog stays inside its committed budget. Until then an agent asks in words and the person
  presses Talk or ends the conversation.
- **CLI.** `chariox voice conversations | end ID | speaker ID on|off`.
- **No live voice.** Talk uses its own live-voice setting (`VoiceStatus.talk_live_voice`, set with
  `VoiceCommand::SetTalkLiveVoice`, shown as **Voice in Talk** in Settings → Voice), separate from calls'
  `live_voice`. When Talk's live-voice setting picks the step-by-step voices (no key saved, live voice
  off, or the Vault stays locked), the conversation still starts, with `engine: step_by_step { reason }`. It runs on
  the cascade call's parts: the energy endpointer (`BargeInDetector`), the call recognizer in the person's language
  (`LocalWhisperCallTranscriber`), the same person's prompt to the agent, and the person's speech output service for
  the answer. Speech over the answer stops it.
- **Read aloud (`read_aloud { target }`).** The prompt-bar speaker with no conversation: the kernel follows the
  agent's reply text as the provider writes it (published by the output fan-out to `VoiceService::replies()`), says
  each sentence as soon as it is complete with the person's speech output service, and says the rest when the reply
  goes quiet for 1.2 s. Same feed, `engine: read_aloud { service }`, no microphone. Talking replaces it; starting a
  read-aloud for another agent replaces the earlier one.

## Phase 4: Calls (ModemManager + PipeWire)

- On Linux phones (Mobian/OnePlus 6), the kernel integrates with ModemManager
  (`org.freedesktop.ModemManager1.Modem.Voice` / `Call`, via `mmcli` / D-Bus
  behind a `ModemBackend` trait) and bridges call audio through PipeWire.
- Device-specific call audio comes from the device pack (`docs/DEVICE_SERVICE_V1.md`): the OnePlus 6 device pack's
  manifest asks for the kernel's built-in q6 DSP bridge (`audio`: `builtin:qcom-q6-dsp`) and gives its card and
  mixer names; its call-audio kernel modules come from the public SDM845 BSP. Without a pack the call audio is generic.
- **Person's rules (`CallPolicy`)**: Inbound calls are governed by
  explicit kernel-enforced rules—allowed and blocked numbers, auto-answer vs ask
  the owner first, quiet hours, and maximum call duration—tested deterministically
  against `MockModemBackend` and on the Debian VM (`lima-phone1-vm`). Outbound
  calls an agent places dial when asked without a confirmation card and are not
  checked against the inbound block list (only emergency numbers remain refused).
- **Calls on the kernel (protocol 1026, row 1029)**: a `gdbus monitor` child follows ModemManager on the
  system bus (it moves to zbus with the device services); after each call or modem signal the kernel reads
  ModemManager's calls (`mmcli`) and brings its calls in line, so a call answered or ended in the phone shell shows
  too. A new incoming call goes through `CallPolicy`: blocked numbers (or `reject_all`) are declined, the default
  (`ask_owner`) rings, allow-listed numbers under `auto_answer_allowed` are answered for the kernel's call voice.
  A ringing call is one `incoming_call` card on the kernel-wide board (every client of the owner and the Inbox,
  operation `call:<kernel>:<modem>:<call>`, titled with the ringing phone's name, no passkey): Answer, Decline or Agent answers (until agents take calls, Agent answers leaves the call ringing with `agent_unavailable` and raises the card again), first answer wins, it closes when the call
  stops ringing. `LocalDaemonRequest::Call(CallRequest { command })` (owner only):
  `status | place {number, handler} | answer {call_id, handler} | decline | hangup {call_id} |
  send_dtmf {call_id, tones} | set_audio_route {call_id, muted, speaker} | read {call_id, after_seq} | history {before_ms?, limit}`; replies
  `status | call {call, lines, next_seq} | history {calls} | emergency_number {number}`. An agent never calls an
  emergency number (112, 110, 911, 999, 000 and the SIM's list): `place` with an agent handler answers
  `emergency_number` and dials nothing; the person's own call is never blocked. Every change is stored in the
  `durable_calls` history (one row per call until the owner deletes it, without audio) and moves the `calls` kernel resource.
  The person's call starts with the microphone live. Mute cuts the codec microphone and unmute restores the
  saved input. The bridge checks the mixer after each change, including speaker switches through callaudiod.
  An agent's call starts with the microphone cut.
  CLI: `chariox call ACTION [CALL_ID|NUMBER]`.
- **One call agent per phone (Miguel 12-11)**: `CallPolicy.call_agent` is the person's choice `{provider, model,
  account_id|null}` (Phone settings write it with `set_policy`). The phone checks the account against its own
  provider accounts and sets the agent up itself: it keeps the agent it set up before (its provider, model and account
  changed to the choice) while that agent is in a Room of the phone's current owner, and otherwise makes a new one in
  the owner's `Phone` Room (made when missing). Which Room and agent that is stays the phone's own record
  (`calls/call_agent.json`), never on the wire. `status` returns `call_agent {provider, model, account_id, name,
  state: ready | busy | {unavailable: {reason}}}`: an agent of the phone's previous account, or one that was removed,
  is unavailable with that reason in plain words until the next choice sets it up again. Only it answers and places calls: every other agent gets `call_agent_only` ("Only this
  phone's call agent answers and places calls. Ask it with chariox.call.request (number and goal)."). Any agent of
  the owner asks it with `request_call {number, goal, requester?}` (the tool `chariox.call.request` on this kernel,
  the Call request through the owner's gateway from another kernel; the only Call op open to agents); the call
  agent places the call and, when it hangs up, sends the asking agent one message that says how the call ended. That
  agent reads what was said by itself, for this call only (`chariox.call.read` or `read` with its call id).
  Any agent of the owner lets the call agent take over the call the person is talking on with
  `chariox.call.let_agent_take_over {call_id, instruction}` (row 1802), only when the person asked it to during that
  call (their own prompt; never a text message, a schedule, another agent or a guest) and never on an emergency call.
  No call agent: Agent answers and call requests are refused with "Choose a call agent in Phone settings."; the
  person's own calls work. `instruct` is the person's guidance from every client (typed or dictated): never said
  to the caller, kept on a ringing call for the agent that answers, and listed in the audit row (`guidance`) and the
  summary notice.
- **An agent on a call (row 1029 B5)**: the person hands a call to the phone's call agent (`answer`/`place` with the
  `agent {instruction}` handler, or the ringing card's Agent choices when `CallPolicy.call_agent` is set). The kernel answers
  with the call audio of `DspCallBridge` (microphone cut at the codec), opens the call's streams (`arecord`/`aplay`
  on the DSP PCMs), and runs row 1037's voice loop on its own thread (`run_call_voice_duplex`: voice detection and
  barge-in, local recognition, Piper). The kernel says the disclosure first ("Hello, this is the automated assistant of
  the person you called."), then the card's line. One prompt starts the agent's turn; that turn is the call. The
  agent talks with `chariox.call.speak {text, wait}` (returns reply, interrupted, instruction, silence,
  person_took_over or ended). A caller who spoke first is heard before the proposed words are queued
  (`spoken_chars: 0`, and `not_said` tells the agent plainly). Row 1297: an
  answer that arrives while the caller is talking is never thrown away. The voice loop holds it until the caller's
  end of speech (at most 5 s, so line noise cannot silence the agent) and then plays it; caller words recognized
  meanwhile reach the agent as usual and never cancel it. Words are refused only before they are queued (caller words
  already waiting, or a reply already open), with `not_said`. A hang-up says queued words before the line closes,
  and words cut by the end of the call are not reported as said. The log records each hold
  (`calls.agent.reply_held`) by call id and duration. On incoming calls the greeting is the first turn. The agent listens for the caller
  or 20 seconds of quiet starting at the last playback frame. Empty transcriptions and noise annotations
  leave that deadline unchanged. One reply can be queued per turn. With `wait: false`, `queued` acknowledges playback
  and `waiting` indicates a turn already in progress.
  The agent can also use `note`, `send_dtmf` (up to 6 tones), `hand_over` (a 20 s card), and ends with
  `hang_up {farewell, summary}`; the summary is the audit row's and a notice to the person. `status`, `place` and
  `answer` come with a watched modem: `place` dials when the person or the agent's instructions ask (no confirmation;
  every client sees the call with Hang up and Take over) and never dials an emergency number;
  `answer` needs a prompt the person sent while that call rang. The person steers with `instruct` and takes the
  call with `take_over` (the phone's own client): the agent's voice stops at its next 20 ms frame and the
  microphone goes back. Every line of the transcript is in `read` and in the `calls` resource; it is stored with
  the audit row at the end. The call talks through the cascade (`voice_mode: cascade`) or a live voice
  (`voice_mode: duplex`, row 1053 below).
- **Live voice under the designated call agent (row 1053)**: a live voice model talks with the caller and the
  call agent supervises it. Chariox is provider-agnostic: every live provider sits behind one adapter
  (`voice_capabilities::duplex::DuplexFrontTransport`, official WebSocket protocols, no SDKs): **OpenAI Realtime**
  (GA, `gpt-realtime-2.1`) and **Gemini Live**. The live voice is the person's choice, not the call agent's, and
  calls and Talk each keep their own choice in Settings → Voice: `VoiceStatus.live_voice` (`VoiceCommand::SetLiveVoice`)
  for calls and `VoiceStatus.talk_live_voice` (`VoiceCommand::SetTalkLiveVoice`) for Talk. The owner's agents can
  change either choice in the same way (`voice set_live_voice` / `voice set_talk_live_voice`) with no confirmation
  card. Each provider's key is in the Vault (the per-owner voice entry; the voice `capabilities` reply names each
  provider's `vault_key` and whether it is `configured`).
  On the page, **Agent voice in calls** under Call agent and **Voice in Talk** under Voice each offer "Live" (`auto`)
  or "Standard" (`off`). Each says when Live cannot talk because the key is missing or the Vault is locked, and the
  call row also says, after a call whose live voice failed, what the machine said about it: whether an account has
  credit is only known from a call. A call that runs keeps its voice.
  - **Which voice a call uses** (`LiveVoiceSettings::pick`, through `CallService::plan_call_voice` and
    `CallService::check_call_voice_ready` before the call is answered, handed over, or placed, for the owner of the
    call agent's Room): `auto` (default) uses the chosen live provider, or with none chosen the first one whose key is
    saved; without that key, or with the Vault locked, the call talks through the cascade when the phone's own local
    voice (Piper runtime + model) is downloaded, and the audit's `voice_fallback` says why. `off` uses the cascade.
    When the phone's own local voice is not downloaded and live voice cannot be used (row 2224), the call agent is not
    offered on the ringing card and the card explains why; no call is accepted, dialed, or handed over without a voice
    that can speak.
  - **On the call** (`calls/live_voice.rs`): the voice gets the disclosure as its first words, the person's
    instruction and the call rules; the caller's number is not sent. Caller audio streams to the service; its
    replies are paced onto the line in 20 ms frames, and caller speech flushes them at once (barge-in). The call
    agent keeps its `chariox.call.*` tools: `speak` returns what the caller said (`heard`) with what the voice
    answered (`voice`), its text becomes guidance the voice says next, `question` delivers the voice's
    `ask_chariox_agent` question and the agent's next words are the answer. Both sides are transcript lines.
  - **Early replies** (row 1334, OpenAI on calls only): the service ends the caller's turn after 0.3 s of silence and
    starts its reply, which nobody hears yet. `calls/turn_end.rs` decides when the caller has finished: after 1.0 s of
    silence, or 2.0 s when their words lead on to more (English and Spanish) or are not written down yet. Until then
    the reply's audio, its questions to the call agent and the caller's words all wait, so the agent acts on nothing.
    When the caller goes on, the reply is stopped and removed from the service's conversation. Each call logs
    `calls.voice` "replies started early" with the number of dropped replies and their tokens, and each turn
    `calls.voice.turn` "the caller has finished". `CHARIOX_CALL_EARLY_REPLIES=off` brings back the service's own turn
    end. In the timing below, `endpoint` is the call's decision, not the service's.
  - **Hand-over (row 1845)**: what the agent says first when the person hands it an open call is the same on every
    call, so its sound is made once per voice and wording and kept (`calls/opening.rs`, `<calls>/openings`, 8 files at
    most, owner only). It is made while the person talks on a call, in a session of its own that gets the words and
    nothing about the call. At the hand-over the phone plays it at once and the call's voice connects behind it; what
    the caller says meanwhile (10 s at most) goes to that voice first. Without a kept sound the call waits for the
    voice's own opening line as before. The phone's own voice keeps its first sentences in memory the same way.
  - **Fallback** (row 2224). If live voice cannot start, the kernel uses the phone's downloaded voice
    and records why in `audit.voice_fallback`. Without a downloaded voice, it returns `call_no_voice_ready`
    before answering, dialing or taking the microphone away from the person.
    During a call, transient outages keep the call open. The kernel staggers reconnect attempts and plays
    one local hold phrase after 2 seconds of mid-answer silence when available. If live voice cannot recover,
    the downloaded voice takes over the same streams, says a short apology and notifies the agent with
    `voice_changed`. During a temporary outage of that voice, queued sentences keep their order until it
    recovers. If no voice can recover, the kernel ends the call and tells the person why.
  - **What the person is told** (row 1965, `runtime/state/call_voice_notice.rs`): one inbox notice per call when the
    live voice could not start, stopped during the call or was not used (Vault locked, key missing), with the true
    reason. A person who chose no live voice and never had one on a call is not told about a missing key or a locked
    Vault. The first call on which `auto` uses a saved key says so once for each service.
  - **Timing**: every reply is marked `speech_end`, `endpoint`, `response_start`, `first_audio`, `line_audio`
    (`calls/turn_timing.rs`, see Response latency); the call audit's `voice_timing` holds each interval's p50/p95
    and count, plus greetings, interruptions and unanswered turns, and each reply logs one `calls.voice.turn` line
    with stage times only.
  - **Drill stand-in**: `CHARIOX_DUPLEX_VOICE_ENDPOINT_OPENAI` / `_GEMINI` point a kernel at a stand-in service
    (`wss://`, or `ws://` on loopback only); the audit names it "(drill stand-in)".
- Hardware-only cells (`AP-11` VoLTE/call audio on O2 & Vodafone, `AP-12`
  on-device Snapdragon 845 TTS speed, `AP-13` kiosk mic) stay marked
  `BLOCKED: device` until the OnePlus 6 arrives.

### When the call agent cannot go on (row 1273)

A turn of the call agent that ends in failure while it is on a call — including a
usage limit, mid-call auth failure (without waiting for interactive sign-in
recovery), prompt dispatch runtime error, provider error or missing model — goes to
`call_agent_turn_failed` (`runtime/state/call_agent_failure.rs`). A completed,
answered-elsewhere or cancelled turn does not count here (see row 1981 below). `AgentConversation::agent_failed`
clears any queued agent speech, makes the voice say "One moment, please." at once,
notes the reason in the transcript, and stops late agent speech/DTMF/hang-up/hand-over
tool calls from talking over the hand-over. The kernel then raises the same
`call_hand_over` card the agent's `hand_over` uses, so the phone and the desktop
banner can take the call. The card names the account and, for a limit, when it is
back. While the card waits, the caller hears a hold line every 8 s. The person also
gets a high-priority inbox notice. If nobody takes the call, the kernel says goodbye,
ends the call, and the post-call notice says why. Phone-call turns never arm an
automatic `UsageLimitStop` continuation (so finished calls cannot redial hours later).
The call agent is Ready only while its account is signed in and not at its usage
limit; otherwise it is `unavailable` with the account (and reset time for a limit),
and incoming calls ring the person. Once the account recovers, resets, or is switched
in Phone settings, Voice is Ready again.

The agent can also end its turn normally while the call goes on (row 1981). Nothing gives it a new turn, so
nobody would answer the caller. When a caller then waits for an answer, the watchdog of
`runtime/state/call_agent_stall.rs` sees it within about 2 s and the same steps follow: "One moment, please.",
the card, the hold line, the inbox notice and the goodbye. With a live voice, which answers the caller itself,
this happens only when that voice waits for the agent's answer to its question.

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
- Calls are `LocalDaemonRequest::Call` (protocol 1026, keypad tones from 1027, Phase 4 above).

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
| `VO-08` | P4 | Mocked ModemManager + `CallPolicy` rules: inbound allowed call answered & bridged, disallowed/blocked caller declined or gated, agent outbound call dials without confirmation card (refusing emergency numbers). |
| `AP-11` | P4 | Call audio + VoLTE on O2 and Vodafone — `BLOCKED: device` (awaiting OnePlus 6). |
| `AP-12` | P4 | On-device TTS speed on Snapdragon 845 — `BLOCKED: device` (awaiting OnePlus 6). |
| `AP-13` | P4 | Kiosk mic under phoc + PipeWire — `BLOCKED: device` (awaiting OnePlus 6). |

## The owner's voice on calls (row 1409)

A phone number can be faked. When a call comes from the owner's number, the machine compares the caller's voice with the
owner's and gives the call agent a hint if it is another voice. **The hint only makes the agent more careful. A voice that
fits gives no right and changes no answer:** a recording or a copy of the owner's voice often fits too.

- **Off until the owner records their voice** in Settings > Voice (20 s of speech). Only calls from the owner's number are
  compared; other people's voices never are. It needs the phone's speech runtime (`CHARIOX_PHONE_STT_RUNTIME`).
- **When:** after a pause, once the caller has said 5 s, on the last 5 to 10 s of speech. Two results in a row must say
  "another voice". A voice that fits later in the call takes the hint back. A failed or unsure check changes nothing.
- **What happens:** the agent treats the caller as unknown and takes a message, and never mentions the voice to them. The
  call's transcript gets a note for the owner (`calls/caller_voice.rs`).
- **The voice print is personal data.** It is one private file (`0600`) under `<private runtime state>/owner-voice/`,
  outside the database. No answer, log, diagnostic file or copy to another machine contains it, and recordings are never
  stored. Deleting it removes the file and, with the last one, the model. A backup program that reads the whole disk
  would copy the file; Chariox cannot prevent that.
- **Model:** 3D-Speaker CAM++ zh-en for sherpa-onnx (Apache-2.0), 28,281,165 bytes, checked against its SHA-256, fetched
  with the first recording. It runs in its own process with low priority and leaves memory when it is
  idle ([how long models stay](#how-long-models-stay-loaded)).
- **Measured on open recordings over a simulated phone line, 10 s of speech:** another voice was noticed in 83 of 100
  tries; the owner was called another voice in 1 of 879. A 5 minute call used 13 s of processor time on an arm64 server.
  Not measured: real calls, the phone's own speed, heat and battery, a voice with a cold, children, siblings.

# On-Device Voice Identity, Wake Word, and Lock-Screen Voice Trigger (Row 1409)

**Status:** Design note (L22 implementation prerequisite)  
**Target hardware:** OnePlus 6 (`enchilada`, Qualcomm Snapdragon 845: 4× Kryo 385 Gold A75 @ 2.8 GHz + 4× Kryo 385 Silver A55 @ 1.77 GHz, 6–8 GB RAM, WCD934x audio codec, MAX98927 speaker amp, Mobian/Debian ARM64, `phoc` + Chromium kiosk, PipeWire + WirePlumber + `callaudiod`, ModemManager)  
**Scope:** Kernel-authoritative design for three capabilities:
1. On-device speaker verification with anti-spoofing/liveness, call-agent identity signal, and tiered lock-screen assistant access.
2. Opt-in, low-power, on-device `'Hey <assistant name>'` wake word with Assistant focus and Room-agent delegation.
3. Lock-screen double-press power button voice trigger with zero always-on power cost.

---

## 1. Architectural Principles & Existing Seams

Per `AGENTS.md` and `docs/VOICE.md`, the kernel is the sole authority for voice models, verification verdicts, lock-screen policy, wake-word triggers, and agent routing. Clients (kiosk web UI, remote web terminal, CLI) stay thin controls and audio endpoints.

| Existing seam in OSS | Role in this design |
| --- | --- |
| `apps/kernel/src/voice/` & `apps/kernel/src/dictation/` | Lazy model download with exact byte size + SHA-256 verification under `<private runtime state>/voice/`, out-of-process worker isolation (`bounded_process`), `300s` idle model unload (`docs/DICTATION.md`, `docs/VOICE.md`), adaptive 20 ms PCM16 VAD (`dictation/streaming.rs`). |
| `apps/kernel/src/calls/voice_driver.rs`, `agent_call.rs`, `duplex_call.rs`, `runtime/state/call_tools.rs` | Cellular call 16 kHz capture loop (`run_call_voice_duplex_owned`), cascade `chariox.call.speak` tool replies, and full-duplex `DuplexGuidance` injection. |
| `apps/kernel/src/device/lock.rs`, `runtime/router/dispatch.rs:138-175` | `LockController` (`chariox_locked`, `shell_locked`, `screen_blanked`, exponential PIN backoff) and `authorize_device_lock()` enforcing the device-screen lock boundary. |
| `apps/kernel/src/device/display.rs` | Backlight observation (`bl_power`) and `logind` `Session.SetBrightness` panel wake. |
| `apps/kernel/src/local/api/types/assistants.rs` (L21) & `chariox.send_agent_message` | Named Assistants (`AssistantView { assistant_id, name, ... }`) and cross-Room agent messaging. |
| `devices/oneplus6/bundle/audio/chariox-ringd`, `udev/70-chariox-volume-keys.rules`, `lockdown/kiosk-session`, `provision-phone.sh` | Active-seat `evdev` reader (`select()` loop, zero polling), `TAG+="uaccess"` per-device udev grant, `phoc` + Chromium kiosk lifecycle, `logind` power/suspend config, `callaudiod` `AudioMode` & WCD934x hardware mic mux sync. |

**Hard invariants:**
- **Local by default, zero raw audio retention:** Enrollment and verification PCM stays in bounded memory buffers and is discarded immediately after embedding extraction. Only compact numeric embeddings and metadata are stored on disk (`0600` via `write_private_file`).
- **Voice never replaces PIN for high-privilege actions:** On-device speaker verification + anti-spoofing unlocks only a low-privilege lock-screen Assistant session. Vault, payments, secrets, settings, and external-mutation approvals always require PIN unlock (and Vault passphrase if Vault is locked).
- **Zero call-audio interference:** Wake-word and lock-screen voice capture immediately yield to active cellular calls (`callaudiod` `AudioMode == 1` / `CallService` active call) and never touch `CDC_IF TX7 MUX` or DSP call PCMs.
- **No licence or compile bloat in `chariox-kernel`:** All new neural models use permissive licences (Apache-2.0 / MIT) and run in a separately downloaded, SHA-256-pinned out-of-process ONNX worker binary (mirroring Piper in `docs/VOICE.md`), keeping `chariox-kernel` build time, link size, and GPL isolation untouched.

---

## 2. On-Device Speaker Verification & Anti-Spoofing

### 2.1 Model Candidates & SD845 Resource Budgets

All models run at 16 kHz mono s16le PCM (identical to `dictation/streaming.rs` and `calls/voice_driver.rs`) inside a single persistent out-of-process ONNX Runtime worker (`chariox-voice-id`, ARM64 NEON/dotprod CPU, idle-unloaded after `300s`).

#### Speaker Embedding Models

| Model | Licence | Embedding | Disk (int8 ONNX) | Loaded RSS | Latency (2 s audio, SD845) | VoxCeleb1-O EER | Notes |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **3D-Speaker `CAM++` (Recommended primary)** | Apache-2.0 | 192-d | ~7.2 MB | ~20–25 MB | ~35–55 ms (2× Gold) / ~95–130 ms (2× Silver) | ~0.73–1.1% | Best accuracy/size ratio; strong multilingual (EN/ES/ZH) and noisy-room/codec robustness. |
| **NeMo `TitaNet-Small`** | Apache-2.0 | 192-d | ~6.5 MB | ~18–22 MB | ~30–45 ms (2× Gold) | ~1.15% | Fastest fallback; slightly higher EER on short (<1.5 s) utterances. |
| **SpeechBrain `ECAPA-TDNN` (512-ch)** | Apache-2.0 | 192-d | ~22 MB | ~45–60 MB | ~75–110 ms (2× Gold) | ~0.80% | Proven baseline, but ~3× larger disk/RAM for similar EER to `CAM++`. |

#### Anti-Spoofing / Liveness Models

| Model | Licence | Input | Disk (int8 ONNX) | Loaded RSS | Latency (2–4 s audio, SD845) | Role |
| --- | --- | --- | --- | --- | --- | --- |
| **`AASIST-L` (Recommended primary)** | MIT | Raw 16 kHz PCM | ~0.2–0.4 MB (~85K params) | ~10–14 MB | ~18–30 ms (2× Gold) | End-to-end spectro-temporal graph attention; detects both loudspeaker replay (PA) and neural TTS/voice-clone artifacts (LA/DF) with no separate LFCC front-end. |
| **`LCNN-LFCC` (Fallback)** | Apache-2.0 | 60-d LFCC | ~1.2 MB | ~12 MB | ~12–18 ms (2× Gold) | Simpler CNN baseline if `AASIST-L` ops need simplification in ONNX export. |

**Combined verification budget (cold-to-warm on SD845):**
- **Disk footprint:** ~7.6 MB models + ~12 MB shared ARM64 `libonnxruntime` (can share the ONNX Runtime shared library directory with Piper's runtime bundle if versions align, or pin independently under `<private runtime state>/voice/runtime/`).
- **Peak RSS while active:** **~35–40 MB** total (`CAM++` + `AASIST-L` + worker overhead), released completely after `300s` idle.
- **End-to-end verification latency:** **~60–90 ms** per 2 s utterance on 2× Gold cores — runs in parallel with Whisper transcription (~250–600 ms on SD845), adding **~0 ms perceived wall-clock latency** to voice commands!

### 2.2 Enrollment Flow & Dual-Band Calibration

1. **Owner-only gated setup (requires unlocked phone + PIN):**
   - Settings -> Voice -> **Voice identity** guides the owner through **5 short, phonetically diverse phrases** (~2.5–3.5 s each, ~15–20 s total speech, localized to the owner's selected language e.g. EN/ES).
   - Each phrase is checked on-device before acceptance:
     - Active speech duration `1.5 s ..= 4.5 s` (via `dictation/streaming.rs` VAD).
     - Estimated SNR `>= 10 dB` and clipped samples `< 1%`.
     - Pairwise cosine similarity against prior accepted phrases `>= 0.65` (rejects background voices or botched takes immediately).
2. **Dual-band centroid synthesis (zero extra user effort):**
   - From the same 5 in-memory enrollment PCM clips, the kernel computes **two** L2-normalized centroids before discarding the PCM:
     - **`wideband_centroid` (16 kHz full-band):** used for on-device microphone (lock screen, wake word, direct dictation).
     - **`telephony_centroid` (bandpass 300–3400 Hz + 8 kHz down/upsample simulation):** used for PSTN/VoLTE cellular calls (`AlsaCallBridge`), where narrowband codec distortion otherwise shifts cosine similarity downward by `0.08–0.15`.
3. **Storage & deletion:**
   - Stored at `<private runtime state>/voice/identity/<owner_sha256>/profile.json` (`0600`, `write_private_file`): schema version, model SHA-256, `wideband_centroid` (192×f32), `telephony_centroid` (192×f32), per-phrase embeddings (5×192×f32 for dispersion calibration), enrollment timestamp, and optional small bundled impostor cohort S-norm stats (~150 KB).
   - **Never stores raw PCM/WAV.** One-tap **Delete voiceprint** removes the file and zeroes in-memory embeddings immediately. Model upgrade automatically invalidates mismatched `model_sha256` and prompts re-enrollment.

### 2.3 Verification Scoring & Verdict Bands

For each candidate utterance (`>= 1.2 s` active speech; shorter bursts return `insufficient_speech`):
1. Compute `speaker_score`: cohort-normalized cosine similarity against `wideband_centroid` (local mic) or `telephony_centroid` (cellular call).
2. Compute `liveness_score`: `AASIST-L` bona-fide probability `0.0..=1.0` (on local mic, optionally combined with dual-mic high-frequency/near-field consistency when WCD934x dual-mic capture is active).
3. Emit a structured `VoiceVerificationVerdict`:

| Verdict | Criteria (initial targets; tuned on physical OnePlus 6 in Phase 4) | Effect |
| --- | --- | --- |
| `matched_owner` | `speaker_score >= 0.72` (wideband) / `>= 0.64` (telephony) **and** `liveness_score >= 0.65` | Allows lock-screen `VoiceAssistant` tier; reports verified match to call agent. |
| `spoof_suspected` | `liveness_score < 0.45` (regardless of `speaker_score`) | Rejects lock-screen open; warns call agent explicitly of possible replay/clone. |
| `uncertain` | `speaker_score` in `[0.55, 0.72)` or `liveness_score` in `[0.45, 0.65)` or speech `< 1.2 s` | On lock screen: offers one dynamic verbal challenge (short random 3-digit / 2-word phrase verified by Whisper + embedding) or PIN; on call: tells call agent identity is unconfirmed. |
| `mismatch` | `speaker_score < 0.55` | Rejects lock-screen open, increments lock voice-failure counter; warns call agent. |
| `not_enrolled` | No active voiceprint for owner | Lock screen requires PIN; call agent receives `not_enrolled`. |

### 2.4 Liveness & Anti-Spoofing Threat Model (Honest Boundaries)

| Attack class | Mitigation | Residual risk & defense-in-depth |
| --- | --- | --- |
| **Static recording played over a phone/laptop speaker** (most common real-world attack) | `AASIST-L` PA/LA detection + optional dynamic 1-shot verbal challenge (Whisper transcript match + embedding on the same utterance) when `liveness_score` is borderline or acoustic conditions shift. | Dynamic challenge defeats static recordings with high confidence; `AASIST-L` catches most replays on the very first utterance. |
| **Offline neural voice clone / TTS** (ElevenLabs, XTTS, CosyVoice played through speaker) | `AASIST-L` detects both neural vocoder artifacts and loudspeaker replay coloration simultaneously. | High-end studio playback + future vocoders can narrow the detection margin. |
| **Real-time low-latency neural voice conversion** | `AASIST-L` + short response-time window on dynamic challenge. | **Explicit non-goal to treat voice as equivalent to PIN:** this is precisely why voice verification NEVER unlocks Vault, payments, secrets, or settings. |
| **Brute-force / repeated probing on unattended phone** | After **3 consecutive failed/spoofed** voice attempts while locked, lock-screen voice access suspends until the next successful PIN unlock (persisted in `LockController`, reusing `failed_attempts` discipline). | Prevents unlimited black-box probing of the decision boundary. |

### 2.5 Call-Agent Identity Signal ("Is This Really Miguel?")

**Exact codebase seam:**
- **Cascade call path (`apps/kernel/src/calls/voice_driver.rs` & `agent_call.rs`):**
  - When `session.ingest_frame(...)` returns `FrameAction::Transcribe` (`voice_driver.rs:125`), the kernel already owns the complete 16 kHz caller utterance buffer.
  - Dispatch speaker verification (`telephony_centroid` + `AASIST-L`) in parallel with `session.take_transcription()` on that exact PCM buffer (0 extra audio streams, 0 latency penalty).
  - Maintain a **per-call rolling identity tracker** (`CallVoiceIdentityTracker`: last utterance verdict + multi-turn aggregated score across the last 3 caller utterances >= 1.5 s, because a 6 s aggregate across 2–3 turns cuts telephony EER roughly in half!).
  - Surface `caller_identity` in:
    1. `chariox.call.speak` tool return JSON (`apps/kernel/src/runtime/state/call_tools.rs`),
    2. `chariox.call.status` (`CallSnapshot`),
    3. `durable_calls` audit metadata (verdict + confidence only, never audio).
- **Full-duplex call path (`apps/kernel/src/calls/duplex_call.rs`):**
  - Tap the inbound caller PCM stream in `duplex_call.rs` using the same adaptive VAD segmentation; whenever the rolling verdict transitions (`not_yet_evaluated -> matched_owner | mismatch | spoof_suspected`), push a kernel-generated `DuplexGuidance` system note into the live voice session (e.g., `"Kernel voice check: caller voice matches Miguel (confidence 0.84, 2 turns). Treat as advisory; never disclose Vault secrets or approve payments over a phone call."` or `"Kernel voice check: caller voice does NOT match Miguel (possible impersonation/replay). Do not share private info; offer to hand over to Miguel."`).
- **Hard policy invariant on cellular calls:** PSTN narrowband compression degrades anti-spoofing cues (`>3.4 kHz` spectral features are stripped by the carrier). Therefore, even `matched_owner` on a cellular call is strictly an **advisory signal** for the call agent — it **never** authorizes Vault access, payments, or device unlock over a phone call.

### 2.6 Lock-Screen Tiered Assistant Access vs PIN Wall

Today `apps/kernel/src/runtime/router/dispatch.rs:147-175` (`authorize_device_lock`) enforces a binary lock: when `LockController::is_locked()` is true for a device-screen caller, nearly all requests fail with `device_locked`.

In L22, `LockController` (`apps/kernel/src/device/lock.rs`) adds a scoped, time-bounded **in-memory** sub-state:

```rust
pub struct VoiceAssistantLockSession {
    pub session_id: String,
    pub assistant_id: String,
    pub verified_at_ms: u64,
    pub expires_at_ms: u64,      // rolling 60s idle TTL, hard 5 min cap
    pub verification_score: f32, // audit/telemetry only
}
```

**Critical invariant:** `chariox_locked` remains `true` and `LockState.locked` remains `true` for the entire lifetime of `VoiceAssistantLockSession`. The phone desktop, Rooms list, Mail, Browser, Settings, and Vault remain hidden behind the lock screen; the kiosk renders only a dedicated **Lock-Screen Assistant Sheet** (voice waveform, active Assistant transcript, **Unlock with PIN**, and **Close/Lock**).

#### Kernel-Enforced Capability Matrix While `chariox_locked == true`

| Category | Allowed in `VoiceAssistantLockSession`? | Kernel enforcement seam |
| --- | --- | --- |
| Focus & prompt target Assistant (`assistant_id` only), stream `Speak` TTS, `Dictation` / voice capture for this turn | **YES** | `authorize_device_lock()` allows scoped `Assistants` + `Prompt` (restricted to `session.assistant_id`) + `Voice`/`Dictation` for the verified `session_id`. |
| Non-sensitive read queries (weather, web search, reminders/timers, general Q&A, Room status summary) | **YES** | Normal Assistant turn execution with `lock_tier = LockScreenVoice` propagated on `KernelCommand` / prompt context. |
| **Vault & Secrets** (`ManageCredentialVault`, `UnlockCredentialVault`, `RequestVaultSecret`, `chariox.vault.*`, Vault fill/capture) | **NEVER — PIN REQUIRED** | Refused at `dispatch.rs` and runtime tool broker with `code: "pin_required_for_action"`. |
| **Payments** (payment card approvals, checkout/financial cards) | **NEVER — PIN REQUIRED** | Refused at interaction/card resolution and Vault payment gate. |
| **Device & Account Settings** (`DeviceCommand::*` mutations, PIN changes, provider login/logout/transfer, kernel access grants, `/sudo`) | **NEVER — PIN REQUIRED** | Refused at `authorize_device_lock()` and `runtime/kernel_access`. |
| **Outbound external actions & approval cards** (`mail_send`, `sms_send`, `call.place`, destructive shell/file tools, any owner confirmation card) | **NEVER — PIN REQUIRED** | Any tool raising an owner confirmation card while `chariox_locked == true` marks the card `requires_pin_unlock = true`; the kernel refuses approval until `LockCommand::Unlock` succeeds. |
| **Private personal data on lock screen** (Mail inbox body, SMS history, contacts) | **Configurable — OFF by default** (`allow_personal_reads_on_lock_screen = false`) | Enforced by checking `lock_tier` in app/device read dispatchers; default refuses with `"Unlock your phone to read Mail or Messages."` |

When an Assistant turn hits a PIN-required boundary, the kernel speaks a plain-words prompt (*"Enter your PIN to approve sending that email."*) and reveals the existing PIN pad inside the lock overlay. Entering the PIN calls `LockCommand::Unlock`, clears `chariox_locked`, and immediately lets the pending card proceed without losing the Assistant turn.

---

## 3. Opt-In `'Hey <assistant name>'` Wake Word & Routing

### 3.1 Why Open-Vocabulary KWS (Dynamic Assistant Names)

Chariox lets the owner create and rename Assistants freely (`AssistantView.name` in `apps/kernel/src/local/api/types/assistants.rs`, e.g., `"Nova"`, `"Ops Lead"`, `"Casa"`). Fixed-keyword wake-word engines (e.g., per-phrase trained `openWakeWord` classifiers) break as soon as an Assistant is renamed.

#### Wake-Word Engine Comparison on SD845

| Candidate | Licence | Supports arbitrary `'Hey <assistant name>'`? | Disk / RSS | Active-speech CPU (1× A55 Silver core) | Verdict |
| --- | --- | --- | --- | --- | --- |
| **Energy gate -> `Silero VAD v5` -> `Sherpa-ONNX Zipformer-3.3M KWS` (Recommended)** | MIT (`Silero`) + Apache-2.0 (`Sherpa-ONNX`) | **YES — runtime BPE/phoneme keyword list, zero retraining** | ~1.8 MB + ~5.0 MB (~18 MB RSS total) | ~0.4% in silence (energy gate only); ~5–8% during ambient speech | Best fit for dynamic Chariox Assistant names + multilingual EN/ES support. |
| **`openWakeWord` (prefix `"Hey Chariox"`) + Whisper burst** | Apache-2.0 | Partial (requires fixed prefix; `"Hey <name>"` needs Whisper on every `"Hey"` false trigger) | ~5 MB + Whisper ~200 MB | ~6–10% + frequent Whisper wake spikes | Higher false-trigger heat spikes in noisy rooms because `"Hey"` alone is too short. |
| **Porcupine (Picovoice)** | Proprietary | No (cloud-compiled keys, account-locked) | — | — | **Rejected:** violates OSS boundary and offline-first rule. |

### 3.2 Two-Stage Low-Power Pipeline & Duty Cycle

```
[PipeWire 16 kHz mono capture] (paused during calls / mic mute / low battery)
       │  20 ms frame (640 B)
       ▼
Stage 0a: Cheap RMS + ZCR energy gate (in-process Rust, <0.2% of 1× A55)
       │  passes only when frame > adaptive_floor + 6 dB (typically <10% of day)
       ▼
Stage 0b: Silero VAD v5 (int8 ONNX, 32 ms frames, ~1.5% of 1× A55)
       │  speech probability >= 0.50 (keeps 1.8 s rolling PCM ring buffer)
       ▼
Stage 1:  Sherpa-ONNX Zipformer-3.3M KWS (streaming 160 ms chunks on A55 only)
          Keywords synced dynamically from owner's `AssistantView` list:
          `HEY <ASSISTANT_NAME>` (+ `HEY CHARIOX` -> default assistant)
       │  keyword match + 0.5 s debounce
       ▼
Stage 2:  Speaker Verification (`CAM++` + `AASIST-L`) on the ring buffer
          (required if locked; optional filter if unlocked to ignore other people)
       │  `matched_owner` (or unlocked with speaker filter off)
       ▼
Kernel emits `VoiceWakeEvent` -> wakes display, focuses `<assistant_id>`,
chimes, streams post-wake audio directly into Whisper / Duplex without requiring a pause!
```

### 3.3 Exact Power & Thermal Budget (OnePlus 6 SD845)

- **Default state:** **OFF** (`wake_word.enabled = false`) -> **0 mW**, 0 resident worker processes, 0 open PipeWire capture streams.
- **Opted-in standby (quiet room, screen off, ~85–90% of day):**
  - WCD934x ADC + DMIC bias + PipeWire 16 kHz graph: **~35–55 mW**.
  - Stage 0a energy gate pinned to Silver A55 cores (`sched_setaffinity` cores 0–3, `nice +10`, `SCHED_BATCH`): **~10–20 mW** (<0.5% of 1× A55).
  - **Total quiet standby budget:** **~50–80 mW** (~0.40–0.64% battery/hour on OnePlus 6's ~12.5 Wh battery).
- **Opted-in ambient speech (conversation/TV nearby, VAD open, KWS streaming on 1× A55):**
  - Stage 0b + Stage 1 streaming KWS: **~80–140 mW** incremental (**~130–200 mW** total; stays strictly on A55 Silver cores so A75 Gold cores stay idle and skin temperature stays flat).
- **Hard thermal, battery, and audio-arbitration guardrails:**
  - **Auto-pause conditions (kernel-enforced):**
    1. Cellular call active (`callaudiod` `AudioMode == 1` or `CallService` active call) -> immediately close PipeWire capture before call routing touches the codec.
    2. Active manual dictation or duplex voice session -> pause KWS until session ends.
    3. Battery `< 15%` and not charging (configurable floor) -> pause and surface subtle status in Settings -> Voice.
    4. SoC / battery thermal zone `>= 42 °C` -> pause for 5 min cooldown to prevent compounding heat.
    5. Hardware mic muted / privacy toggle off -> pause immediately.
  - **Model residency:** Only `Silero VAD` + `Zipformer-3.3M KWS` (~18 MB RSS) stay resident while opted in. `CAM++`, `AASIST-L`, `Whisper`, and `Piper` remain lazy-loaded with `300s` idle unload.

### 3.4 Focusing Named Assistants & Routing Room Agents via Assistant

1. **Direct Assistant focus (`"Hey Nova, ..."`):**
   - Keyword table maps normalized phrase -> `assistant_id` (updated automatically whenever an Assistant is created, renamed, deleted, or set default).
   - Minimum name safety: single-syllable or `< 3` character Assistant names (e.g., `"A"`, `"Bo"`) automatically require the two-word `"Hey <name>"` trigger with a higher KWS threshold (`+0.15`) to avoid false wakes; Settings warns if an Assistant name is too short for reliable wake detection.
   - Because the ring buffer captures speech immediately following the wake phrase, `"Hey Nova, what's on my calendar?"` flows as **one seamless utterance** (no "Hey Nova" ... *beep* ... pause required), while a bare `"Hey Nova"` opens the sheet, plays the listen chime, and waits up to 6 s for the command.
2. **Room agents via Assistant (`"ask <agent> in <room>"`):**
   - Wake words target **Assistants only**, never individual Room agents directly (keeps KWS false-accept rate low and respects Room isolation).
   - When the user says *"Hey Nova, ask `p1l20` in `L21` for status"* (or via double-press power):
     - The kernel attaches a compact, read-only `voice_routing_hint` (list of the owner's active Room names and agent aliases — names/IDs only, zero message content or secrets) to the Assistant's prompt context.
     - The focused Assistant resolves `<agent>` and `<room>` using existing kernel tools (`chariox.list_session_agents` / `chariox.send_agent_message` across rooms), sets `reply_requested: true` (and `urgent: true` for interactive voice queries), and speaks back either the reply (if returned within the voice wait window) or a concise confirmation (*"I asked p1l20 in L21 and I'll let you know when it replies."*).
     - **Lock-screen security preservation:** If the turn originated from `VoiceAssistantLockSession`, the forwarded message carries the same lock-screen policy tag (`origin_lock_tier = lock_screen_voice`) so any downstream Room agent action that opens a sensitive approval card still pauses behind the PIN wall.

---

## 4. Double-Press Power on Lock Screen (Zero Always-On Power Cost)

For users who keep `'Hey <assistant name>'` **off** (the default), double-pressing the physical power button provides instant hands-free voice input with **0 mW always-on microphone or KWS power**.

### 4.1 Exact OnePlus 6 `evdev` / `udev` / `logind` / `kiosk-session` Seam

Mirrors the proven `"Volume keys"` implementation in `devices/oneplus6/bundle/audio/chariox-ringd` and `devices/oneplus6/bundle/udev/70-chariox-volume-keys.rules`:

1. **Hardware input device (`udev`):**
   - On OnePlus 6 (SDM845 Mobian), the power button is exposed on `evdev` as `pm8941_pwrkey` emitting `EV_KEY` / `KEY_POWER` (`116`).
   - Add `devices/oneplus6/bundle/udev/70-chariox-power-key.rules`:
     ```udev
     # Grant active seat owner read access to the power button evdev node for
     # lock-screen double-press voice trigger without broad input group access.
     SUBSYSTEM=="input", KERNEL=="event*", ATTRS{name}=="pm8941_pwrkey", TAG+="uaccess"
     ```
   - `chariox-ringd` discovers the device via `/sys/class/input/event*/device/name` (matching `pm8941_pwrkey`, with capability bitmask fallback for `KEY_POWER` on other Linux phones in test VMs).

2. **`systemd-logind` power-key arbitration:**
   - Extend `/etc/systemd/logind.conf.d/chariox-no-suspend.conf` (written in `devices/oneplus6/provision-phone.sh:174-180`):
     ```ini
     [Login]
     HandlePowerKey=ignore
     HandlePowerKeyLongPress=poweroff
     HandleSuspendKey=ignore
     HandleLidSwitch=ignore
     IdleAction=ignore
     ```
   - Setting `HandlePowerKey=ignore` stops `logind` from initiating immediate shutdown on short presses, while `HandlePowerKeyLongPress=poweroff` (plus the Qualcomm PMIC ~10 s hardware hard-reset) preserves safe shutdown and recovery.

3. **Edge-detection state machine in `chariox-ringd` (zero polling CPU):**
   - `chariox-ringd` already runs as the active seat owner (`chariox-ringd.service`) alongside `kiosk-session` (`phoc` + Chromium) with a blocking `select()` loop over `evdev` file descriptors.
   - Add the power-key `fd` to that exact `select()` set with a clean 3-gesture state machine:
     - **Double-press (`2× KEY_POWER value=1` within `350 ms`):**
       - If a cellular call is active (`AudioMode == 1`): **do not** trigger voice assistant (avoid colliding with call mic or screen wake).
       - Otherwise: cancel any pending single-press blank timer, check proximity sensor (`/sys/bus/iio/devices/*/in_proximity_raw`, ignore if pocket-covered), wake the display immediately if blanked (`wlr-randr --output DSI-1 --on` + restore saved backlight via `logind` / `display.rs`), fire a subtle `feedbackd` haptic tick, and send a single local RPC to `chariox-kernel` over the local Unix socket:
         `DeviceCommand::VoiceTrigger { source: PowerDoublePress }`.
     - **Single-press (screen was blanked):**
       - Wake screen immediately on the **first** press edge (0 ms perceived wake lag!). If a second press arrives within `350 ms`, transition straight into `PowerDoublePress` voice listen instead of re-blanking!
     - **Single-press (screen was awake):**
       - Wait `350 ms` for a possible second press; if none arrives, blank the display (`wlr-randr --output DSI-1 --off`) and engage lock if configured (`LockCommand::Lock` / auto-lock policy). *(Configurable to `0 ms` instant-blank if user disables double-press power trigger in Settings.)*
     - **Long-press (`>= 1500 ms` held):** Handled by `HandlePowerKeyLongPress=poweroff` (or future Chariox power menu).

4. **`kiosk-session` & Kernel Handshake (< 150 ms to live listening):**
   - On `DeviceCommand::VoiceTrigger { source: PowerDoublePress }`, `chariox-kernel` **immediately** opens a short-lived PipeWire 16 kHz capture stream (matching `apps/kernel/src/voice/pipewire.rs` pattern, using `pw-record` / native PipeWire capture via `PIPEWIRE_RUNTIME_DIR`) and plays a short listen chime — **without waiting for Chromium's renderer to repaint from blanked display**.
   - Simultaneously, `chariox-kernel` bumps the `device` / `lock` watch channel (`Panels::tell` + `LockController::notify_state_change`), which the kiosk Chromium tab (`kiosk-session`) receives over its existing `WatchKernelResources` subscription and renders the **Lock-Screen Voice Assistant Sheet** (waveform + default assistant name + PIN unlock button).
   - Capture lifecycle:
     - **No speech within 5 s:** close mic cleanly, dismiss sheet, and re-blank screen if it was blanked before the trigger (prevents pocket battery drain).
     - **Speech detected:** run VAD endpointing -> parallel `CAM++` + `AASIST-L` verification + `Whisper` STT.
       - If **unlocked**: deliver transcript directly to default/active Assistant.
       - If **locked** and verdict is `matched_owner`: open `VoiceAssistantLockSession` and deliver transcript to the Assistant under the lock-screen policy tier (§2.6).
       - If **locked** and verdict is `uncertain`: prompt once for a short random verbal challenge (or PIN).
       - If **locked** and verdict is `mismatch` / `spoof_suspected` / `not_enrolled`: discard transcript, increment lock voice-failure counter, and show PIN pad (*"Couldn't verify your voice. Enter your PIN to unlock."*).

---

## 5. Proposed L22 Protocol & Storage Surface (No Protocol Bump in This Design PR)

When L22 implementation starts (single coordinated protocol bump per phase):

- **Device / Lock types (`apps/kernel/src/local/api/types/device.rs`):**
  - `DeviceCommand::VoiceTrigger { source: VoiceTriggerSource }` (`PowerDoublePress`, `WakeWord`).
  - `LockState` adds `voice_assistant_session: Option<VoiceAssistantLockSession>` (keeping `locked: true` and `chariox_locked: true`).
  - `LockCommand` adds `CloseVoiceAssistantSession` (used by the lock-screen sheet's Close/Lock button).
- **Voice Identity & Wake Word RPCs (`apps/kernel/src/local/api/types/voice.rs`):**
  - `VoiceIdentityCommand`: `Status`, `EnrollStart`, `EnrollPhrase { upload_id }`, `EnrollFinish`, `Delete`, `Configure { allow_lock_screen_assistant, allow_personal_reads_on_lock_screen }`.
  - `WakeWordCommand`: `Status`, `Configure { enabled, sensitivity, pause_below_battery_pct }`.
- **Call Identity Signal (`apps/kernel/src/local/api/types/calls.rs` & `call_tools.rs`):**
  - `CallerVoiceVerification { status, confidence, liveness, evaluated_turns, evaluated_secs }` attached to `CallSnapshot` and `chariox.call.speak` tool responses.
- **State layout under `<private runtime state>/voice/`:**
  - `runtime/chariox-voice-id` (+ pinned ONNX Runtime libs), verified by exact byte size & SHA-256.
  - `models/campp-int8.onnx`, `models/aasist-l-int8.onnx`, `models/silero-vad-v5.onnx`, `models/kws-zipformer-3.3m-int8/`.
  - `identity/<owner_sha256>/profile.json` (`0600`, embeddings & metadata only — **never raw audio**).
  - `identity/settings.json` (`0600`, opt-in flags & thresholds).

---

## 6. Phased L22 Implementation & Verification Plan

| Phase | Deliverable | Key Tests & Real OnePlus 6 Verification |
| --- | --- | --- |
| **L22-P1** | **Double-press power + Lock-Screen Assistant Tier** (`70-chariox-power-key.rules`, `logind` config, `chariox-ringd` gesture state machine, `LockController::VoiceAssistantLockSession`, kernel PIN wall in `dispatch.rs`, kiosk lock-screen voice sheet). | Unit tests for double-press/single-press timing & `AudioMode == 1` suppression; kernel tests proving Vault/payments/settings/approval cards ALWAYS return `pin_required_for_action` while `VoiceAssistantLockSession` is active; physical OnePlus 6 blanked-screen double-press drill (< 150 ms to mic live, 5 s silence auto-reblank). |
| **L22-P2** | **On-Device Speaker Verification + Anti-Spoofing + Call-Agent Signal** (`chariox-voice-id` worker, `CAM++` + `AASIST-L` pinned downloads, 5-phrase dual-band enrollment, `voice_driver.rs` + `duplex_call.rs` `caller_identity`, lock-screen verification gate + 3-strike lockout + dynamic challenge). | Deterministic fixture tests (genuine vs impostor vs replay vs empty/short clip, dual-band telephony test, 3-strike lockout, `TestTempDir` zero-leak); physical OnePlus 6 benchmark verifying latency `< 100 ms`, RSS `< 45 MB`, and live replay rejection (recorded Miguel played from a second speaker). |
| **L22-P3** | **Opt-In `'Hey <assistant name>'` Wake Word + Room Routing** (`Energy -> Silero VAD -> Sherpa-ONNX Zipformer-3.3M KWS` pinned to A55 cores, dynamic `AssistantView` keyword sync, Assistant focus + `"ask <agent> in <room>"` hint, call/battery/thermal auto-pause). | Unit tests for dynamic Assistant rename keyword sync, call/battery/thermal auto-pause, and lock-screen Room-delegation PIN boundary; physical OnePlus 6 8-hour standby drain & thermal benchmark verifying quiet standby `<= 80 mW` and skin temp delta `< 1 °C`. |

---

## 7. Open Decisions for Owner Sign-Off Before L22-P1

1. **Lock-screen personal data reads:** Confirm default `allow_personal_reads_on_lock_screen = false` (Assistant answers general/status queries while locked, but asks for PIN before reading Mail bodies, SMS messages, or personal notes aloud).
2. **Single-press power blank latency:** Confirm whether a `350 ms` wait before blanking an awake screen (to distinguish single-press blank from double-press voice) feels crisp enough on OnePlus 6, or whether double-press should trigger **only** when the screen is already blanked/locked (giving `0 ms` instant blank on awake single-press).
3. **Default wake-word auto-pause battery floor:** Confirm `15%` battery (while unplugged) and `42 °C` thermal cutoff for opt-in `'Hey <assistant name>'`.

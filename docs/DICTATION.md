# Kernel dictation

Dictation turns speech into text on the kernel the person is connected to. Every kernel is the
same: the feature is not "local" or "remote", it runs wherever the person's Prompt bar is
connected. Audio goes from the browser to that kernel, end-to-end encrypted like every request, and
is never stored. Local recognition keeps it on that kernel; OpenAI or ElevenLabs sends it to the selected
speech service with the authenticated person’s Vault key.

## Model

The local model downloads on first use after the person agrees in the client.
The phone image installs sherpa-onnx 2.0.4 for Python 3.13 and sets
`CHARIOX_PHONE_STT_RUNTIME` to its isolated package directory. The kernel downloads
the [sherpa-onnx int8 conversion](https://github.com/k2-fsa/sherpa-onnx/releases/tag/asr-models)
of [NVIDIA Parakeet TDT 0.6B v3](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3)
(CC BY 4.0, quantized to int8). The verified 488,251,891-byte archive expands to
four files under `dictation/parakeet-tdt-0.6b-v3-int8`. Allow at least 1.2 GB free
during installation. The same warm CPU worker handles dictation and phone conversations.
It exchanges audio and text through private pipes and releases the model
when it is idle ([how long models stay](VOICE.md#how-long-models-stay-loaded)). On a phone it works on the small
cores, and for who talks to the locked phone it starts on the words at a breath, or between two words when 3.5 s pass
without one. See [recognition quality](VOICE.md#recognition-quality-miguel-2026-12-16-row-1246) for languages and timing.

On other machines the kernel contains the whisper.cpp engine and downloads:

- `whisper-base-q5_1` (whisper.cpp `base`, multilingual, 5-bit quantized): 59,707,625 bytes
  (about 57 MiB), SHA-256 `422f1ae4…8898`, from an immutable revision of the upstream
  `ggerganov/whisper.cpp` repository (`apps/kernel/src/dictation/catalog.rs`).
- Chosen over `tiny-q5_1` (about 31 MiB, roughly half the time) because it is clearly better on
  Spanish ("dengue", "hipótesis") while English was identical on the same samples; about 0.9 s
  to transcribe 15 s of speech and about 200 MB of memory while loaded on a 4-thread CPU.
  The loaded model is released when it is idle
  ([how long models stay](VOICE.md#how-long-models-stay-loaded)).
- The download resumes (`<model>.part`, HTTP `Range`), is verified against the pinned size and
  SHA-256 and is installed under its final name only when it matches; a mismatch removes the partial
  file and reports `failed`. State lives in `<private runtime state>/dictation/`
  (`ggml-base-q5_1.bin`, `settings.json`).

## Settings and first use

Settings has a Dictation section for the selected kernel: Not set up, local recognition, OpenAI or
ElevenLabs. First use offers local download or a link to that section. Choosing either dismisses the
menu for that kernel and browser; later changes go through Settings. Not now leaves setup available.
The kernel persists explicit configuration independently of the downloaded model, so selecting Not
set up preserves that model. Existing downloaded local models and remote selections migrate without
asking again. Opt-in kernel transfer carries configuration and language, but never key values.

API keys use the existing masked Work field and Save to Vault action. The field clears as soon as
submitted; only the owner’s handle and missing/saved/locked state return from the kernel. A locked
Vault displays Vault locked. The new Web terminal has no unlock path yet, so the section adds no
passphrase prompt; unlock through the existing kernel client before reopening the section.

When an owner has already saved an OpenAI (or ElevenLabs) API key in Settings → Voice
(`voice-<sha256(owner)>-<provider>`), dictation reuses that owner-scoped Vault key automatically
unless a dictation-specific key is saved. Until the person explicitly pins a dictation service (or
clears dictation), an unlocked OpenAI key selects OpenAI `gpt-transcribe` first for quality (leaving
`language` unset when multiple languages such as EN+ES are chosen so OpenAI detects each turn) and
falls back cleanly to a ready local model on transient quota or network failures.

## Audio

Browsers record with MediaRecorder, decode and resample to 16 kHz mono 16-bit PCM in the page and
upload it in chunks, so the kernel needs no audio decoders. See `docs/PROTOCOL.md` (603/209).

## Building

`whisper-rs` builds whisper.cpp with CMake and generates bindings with libclang. Kernel build
environments therefore need `cmake`, a C++ compiler and `libclang-dev` (the publication Dockerfile
installs them); the kernel then links `libstdc++` dynamically.

# Kernel dictation

Dictation turns speech into text on the kernel the person is connected to. Every kernel is the
same: the feature is not "local" or "remote", it runs wherever the person's Prompt bar is
connected. Audio goes from the browser to that kernel, end-to-end encrypted like every request, and
is never stored. Local recognition keeps it on that kernel; OpenAI or ElevenLabs sends it to the selected
speech service with the authenticated person’s Vault key.

## Model

The small local model downloads on first use after the person agrees in the client. Every machine uses the whisper.cpp
engine in the kernel with it:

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

### The better model of a phone

A phone offers a second model beside the small one:
[NVIDIA Parakeet TDT 0.6B v3](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3) (CC BY 4.0) in the
[sherpa-onnx int8 conversion](https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/tree/47ae16ffe8296c615b38407145d645adf5f9e8c0),
fetched directly from that immutable commit without an archive unpacking step. In open recordings it makes
about half as many mistakes in English and in Spanish.

- **Where:** on a machine whose hardware description says that it is a phone, with a 64-bit Arm processor and Python 3.13,
  and wherever `CHARIOX_PHONE_STT_RUNTIME` names a speech library the machine came with. Other computers have one model.
- **What the person sees:** Settings → Dictation shows the size of the whole download (674 MiB), the free space it needs
  (2.0 GB, of which 1 GB stays free; less when a stopped download goes on) and its memory (1.2 GB). Nothing is fetched
  before the person presses the button or asks an agent for it.
- **Network:** off Wi-Fi, or on Wi-Fi that counts every byte, the phone asks once more before it uses mobile data. It stops
  when the phone leaves Wi-Fi and when a call comes, says why, and goes on from there the next time.
- **What is fetched:** the four model files (`encoder.int8.onnx`, `decoder.int8.onnx`, `joiner.int8.onnx`, `tokens.txt`,
  671,607,391 bytes total) and, where the phone has no speech library, sherpa-onnx 2.0.4
  (Apache-2.0) with NumPy (BSD-3-Clause), 34,635,397 bytes. Each file is checked against its size and SHA-256 in
  `apps/kernel/src/dictation/catalog.rs`, and the model folder is published atomically only once all four files match.
  The library is tried before it gets its name. All of it lives in `<private runtime state>/dictation/`.
- **The small one stays:** it works until the better one is complete, and on when somebody has chosen a language meanwhile
  that the better one does not know. Settings changes back to it at any time.
- **Languages:** the better model knows 25 European languages. For anybody who has chosen another one it is not offered
  for use, and says so.

One warm process serves dictation and phone conversations. It exchanges audio and text through private pipes and releases
the model when it is idle ([how long models stay](VOICE.md#how-long-models-stay-loaded)). On a phone it works on the small
cores, and for who talks to the locked phone it starts on the words at a breath, or between two words when 5 s pass
without one. See [recognition quality](VOICE.md#recognition-quality-miguel-2026-12-16-row-1246) for languages and timing.
The voice check and the library's way of speaking use a library that was fetched later after the next start of the kernel
(the voice check) or not yet (speaking: Piper's own program goes on).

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

Dictation stays on this machine unless the person explicitly chooses OpenAI or ElevenLabs for
dictation in Settings → Dictation and saves a dictation-scoped Vault key
(`dictation-<sha256(owner)>-<provider>`). Keys saved for Voice or Talk (`voice-<sha256(owner)>-<provider>`)
are never reused for dictation and never switch dictation away from local recognition. When a
remote dictation service is explicitly chosen, transient quota or network failures still fall back
to a ready local model on this machine, while local errors never send audio to a remote service.

## Audio

Browsers record with MediaRecorder, decode and resample to 16 kHz mono 16-bit PCM in the page and
upload it in chunks, so the kernel needs no audio decoders. See `docs/PROTOCOL.md` (603/209).

## Building

`whisper-rs` builds whisper.cpp with CMake and generates bindings with libclang. Kernel build
environments therefore need `cmake`, a C++ compiler and `libclang-dev` (the publication Dockerfile
installs them); the kernel then links `libstdc++` dynamically.

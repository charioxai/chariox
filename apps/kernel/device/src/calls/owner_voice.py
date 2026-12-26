# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Private pipe for one warm speaker model: the voice print of a piece of speech. It keeps, writes and logs nothing.
Request: two little-endian u32 (bytes of float32 audio at 16 kHz; mode: 0 for speech from a call, 1 for speech
from this machine's own microphone, 2 for enrollment near+far print from microphone speech), then the audio.
Microphone speech also counts as a call would carry it: it is heard once as it is and once filtered, and the answer
is the average. Enrollment mode (2) additionally averages the dry microphone vector with two synthetic room responses
(RT60 0.22 s / +3 dB and 0.42 s / -1 dB) so far-field "Hey phone" works without changing live check latency.
Answer: 192 little-endian float32 values of length 1."""
import os
import resource
import signal
import struct
import sys

SECONDS = 30
ENROLL_ROOMS = ((9001, 0.22, 3.0), (9002, 0.42, -1.0))


def phone_band(np, audio):
    """What a call lets through: 300 to 3400 Hz, with soft edges."""
    spectrum = np.fft.rfft(audio)
    hz = np.fft.rfftfreq(len(audio), 1 / 16000)
    keep = np.clip((hz - 200) / 100, 0, 1) * np.clip((3700 - hz) / 300, 0, 1)
    return np.fft.irfft(spectrum * keep, len(audio)).astype(np.float32)


def room_echo(np, audio, seed, rt60, drr_db):
    """Synthetic room impulse response matching the 226-speaker near+far calibration."""
    rng = np.random.default_rng(seed)
    t = np.arange(int(min(0.40, rt60) * 16000))
    h = rng.normal(0.0, 1.0, len(t)) * np.exp(-6.9 * t / (rt60 * 16000.0))
    h[0] = np.sqrt((h[1:] ** 2).sum() * (10.0 ** (drr_db / 10.0)))
    h = h / np.sqrt((h ** 2).sum() + 1e-12)
    n2 = len(audio) + len(h)
    y = np.fft.irfft(np.fft.rfft(audio, n2) * np.fft.rfft(h, n2), n2)[: len(audio)].astype(np.float32)
    peak = float(np.abs(y).max())
    return (0.35 * y / (peak + 1e-9)).astype(np.float32)


def serve(model, runtime):
    sys.path.insert(0, runtime)
    import numpy as np
    import sherpa_onnx

    engine = sherpa_onnx.SpeakerEmbeddingExtractor(
        sherpa_onnx.SpeakerEmbeddingExtractorConfig(model=model, num_threads=1, provider="cpu")
    )

    def heard(audio):
        stream = engine.create_stream()
        stream.accept_waveform(16000, audio)
        stream.input_finished()
        vector = np.array(engine.compute(stream), dtype=np.float32)
        return vector / np.linalg.norm(vector)

    def heard_mic(audio):
        vector = heard(audio) + heard(phone_band(np, audio))
        return vector / np.linalg.norm(vector)

    signal.alarm(0)
    source, answer = sys.stdin.buffer, sys.stdout.buffer
    answer.write(b"L")  # loaded
    answer.flush()
    while header := source.read(8):
        signal.alarm(SECONDS)
        size, mode = struct.unpack("<II", header)
        if not size or size % 4 or size > 10 * 16000 * 4:
            raise ValueError("Invalid audio length")
        audio = source.read(size)
        if len(audio) != size:
            raise EOFError
        audio = np.frombuffer(audio, dtype="<f4")
        if mode == 2:
            dry = heard_mic(audio)
            far = sum(heard_mic(room_echo(np, audio, seed, rt60, drr)) for seed, rt60, drr in ENROLL_ROOMS)
            far = far / np.linalg.norm(far)
            vector = dry + far
            vector = vector / np.linalg.norm(vector)
        elif mode == 1:
            vector = heard_mic(audio)
        else:
            vector = heard(audio)
        answer.write(vector.astype("<f4").tobytes())
        answer.flush()
        signal.alarm(0)


if __name__ == "__main__":
    signal.alarm(SECONDS)
    # A crash must not leave the speech on disk.
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    os.nice(10)
    serve(*sys.argv[1:])

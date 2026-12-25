"""Private pipe for one warm speaker model: the voice print of a piece of speech. It keeps, writes and logs nothing.
Request: two little-endian u32 (bytes of float32 audio at 16 kHz; 1 for speech from this machine's own microphone,
0 for speech from a call), then the audio. Microphone speech also counts as a call would carry it: it is heard once as
it is and once filtered, and the answer is the average. On open recordings that recognised people on calls nearly as
well as a print sent through the phone network's codec, and far better than either half alone.
Answer: 192 little-endian float32 values of length 1."""
import os
import resource
import signal
import struct
import sys

SECONDS = 30


def phone_band(np, audio):
    """What a call lets through: 300 to 3400 Hz, with soft edges."""
    spectrum = np.fft.rfft(audio)
    hz = np.fft.rfftfreq(len(audio), 1 / 16000)
    keep = np.clip((hz - 200) / 100, 0, 1) * np.clip((3700 - hz) / 300, 0, 1)
    return np.fft.irfft(spectrum * keep, len(audio)).astype(np.float32)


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

    signal.alarm(0)
    source, answer = sys.stdin.buffer, sys.stdout.buffer
    answer.write(b"L")  # loaded
    answer.flush()
    while header := source.read(8):
        signal.alarm(SECONDS)
        size, microphone = struct.unpack("<II", header)
        if not size or size % 4 or size > 10 * 16000 * 4:
            raise ValueError("Invalid audio length")
        audio = source.read(size)
        if len(audio) != size:
            raise EOFError
        audio = np.frombuffer(audio, dtype="<f4")
        vector = heard(audio)
        if microphone:
            vector = vector + heard(phone_band(np, audio))
            vector = vector / np.linalg.norm(vector)
        answer.write(vector.astype("<f4").tobytes())
        answer.flush()
        signal.alarm(0)


if __name__ == "__main__":
    signal.alarm(SECONDS)
    # A crash must not leave the speech on disk.
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    os.nice(10)
    serve(*sys.argv[1:])

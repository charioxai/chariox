# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Private pipe for the wake word. It listens to the sound it is given, keeps the last two seconds in memory, and
writes, logs and sends nothing. The kernel owns the microphone: it closes the pipe when a call begins, and this
program ends with it.
Input: 16 kHz mono signed 16-bit samples, without a header.
Output: "RDY0" once the model is loaded. For every wake word "HRD0", a little-endian header
`<u16 variant_id, u16 token_count, u32 word_ms, u32 byte_len>` (byte_len at most 64,000), and
that much of the sound that ended with the words."""
import os
import resource
import signal
import struct
import sys

RATE = 16000
KEEP = 2 * RATE * 2  # two seconds of 16-bit samples (64,000 bytes)
STEP = RATE // 10 * 2  # a tenth of a second (3,200 bytes)
PAUSE = 1.0  # seconds after a wake word in which it is not reported again
GATE_RMS = 0.002  # -54 dBFS: sleeps through quiet room noise, wakes on quiet 1.5 m speech
PREROLL = int(0.3 * RATE) * 2  # 0.3 s fed from ring buffer on wake so initial /h/ is never clipped
HANGOVER = 15  # 1.5 s kept active after last above-gate frame


def end_with_caller():
    """A kernel that was killed must not leave a listener behind."""
    import ctypes

    parent = os.getppid()
    ctypes.CDLL(None).prctl(1, signal.SIGKILL)  # PR_SET_PDEATHSIG
    if os.getppid() != parent:
        os._exit(0)


def serve(model, runtime, keywords, score, threshold, max_paths="6"):
    os.environ.setdefault("OMP_NUM_THREADS", "1")
    os.environ.setdefault("OPENBLAS_NUM_THREADS", "1")
    sys.path.insert(0, runtime)
    import numpy as np
    import sherpa_onnx

    spotter = sherpa_onnx.KeywordSpotter(
        tokens=f"{model}/tokens.txt",
        encoder=f"{model}/encoder.int8.onnx",
        decoder=f"{model}/decoder.onnx",
        joiner=f"{model}/joiner.int8.onnx",
        keywords_file=keywords,
        num_threads=1,
        max_active_paths=int(max_paths),
        keywords_score=float(score),
        keywords_threshold=float(threshold),
    )
    stream = spotter.create_stream()
    source, answer = sys.stdin.buffer, sys.stdout.buffer
    signal.alarm(0)
    try:
        answer.write(b"RDY0")
        answer.flush()
    except BrokenPipeError:
        return

    last = bytearray()
    quiet_until = heard = 0.0
    awake = False
    hang = 0

    # A short read means that the pipe was closed: what is left is not listened to.
    while len(sound := source.read(STEP)) == STEP:
        last += sound
        del last[:-KEEP]
        heard += STEP / 2 / RATE

        samples = np.frombuffer(sound, dtype="<i2").astype(np.float32) / 32768.0
        rms = float(np.sqrt(np.mean(samples * samples)))
        if rms > GATE_RMS:
            if not awake:
                pre_end = len(last) - STEP
                pre_start = max(0, pre_end - PREROLL)
                if pre_end > pre_start:
                    pre = np.frombuffer(last[pre_start:pre_end], dtype="<i2").astype(np.float32) / 32768.0
                    stream.accept_waveform(RATE, pre)
                awake = True
            hang = HANGOVER
        elif hang > 0:
            hang -= 1
        else:
            if awake:
                spotter.reset_stream(stream)
                awake = False
            continue

        stream.accept_waveform(RATE, samples)
        found = False
        variant_id = 0
        token_count = 0
        word_ms = 0
        while spotter.is_ready(stream):
            spotter.decode_stream(stream)
            res = spotter.keyword_spotter.get_result(stream)
            if res.keyword:
                kw = res.keyword.strip()
                if kw.startswith("V") and kw[1:].isdigit():
                    variant_id = min(int(kw[1:]), 65535)
                tokens = list(res.tokens) if res.tokens else []
                token_count = min(len(tokens), 65535)
                ts = list(res.timestamps) if res.timestamps else []
                if len(ts) >= 2:
                    word_ms = max(0, int(round((ts[-1] - ts[0] + 0.08) * 1000.0)))
                elif len(ts) == 1:
                    word_ms = 80
                spotter.reset_stream(stream)
                found = True
        if found and heard >= quiet_until:
            quiet_until = heard + PAUSE
            try:
                header = struct.pack("<HHII", variant_id, token_count, word_ms, len(last))
                answer.write(b"HRD0" + header + last)
                answer.flush()
            except BrokenPipeError:
                return


if __name__ == "__main__":
    signal.alarm(30)  # for loading only
    # A crash must not leave the sound on disk.
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    end_with_caller()
    os.nice(10)
    serve(*sys.argv[1:])

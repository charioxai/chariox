# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Private pipe for the wake word. It listens to the sound it is given, keeps the last two seconds in memory, and
writes, logs and sends nothing. The kernel owns the microphone: it closes the pipe when a call begins, and this
program ends with it.
Input: 16 kHz mono signed 16-bit samples, without a header.
Output: "RDY0" once the model is loaded. For every wake word "HRD0", a little-endian header
`<u64 end_offset, u16 variant_id, u16 token_count, u32 word_ms, u32 byte_len>` (byte_len at most 64,000),
and that much raw sound strictly ending at `end_offset` so trigger_pcm and post-wake audio are disjoint."""
import os
import resource
import signal
import struct
import sys

RATE = 16000
KEEP = 2 * RATE * 2  # two seconds of 16-bit samples (64,000 bytes)
STEP = RATE // 10 * 2  # a tenth of a second (3,200 bytes)
STEP_SAMPLES = STEP // 2
PAUSE = 1.0  # seconds after a wake word in which it is not reported again
# First-order high-pass filter (~60 Hz cutoff at 16 kHz) removes phone Mic1 DC bias and 50 Hz hum
# from the KWS path only (raw PCM kept in `last` is untouched for CAM++ and Whisper).
HPF_ALPHA = 0.9765
GATE_RMS = 0.0018  # -55 dBFS after HPF: sleeps through -65 dBFS quiet room, wakes on quiet 1 m speech
AGC_TARGET_RMS = 0.10  # -20 dBFS target for zh-en-3M zipformer features
AGC_FLOOR_RMS = 0.005  # limits gain at 20x (+26 dB) so quiet room noise is never over-amplified
AGC_MAX_GAIN = 20.0
AGC_DECAY = 0.85  # per 100 ms active step so gain stays smooth across syllables
AGC_QUIET_DECAY = 0.50  # per 100 ms quiet hangover step (-60 dB/s) so loud clicks release before quiet speech
PREROLL_SAMPLES = int(0.3 * RATE)  # 0.3 s fed from HPF ring buffer on wake so initial /h/ is never clipped
TOKEN_TAIL_PAD_S = 0.08  # 80 ms decay after Zipformer's last wake-word phoneme onset
MAX_TIMESTAMP_LAG_BYTES = int(0.85 * RATE) * 2  # sanity bound when sherpa-onnx advances internal start_time
FALLBACK_LOOKAHEAD_BYTES = int(0.40 * RATE) * 2  # measured median Zipformer chunk-16 lag if timestamps wrap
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

    # Precomputed powers for vectorized 1-pole HPF: y[n] = a*(y[n-1] + x[n] - x[n-1]).
    idx = np.arange(STEP_SAMPLES, dtype=np.float64)
    pow_a = np.power(HPF_ALPHA, idx)
    inv_pow_a = np.power(HPF_ALPHA, -idx)

    last = bytearray()
    hpf_ring = np.zeros(0, dtype=np.float32)
    hpf_prev_x = 0.0
    hpf_prev_y = 0.0
    agc_env = AGC_FLOOR_RMS
    bytes_consumed = 0
    stream_base_bytes = 0
    quiet_until = heard = 0.0
    awake = False
    hang = 0

    # A short read means that the pipe was closed: what is left is not listened to.
    while len(sound := source.read(STEP)) == STEP:
        last += sound
        del last[:-KEEP]
        bytes_consumed += len(sound)
        heard += STEP / 2 / RATE

        raw = np.frombuffer(sound, dtype="<i2").astype(np.float64) / 32768.0
        dx = np.empty_like(raw)
        dx[0] = raw[0] - hpf_prev_x
        dx[1:] = raw[1:] - raw[:-1]
        hpf = ((HPF_ALPHA * pow_a) * (hpf_prev_y + np.cumsum(dx * inv_pow_a))).astype(np.float32)
        hpf_prev_x = float(raw[-1])
        hpf_prev_y = float(hpf[-1])

        if len(hpf_ring) >= PREROLL_SAMPLES + STEP_SAMPLES:
            hpf_ring = np.concatenate((hpf_ring[STEP_SAMPLES:], hpf))
        else:
            hpf_ring = np.concatenate((hpf_ring, hpf))

        rms = float(np.sqrt(np.mean(hpf * hpf)))
        if rms > GATE_RMS:
            if not awake:
                agc_env = max(rms, AGC_FLOOR_RMS)
                gain = min(AGC_MAX_GAIN, AGC_TARGET_RMS / agc_env)
                pre = hpf_ring[:-STEP_SAMPLES][-PREROLL_SAMPLES:]
                stream_base_bytes = bytes_consumed - len(sound) - len(pre) * 2
                if len(pre) > 0:
                    stream.accept_waveform(RATE, np.clip(pre * gain, -1.0, 1.0))
                awake = True
            else:
                agc_env = max(rms, agc_env * AGC_DECAY)
            hang = HANGOVER
        elif hang > 0:
            hang -= 1
            agc_env = max(AGC_FLOOR_RMS, agc_env * AGC_QUIET_DECAY)
        else:
            if awake:
                stream = spotter.create_stream()
                stream_base_bytes = bytes_consumed
                awake = False
                agc_env = AGC_FLOOR_RMS
            continue

        gain = min(AGC_MAX_GAIN, AGC_TARGET_RMS / max(agc_env, AGC_FLOOR_RMS))
        stream.accept_waveform(RATE, np.clip(hpf * gain, -1.0, 1.0))
        found = False
        found_ts = None
        detected_base = stream_base_bytes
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
                    word_ms = max(0, int(round((ts[-1] - ts[0] + TOKEN_TAIL_PAD_S) * 1000.0)))
                elif len(ts) == 1:
                    word_ms = int(round(TOKEN_TAIL_PAD_S * 1000.0))
                found_ts = ts if ts else None
                detected_base = stream_base_bytes
                stream = spotter.create_stream()
                stream_base_bytes = bytes_consumed
                found = True
                break
        if found and heard >= quiet_until:
            quiet_until = heard + PAUSE
            end_offset = max(0, bytes_consumed - FALLBACK_LOOKAHEAD_BYTES) & ~1
            if found_ts:
                candidate = (
                    detected_base
                    + int(round((found_ts[-1] + TOKEN_TAIL_PAD_S) * RATE)) * 2
                ) & ~1
                lag = bytes_consumed - candidate
                if 0 <= lag <= MAX_TIMESTAMP_LAG_BYTES:
                    end_offset = max(0, candidate)
            # Keep trigger_pcm strictly <= end_offset so trigger_pcm and post_wake are 100% disjoint.
            drop_tail = max(0, bytes_consumed - end_offset) & ~1
            trigger = bytes(last[:-drop_tail]) if 0 < drop_tail < len(last) else bytes(last)
            try:
                header = struct.pack("<QHHII", end_offset, variant_id, token_count, word_ms, len(trigger))
                answer.write(b"HRD0" + header + trigger)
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

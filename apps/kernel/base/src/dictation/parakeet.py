# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Private pipe for one warm CPU recognizer. The kernel checks every file pin before install."""
import json
from pathlib import Path
import signal
import struct
import sys


def end_with_caller():
    """An unpacking that outlived a killed kernel would write beside the next one. The thread that starts it waits for it."""
    import ctypes

    PR_SET_PDEATHSIG = 1
    ctypes.CDLL(None).prctl(PR_SET_PDEATHSIG, signal.SIGKILL)


def trim_heap():
    """Give glibc's freed model-loading buffers back to the OS right after load."""
    import ctypes

    trim = getattr(ctypes.CDLL(None), "malloc_trim", None)
    if trim is not None:
        trim.argtypes = [ctypes.c_size_t]
        trim.restype = ctypes.c_int
        trim(0)


def library(directory, *wheels):
    import shutil
    import zipfile

    end_with_caller()
    # Left by an installation that was interrupted.
    shutil.rmtree(directory, ignore_errors=True)
    directory.mkdir(parents=True, exist_ok=True)
    for wheel in wheels:
        with zipfile.ZipFile(wheel) as package:
            package.extractall(directory)


def check(directory):
    sys.path.insert(0, str(directory))
    import numpy
    import sherpa_onnx

    # Taken from the folder itself and not from anywhere else on the machine.
    for part in (numpy, sherpa_onnx):
        Path(part.__file__).relative_to(directory)
    sherpa_onnx.OfflineRecognizer.from_transducer


def serve(directory, runtime, threads):
    sys.path.insert(0, str(runtime))
    import numpy as np
    import sherpa_onnx

    engine = sherpa_onnx.OfflineRecognizer.from_transducer(
        encoder=str(directory / "encoder.int8.onnx"),
        decoder=str(directory / "decoder.int8.onnx"),
        joiner=str(directory / "joiner.int8.onnx"),
        tokens=str(directory / "tokens.txt"),
        model_type="nemo_transducer", num_threads=int(threads.name), provider="cpu",
    )
    trim_heap()
    signal.alarm(0)
    print("loaded", flush=True)
    source = sys.stdin.buffer
    while header := source.read(4):
        signal.alarm(120)
        size, = struct.unpack("<I", header)
        if size % 4 or size > 120 * 16000 * 4:
            raise ValueError("Invalid audio length")
        audio = source.read(size)
        if len(audio) != size:
            raise EOFError
        stream = engine.create_stream()
        stream.accept_waveform(16000, np.frombuffer(audio, dtype="<f4"))
        engine.decode_stream(stream)
        res = stream.result
        toks = getattr(res, "tokens", None) or []
        tss = getattr(res, "timestamps", None) or []
        print(
            json.dumps({"text": res.text, "tokens": list(toks), "timestamps": list(tss)}),
            flush=True,
        )
        signal.alarm(0)


if __name__ == "__main__":
    signal.alarm({"library": 240}.get(sys.argv[1], 120))
    {"library": library, "check": check, "serve": serve}[sys.argv[1]](*map(Path, sys.argv[2:]))

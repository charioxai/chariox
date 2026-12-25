"""Private pipe for one warm CPU recognizer. The kernel checks the archive pin before install."""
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


def install(archive, directory):
    import shutil
    import tarfile

    names = {"encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx", "tokens.txt"}
    staging = directory.with_name(directory.name + ".new")
    end_with_caller()
    # Left by an installation that was interrupted.
    shutil.rmtree(staging, ignore_errors=True)
    staging.mkdir()
    try:
        with tarfile.open(archive, "r|bz2") as bundle:
            for member in bundle:
                name = Path(member.name).name
                if member.isfile() and name in names:
                    with bundle.extractfile(member) as src, (staging / name).open("xb") as dst:
                        shutil.copyfileobj(src, dst)
                    names.remove(name)
        if names:
            raise ValueError("Incomplete Parakeet archive")
        # A damaged installation may have left an incomplete directory. Only replace it after all four files have
        # been read from the pinned archive.
        shutil.rmtree(directory, ignore_errors=True)
        staging.rename(directory)
    finally:
        shutil.rmtree(staging, ignore_errors=True)


def library(directory, *wheels):
    import shutil
    import zipfile

    end_with_caller()
    # Left by an installation that was interrupted.
    shutil.rmtree(directory, ignore_errors=True)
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
        print(json.dumps(stream.result.text), flush=True)
        signal.alarm(0)


if __name__ == "__main__":
    signal.alarm({"install": 1740, "library": 240}.get(sys.argv[1], 120))
    {"install": install, "library": library, "check": check, "serve": serve}[sys.argv[1]](*map(Path, sys.argv[2:]))

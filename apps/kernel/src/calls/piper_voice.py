"""Speaks a Piper voice with the phone's speech library, on as many threads as it is told. Piper's own program starts one
thread for every core of the machine; held to a phone's four small cores, they wait for each other most of the time.
The pronunciation comes from the small program in Piper's package (GPL), which therefore stays a program of its own.
The same lines as Piper's: {"text": ..., "output_file": ...} in, the name of the finished sound file out."""
import json
import os
import subprocess
import sys

SENTENCE_ENDS = ".!?"
PAUSE_SECONDS = 0.2  # after each sentence, as Piper does
BREATH_SECONDS = 0.06  # after a piece that ends with a comma: the rest of its sentence follows
QUIET = 0.018  # 35 dB under the loudest


def field(number, content):
    """One length-delimited protobuf field."""
    head = b""
    for value in (number << 3 | 2, len(content)):
        while value > 127:
            head += bytes([value & 127 | 128])
            value >>= 7
        head += bytes([value])
    return head + content


def described(config):
    """What the library wants to find inside the model file. Fields of the same number add up, so it goes at the end."""
    about = {
        "model_type": "vits",
        "comment": "piper",
        "language": config["language"]["name_english"],
        "voice": config["espeak"]["voice"],
        "has_espeak": 1,
        "n_speakers": config["num_speakers"],
        "sample_rate": config["audio"]["sample_rate"],
    }
    return b"".join(field(14, field(1, k.encode()) + field(2, str(v).encode())) for k, v in about.items())


def sentences(phonemes):
    """Piper speaks each sentence by itself; so does this."""
    found = [[]]
    for at, sound in enumerate(phonemes):
        found[-1] += map(ord, sound)
        after = phonemes[at + 1] if at + 1 < len(phonemes) else ""
        if sound in SENTENCE_ENDS and after not in SENTENCE_ENDS:
            found.append([])
    return [sentence for sentence in found if sentence]


def main(runtime, piper, model, config, folder, threads):
    sys.path.insert(0, runtime)
    import sherpa_onnx

    with open(config, encoding="utf-8") as file:
        config = json.load(file)
    sounds = subprocess.Popen(
        [
            piper + "/piper_phonemize",
            "-l",
            config["espeak"]["voice"],
            "--espeak_data",
            piper + "/espeak-ng-data",
            "--allow_missing_phonemes",  # a rare sound the voice does not know is left out, as Piper does
        ],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        env={"LD_LIBRARY_PATH": piper},
        encoding="utf-8",
    )
    own, tokens = folder + "/voice.onnx", folder + "/tokens.txt"
    with open(own, "wb") as copy, open(model, "rb") as file:
        copy.write(file.read())
        copy.write(described(config))
    with open(tokens, "w", encoding="utf-8") as file:
        file.writelines(f"{sound} {ids[0]}\n" for sound, ids in config["phoneme_id_map"].items())
    how = config["inference"]
    voice = sherpa_onnx.OfflineTts(
        sherpa_onnx.OfflineTtsConfig(
            model=sherpa_onnx.OfflineTtsModelConfig(
                vits=sherpa_onnx.OfflineTtsVitsModelConfig(
                    model=own,
                    tokens=tokens,
                    data_dir=piper + "/espeak-ng-data",
                    noise_scale=how["noise_scale"],
                    noise_scale_w=how["noise_w"],
                    length_scale=how["length_scale"],
                ),
                num_threads=int(threads),
                provider="cpu",
            )
        )
    )
    os.unlink(own)  # it is loaded now
    print("loaded", flush=True)

    before = 0  # how loud the piece before was, while its sentence goes on
    for line in sys.stdin:
        asked = json.loads(line)
        goes_on = asked["text"].rstrip().endswith(",")
        sounds.stdin.write(" ".join(asked["text"].split()) + "\n")
        sounds.stdin.flush()
        said, rate = [], config["audio"]["sample_rate"]
        for sentence in sentences(json.loads(sounds.stdout.readline())["phonemes"]):
            wanted = sherpa_onnx.GenerationConfig()
            wanted.phoneme_codepoints = [sentence]
            sound = voice.generate(asked["text"], wanted).samples
            # To full volume, as Piper does; near silence stays quiet.
            # A sentence in pieces keeps one volume.
            loudest = max(0.01, before, max(map(abs, sound), default=0))
            before = 0
            said += [sample / loudest for sample in sound]
            if not goes_on:
                said += [0.0] * int(PAUSE_SECONDS * rate)
        if goes_on and said:
            before = loudest
            while said and abs(said[-1]) < QUIET:
                said.pop()
            said += [0.0] * int(BREATH_SECONDS * rate)
        sherpa_onnx.write_wave(asked["output_file"], said, rate)
        print(asked["output_file"], flush=True)


if __name__ == "__main__":
    main(*sys.argv[1:])

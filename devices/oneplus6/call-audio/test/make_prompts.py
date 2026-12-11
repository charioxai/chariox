#!/usr/bin/env python3
"""Write the spoken prompts of the call test (16 kHz mono WAV) into a directory. Needs espeak-ng.

Usage: make_prompts.py DIR
"""
import array
import math
import os
import subprocess
import sys
import tempfile
import wave

RATE = 16000
PROMPTS = {
    "intro": "Hello. This is the phone speaking. This is an automated test.",
    "saynum": "After the beep, please say the number",
    "andcount": "and then count slowly from one to ten.",
    "thanks": "Thank you. Now you will hear your own voice, as the phone recorded it.",
    "closing": "That was the test. Thank you. Goodbye.",
}
DIGITS = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine"]


def speak(text):
    with tempfile.NamedTemporaryFile(suffix=".wav") as tmp:
        subprocess.run(["espeak-ng", "-s", "140", "-w", tmp.name, text], check=True)
        with wave.open(tmp.name) as w:
            rate, frames = w.getframerate(), w.readframes(w.getnframes())
    samples = array.array("h", frames)
    # linear resampling to the call test's rate
    n = int(len(samples) * RATE / rate)
    res = array.array("h", [0] * n)
    for i in range(n):
        x = i * rate / RATE
        j = int(x)
        a = samples[min(j, len(samples) - 1)]
        b = samples[min(j + 1, len(samples) - 1)]
        res[i] = int(a + (b - a) * (x - j))
    return res


def beep():
    return array.array("h", [int(12000 * math.sin(2 * math.pi * 1000 * i / RATE)) for i in range(RATE * 4 // 10)])


def write(path, samples):
    with wave.open(path, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes(samples.tobytes())


def main():
    out = sys.argv[1]
    os.makedirs(out, exist_ok=True)
    for name, text in PROMPTS.items():
        write(os.path.join(out, f"{name}.wav"), speak(text))
    for d, word in enumerate(DIGITS):
        write(os.path.join(out, f"digit{d}.wav"), speak(word))
    write(os.path.join(out, "beep.wav"), beep())


if __name__ == "__main__":
    main()

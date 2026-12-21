// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import {
  REMOTE_CALL_AUDIO_FRAME_SAMPLES,
  REMOTE_CALL_AUDIO_SAMPLE_RATE,
  decodeBase64Bytes,
  encodeBase64Bytes,
  float32ToPcm16LeBase64,
  float32ToPcm16LeBytes,
  pcm16LeBase64ToFloat32,
  pcm16LeBytesToFloat32,
  resampleMonoFloat32,
} from "./call-audio-pcm.js"

test("PCM16LE base64 roundtrips mono float32 audio accurately", () => {
  const input = new Float32Array(REMOTE_CALL_AUDIO_FRAME_SAMPLES)
  for (let i = 0; i < input.length; i++) {
    input[i] = Math.sin((2 * Math.PI * 440 * i) / REMOTE_CALL_AUDIO_SAMPLE_RATE) * 0.75
  }
  const encoded = float32ToPcm16LeBase64(input)
  const raw = decodeBase64Bytes(encoded)
  assert.equal(raw.byteLength, REMOTE_CALL_AUDIO_FRAME_SAMPLES * 2)
  const decoded = pcm16LeBase64ToFloat32(encoded)
  assert.equal(decoded.length, input.length)
  for (let i = 0; i < input.length; i++) {
    assert.ok(Math.abs(decoded[i]! - input[i]!) < 0.0002, `sample ${i} drift exceeded 1 LSB`)
  }
})

test("48 kHz laptop mic audio resamples cleanly to 16 kHz 40 ms frame", () => {
  const samples48k = new Float32Array(1920) // 40 ms @ 48 kHz
  for (let i = 0; i < samples48k.length; i++) {
    samples48k[i] = i / samples48k.length
  }
  const resampled = resampleMonoFloat32(samples48k, 48_000, 16_000)
  assert.equal(resampled.length, 640)
  assert.ok(Math.abs(resampled[0]!) < 0.001)
  assert.ok(Math.abs(resampled[320]! - 0.5) < 0.01)
  assert.ok(resampled[639]! > 0.99)
})

test("clamps out-of-range float32 values and rejects malformed base64", () => {
  const bytes = float32ToPcm16LeBytes(new Float32Array([-2, -1, 0, 1, 2]))
  const back = pcm16LeBytesToFloat32(bytes)
  assert.equal(back[0], -1)
  assert.equal(back[1], -1)
  assert.equal(back[2], 0)
  assert.ok(back[3]! > 0.9999)
  assert.ok(back[4]! > 0.9999)

  assert.equal(encodeBase64Bytes(new Uint8Array([1, 2, 3])), "AQID")
  assert.throws(() => decodeBase64Bytes("not-valid!"))
})

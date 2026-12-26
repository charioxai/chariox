// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { UplinkVoiceLeveler } from "./uplink-voice-leveler.js"

const SR = 48_000
const CHUNK = 512

function makeSpeech(durationSec: number, targetRmsDb: number, seed = 1): Float32Array {
  const n = Math.floor(SR * durationSec)
  const out = new Float32Array(n)
  let s = seed >>> 0
  const rand = () => {
    s = (1664525 * s + 1013904223) >>> 0
    return (s / 0xffffffff) * 2 - 1
  }
  let p0 = 0, p1 = 0, p2 = 0
  for (let i = 0; i < n; i++) {
    const t = i / SR
    const syll = 0.5 + 0.5 * Math.sin(2 * Math.PI * 4.2 * t + seed)
    const env = Math.max(0.12, Math.pow(syll, 0.7))
    p0 += (2 * Math.PI * 145) / SR
    p1 += (2 * Math.PI * 540) / SR
    p2 += (2 * Math.PI * 1420) / SR
    out[i] = Math.tanh((0.45 * Math.sin(p0) + 0.35 * Math.sin(p1) + 0.2 * Math.sin(p2) + 0.05 * rand()) * env * 2)
  }
  let sumSq = 0
  for (let i = 0; i < n; i++) sumSq += out[i]! * out[i]!
  const gain = Math.pow(10, targetRmsDb / 20) / Math.sqrt(sumSq / n)
  for (let i = 0; i < n; i++) out[i] = Math.max(-1, Math.min(1, out[i]! * gain))
  return out
}

function makeNoise(durationSec: number, targetRmsDb: number, seed = 99): Float32Array {
  const n = Math.floor(SR * durationSec)
  const out = new Float32Array(n)
  let s = seed >>> 0
  let sumSq = 0
  for (let i = 0; i < n; i++) {
    s = (1664525 * s + 1013904223) >>> 0
    const v = (s / 0xffffffff) * 2 - 1
    out[i] = v
    sumSq += v * v
  }
  const gain = Math.pow(10, targetRmsDb / 20) / Math.sqrt(sumSq / n)
  for (let i = 0; i < n; i++) out[i] = out[i]! * gain
  return out
}

function runChunks(leveler: UplinkVoiceLeveler, input: Float32Array, downlinkActive: boolean): Float32Array {
  const out = new Float32Array(input.length)
  for (let off = 0; off < input.length; off += CHUNK) {
    const slice = input.subarray(off, Math.min(input.length, off + CHUNK))
    out.set(leveler.process(slice, SR, downlinkActive), off)
  }
  return out
}

function stats(samples: Float32Array): { rmsDb: number; peakDb: number } {
  let sumSq = 0
  let peak = 0
  for (let i = 0; i < samples.length; i++) {
    const v = samples[i]!
    sumSq += v * v
    const a = Math.abs(v)
    if (a > peak) peak = a
  }
  const rms = Math.sqrt(sumSq / Math.max(1, samples.length))
  return {
    rmsDb: rms > 1e-7 ? 20 * Math.log10(rms) : -120,
    peakDb: peak > 1e-7 ? 20 * Math.log10(peak) : -120,
  }
}

test("Row 1248 UplinkVoiceLeveler: lifts quiet speech to ~-26 dBFS, keeps normal & loud speech unclipped, leaves silence & echo untouched", () => {
  const leveler = new UplinkVoiceLeveler()

  // 1. Quiet room baseline (-88 dBFS) stays at unity (0 dB lift).
  const quietRoomIn = makeNoise(1.0, -88, 1)
  const quietRoomOut = runChunks(leveler, quietRoomIn, false)
  const qrSt = stats(quietRoomOut)
  assert.ok(qrSt.rmsDb <= -87.5, `quiet room must not be lifted (got ${qrSt.rmsDb.toFixed(1)} dBFS)`)
  assert.equal(leveler.currentGain, 1.0)

  // 2. Quiet speech (-42 dBFS) lifts smoothly toward -26..-22 dBFS active speech without clipping.
  const quietSpeechOut = runChunks(leveler, makeSpeech(1.0, -42, 2), false)
  const qsSt = stats(quietSpeechOut)
  assert.ok(qsSt.rmsDb >= -26.5 && qsSt.rmsDb <= -21.5, `quiet speech should land near target (got ${qsSt.rmsDb.toFixed(1)} dBFS)`)
  assert.ok(qsSt.peakDb <= -1.9, `quiet speech must never clip (peak=${qsSt.peakDb.toFixed(1)} dBFS)`)

  // 3. Pause after quiet speech settles back to unity so room noise is never lifted.
  runChunks(leveler, makeNoise(0.4, -88, 3), false)
  const pauseOut = runChunks(leveler, makeNoise(0.6, -88, 4), false)
  const pauseSt = stats(pauseOut)
  assert.ok(pauseSt.rmsDb <= -87.5, `pause after speech must return to room floor (got ${pauseSt.rmsDb.toFixed(1)} dBFS)`)
  assert.equal(leveler.currentGain, 1.0)

  // 4. Normal speech (-24 dBFS) right after quiet speech lands near target with zero clipping.
  const normalSpeechOut = runChunks(leveler, makeSpeech(1.0, -24, 5), false)
  const nsSt = stats(normalSpeechOut)
  assert.ok(nsSt.rmsDb >= -26.5 && nsSt.rmsDb <= -21.5, `normal speech should land near target (got ${nsSt.rmsDb.toFixed(1)} dBFS)`)
  assert.ok(nsSt.peakDb <= -1.9, `normal speech must never clip (peak=${nsSt.peakDb.toFixed(1)} dBFS)`)

  // 5. Loud close-mic speech (-10 dBFS) is tamed cleanly and never clips.
  const loudSpeechOut = runChunks(leveler, makeSpeech(1.0, -10, 6), false)
  const lsSt = stats(loudSpeechOut)
  assert.ok(lsSt.peakDb <= -1.9, `loud speech must never clip (peak=${lsSt.peakDb.toFixed(1)} dBFS)`)
  assert.ok(lsSt.rmsDb <= -19.0, `loud speech should attenuate toward target (got ${lsSt.rmsDb.toFixed(1)} dBFS)`)

  // 6. Residual echo while downlink is active (-38 dBFS) gets ZERO boost (strictly <= input).
  runChunks(leveler, makeNoise(0.4, -88, 7), false)
  const echoIn = makeSpeech(1.0, -38, 8)
  const echoOut = runChunks(leveler, echoIn, true)
  const echoInSt = stats(echoIn)
  const echoOutSt = stats(echoOut)
  assert.ok(echoOutSt.rmsDb <= echoInSt.rmsDb + 0.1, `downlink echo must not be lifted (in=${echoInSt.rmsDb.toFixed(1)}, out=${echoOutSt.rmsDb.toFixed(1)})`)
  assert.equal(leveler.isSpeechGateOpen, false)
})

test("Row 1248 UplinkVoiceLeveler: noisy office (-60 dBFS steady fan) does not open gate or lift noise floor", () => {
  const leveler = new UplinkVoiceLeveler()
  const fanOut = runChunks(leveler, makeNoise(1.5, -60, 17), false)
  const fanSt = stats(fanOut)
  assert.ok(fanSt.rmsDb <= -59.5, `steady -60 dBFS room noise must stay unboosted (got ${fanSt.rmsDb.toFixed(1)} dBFS)`)
  assert.equal(leveler.isSpeechGateOpen, false)
})

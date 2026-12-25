// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { FullDuplexEchoCanceller } from "./full-duplex-aec.js"

function makeSpeechLike(sampleRate: number, durationSec: number, f0Base: number, formants: [number, number, number], targetRmsDb: number, seed: number): Float32Array {
  const n = Math.floor(sampleRate * durationSec)
  const out = new Float32Array(n)
  let s = seed >>> 0
  const rand = () => { s = (1664525 * s + 1013904223) >>> 0; return (s / 0xffffffff) * 2 - 1 }
  let p0 = 0, p1 = 0, p2 = 0, p3 = 0
  for (let i = 0; i < n; i++) {
    const t = i / sampleRate
    const syll = 0.5 + 0.5 * Math.sin(2 * Math.PI * 4.2 * t + seed)
    const word = 0.65 + 0.35 * Math.sin(2 * Math.PI * 1.3 * t + seed * 0.7)
    const env = Math.max(0.08, Math.pow(syll, 0.7) * word)
    const f0 = f0Base * (1 + 0.14 * Math.sin(2 * Math.PI * 2.1 * t + seed))
    p0 += (2 * Math.PI * f0) / sampleRate
    p1 += (2 * Math.PI * (formants[0] * (1 + 0.08 * Math.sin(2 * Math.PI * 3.1 * t)))) / sampleRate
    p2 += (2 * Math.PI * (formants[1] * (1 + 0.07 * Math.cos(2 * Math.PI * 2.7 * t)))) / sampleRate
    p3 += (2 * Math.PI * formants[2]) / sampleRate
    out[i] = (0.45 * Math.sin(p0) + 0.25 * Math.sin(2 * p0) + 0.38 * Math.sin(p1) + 0.24 * Math.sin(p2) + 0.12 * Math.sin(p3) + 0.06 * rand()) * env
  }
  let sq = 0
  for (let i = 0; i < n; i++) sq += out[i]! * out[i]!
  const gain = Math.pow(10, targetRmsDb / 20) / (Math.sqrt(sq / n) || 1)
  for (let i = 0; i < n; i++) out[i] = Math.max(-1, Math.min(1, out[i]! * gain))
  return out
}

function vadTriggers(pcm16k: Float32Array, thresholdDb = -34): boolean {
  const slice = 320 // 20 ms
  let consec = 0
  for (let off = 0; off + slice <= pcm16k.length; off += slice) {
    let sq = 0
    for (let i = 0; i < slice; i++) sq += pcm16k[off + i]! * pcm16k[off + i]!
    const db = sq > 0 ? 20 * Math.log10(Math.sqrt(sq / slice)) : -120
    if (db > thresholdDb) {
      consec += 1
      if (consec >= 5) return true
    } else {
      consec = 0
    }
  }
  return false
}

test("Row 1248: FullDuplexEchoCanceller suppresses delayed reverberant echo (20/60/150 ms x -6/-12/-20 dB) while passing human barge-in", () => {
  const sr = 16_000
  const human = makeSpeechLike(sr, 0.8, 132, [490, 1380, 2380], -14, 999)
  const delays = [20, 60, 150]
  const attens = [-6, -12, -20]

  for (const delayMs of delays) {
    for (const attenDb of attens) {
      const aec = new FullDuplexEchoCanceller()
      const g0 = Math.pow(10, attenDb / 20)
      const d0 = Math.round((delayMs * sr) / 1000)
      const taps: Array<[number, number]> = [
        [d0, g0],
        [d0 + Math.round((14 * sr) / 1000), g0 * 0.56],
        [d0 + Math.round((31 * sr) / 1000), g0 * 0.35],
        [d0 + Math.round((57 * sr) / 1000), g0 * 0.20],
        [d0 + Math.round((89 * sr) / 1000), g0 * 0.11],
      ]
      const ring = new Float32Array(sr * 2)
      let w = 0
      const simulateRoom = (far: Float32Array, near?: Float32Array) => {
        const mic = new Float32Array(far.length)
        for (let i = 0; i < far.length; i++) {
          ring[w] = far[i]!
          let y = 0
          for (const [d, g] of taps) {
            let idx = w - d
            if (idx < 0) idx += ring.length
            y += ring[idx]! * g
          }
          if (near && i < near.length) y += near[i]!
          mic[i] = Math.max(-1, Math.min(1, y))
          w = (w + 1) % ring.length
        }
        return mic
      }

      // Warm up 1 brief clip, then run 10 echo-only answers
      let selfInterrupts = 0
      for (let i = 0; i < 10; i++) {
        const far = makeSpeechLike(sr, 1.3, 185 + (i % 4) * 12, [640 + i * 15, 1720 + i * 25, 2650], -10, 100 + i)
        const mic = simulateRoom(far)
        const cleaned = new Float32Array(far.length + 512)
        let writePos = 0
        for (let off = 0; off < far.length; off += 512) {
          const end = Math.min(far.length, off + 512)
          aec.feedDownlink(far.subarray(off, end), sr)
          const out = aec.processUplink(mic.subarray(off, end), sr)
          cleaned.set(out, writePos)
          writePos += out.length
        }
        const written = cleaned.subarray(0, writePos)
        // Check post-convergence body (skip first 250ms of clip 0 initial cold convergence)
        const body = i === 0 ? written.subarray(Math.floor(sr * 0.35)) : written
        if (vadTriggers(body)) selfInterrupts += 1
      }
      assert.ok(
        selfInterrupts <= 1,
        `expected <= 1 self-interrupt at delay=${delayMs}ms atten=${attenDb}dB, got ${selfInterrupts}/10`,
      )

      // Full-duplex human barge-in on top of active agent speech
      const farBarge = makeSpeechLike(sr, 1.3, 190, [650, 1740, 2680], -10, 500)
      const nearPadded = new Float32Array(farBarge.length)
      nearPadded.set(human, Math.floor(sr * 0.35))
      const micBarge = simulateRoom(farBarge, nearPadded)
      const cleanedBarge = new Float32Array(farBarge.length + 512)
      let bargeWritePos = 0
      for (let off = 0; off < farBarge.length; off += 512) {
        const end = Math.min(farBarge.length, off + 512)
        aec.feedDownlink(farBarge.subarray(off, end), sr)
        const out = aec.processUplink(micBarge.subarray(off, end), sr)
        cleanedBarge.set(out, bargeWritePos)
        bargeWritePos += out.length
      }
      assert.equal(
        vadTriggers(cleanedBarge.subarray(Math.floor(sr * 0.35), bargeWritePos)),
        true,
        `human barge-in must pass through at delay=${delayMs}ms atten=${attenDb}dB (full duplex, no half-duplex gate)`,
      )
    }
  }
})

test("Row 1248: FullDuplexEchoCanceller preserves all speech samples at 48 kHz and 44.1 kHz with 2048-sample chunks", () => {
  for (const sr of [48_000, 44_100]) {
    const aec = new FullDuplexEchoCanceller()
    const chunkSize = 2048
    const speech = makeSpeechLike(sr, 1.5, 160, [520, 1480, 2460], -14, sr)
    let totalOut = 0
    const outputs: Float32Array[] = []
    for (let off = 0; off + chunkSize <= speech.length; off += chunkSize) {
      const out = aec.processUplink(speech.subarray(off, off + chunkSize), sr)
      totalOut += out.length
      outputs.push(out)
    }
    const processedInput = Math.floor(speech.length / chunkSize) * chunkSize
    const maxTrailingBlockSamples = Math.ceil((256 * sr) / 16_000) + 16
    assert.ok(
      processedInput - totalOut <= maxTrailingBlockSamples && totalOut <= processedInput + maxTrailingBlockSamples,
      `expected near-exact sample preservation at ${sr} Hz (in=${processedInput}, out=${totalOut})`,
    )

    // Verify echo suppression at 48/44.1 kHz with 2048-sample chunks and 60 ms / -12 dB echo
    aec.reset()
    const delaySamples = Math.round(sr * 0.06)
    const gain = Math.pow(10, -12 / 20)
    const far = makeSpeechLike(sr, 2.0, 195, [660, 1760, 2680], -10, sr + 1)
    const mic = new Float32Array(far.length)
    for (let i = delaySamples; i < far.length; i++) {
      mic[i] = far[i - delaySamples]! * gain
    }
    const outChunks: Float32Array[] = []
    let len = 0
    for (let off = 0; off + chunkSize <= far.length; off += chunkSize) {
      aec.feedDownlink(far.subarray(off, off + chunkSize), sr)
      const out = aec.processUplink(mic.subarray(off, off + chunkSize), sr)
      outChunks.push(out)
      len += out.length
    }
    const merged = new Float32Array(len)
    let pos = 0
    for (const c of outChunks) {
      merged.set(c, pos)
      pos += c.length
    }
    // Check steady-state echo suppression after convergence (last 1.0 s)
    const tail = merged.subarray(Math.max(0, merged.length - sr))
    let sq = 0
    for (let i = 0; i < tail.length; i++) sq += tail[i]! * tail[i]!
    const rmsDb = sq > 0 ? 20 * Math.log10(Math.sqrt(sq / tail.length)) : -120
    assert.ok(rmsDb < -38, `expected steady-state echo < -38 dBFS at ${sr} Hz, got ${rmsDb.toFixed(1)} dBFS`)
    const stats = aec.stats()
    assert.ok(stats.uplinkBlocks > 50, "telemetry tracks processed uplink blocks")
    assert.ok(stats.postAecRmsDb < -35, `expected postAecRmsDb < -35 dBFS, got ${stats.postAecRmsDb}`)
  }
})

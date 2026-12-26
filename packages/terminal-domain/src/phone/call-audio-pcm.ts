// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Pure PCM16LE <-> Float32 + base64 helpers for Row 1052 remote call audio streaming over the relay.
// Kept dependency-free so both browser WebAudio and Node tests share exact sample math.

export const REMOTE_CALL_AUDIO_SAMPLE_RATE = 16_000
/** 40 ms frame at 16 kHz mono = 640 samples (1,280 PCM16LE bytes). */
export const REMOTE_CALL_AUDIO_FRAME_SAMPLES = 640

/** Linear resampling of mono Float32 PCM from `fromRate` Hz to `toRate` Hz. */
export function resampleMonoFloat32(samples: Float32Array, fromRate: number, toRate: number): Float32Array {
  if (samples.length === 0) return new Float32Array(0)
  if (!Number.isFinite(fromRate) || fromRate <= 0 || !Number.isFinite(toRate) || toRate <= 0) {
    throw new RangeError("Audio sample rates must be positive finite numbers.")
  }
  if (fromRate === toRate) return samples.slice()
  const outLen = Math.max(1, Math.round((samples.length * toRate) / fromRate))
  const out = new Float32Array(outLen)
  const ratio = fromRate / toRate
  for (let i = 0; i < outLen; i++) {
    const srcPos = i * ratio
    const lo = Math.min(Math.floor(srcPos), samples.length - 1)
    const hi = Math.min(lo + 1, samples.length - 1)
    const frac = srcPos - lo
    out[i] = samples[lo]! * (1 - frac) + samples[hi]! * frac
  }
  return out
}

/**
 * Continuous fractional-phase mono stream resampler with zero long-term sample-rate drift
 * across arbitrary chunk sizes (e.g. 512 @ 24 kHz -> 16 kHz, 2048 @ 48 kHz -> 16 kHz).
 */
export class MonoStreamResampler {
  private srcRate = 0
  private dstRate = 0
  private phase = 1
  private prev = 0
  private lpPrev1 = 0
  private lpPrev2 = 0

  reset(): void {
    this.srcRate = 0
    this.dstRate = 0
    this.phase = 1
    this.prev = 0
    this.lpPrev1 = 0
    this.lpPrev2 = 0
  }

  process(samples: Float32Array, fromRate: number, toRate: number): Float32Array {
    if (samples.length === 0) return new Float32Array(0)
    if (!Number.isFinite(fromRate) || fromRate <= 0 || !Number.isFinite(toRate) || toRate <= 0) {
      throw new RangeError("Audio sample rates must be positive finite numbers.")
    }
    if (fromRate === toRate) return samples.slice()
    if (fromRate !== this.srcRate || toRate !== this.dstRate) {
      this.srcRate = fromRate
      this.dstRate = toRate
      this.phase = 1
      const first = samples[0]!
      this.prev = first
      this.lpPrev1 = first
      this.lpPrev2 = first
    }
    const step = fromRate / toRate
    let src = samples
    if (step >= 1.9) {
      // Continuous 3-tap anti-aliasing lowpass [0.25, 0.5, 0.25] across chunk boundaries.
      const filtered = new Float32Array(samples.length)
      let p2 = this.lpPrev2
      let p1 = this.lpPrev1
      for (let i = 0; i < samples.length; i++) {
        const cur = samples[i]!
        filtered[i] = 0.25 * p2 + 0.5 * p1 + 0.25 * cur
        p2 = p1
        p1 = cur
      }
      this.lpPrev2 = p2
      this.lpPrev1 = p1
      src = filtered
    }
    const n = src.length
    const maxOut = Math.ceil((n - this.phase) / step) + 2
    const out = new Float32Array(Math.max(0, maxOut))
    let outLen = 0
    let pos = this.phase
    const prev = this.prev
    while (pos < n) {
      const idx = Math.floor(pos)
      const frac = pos - idx
      const a = idx === 0 ? prev : src[idx - 1]!
      const b = src[idx]!
      out[outLen++] = a + (b - a) * frac
      pos += step
    }
    this.phase = pos - n
    this.prev = src[n - 1]!
    return outLen === out.length ? out : out.subarray(0, outLen)
  }
}

/** Quantize mono Float32 samples in [-1, 1] to little-endian signed 16-bit PCM bytes. */
export function float32ToPcm16LeBytes(samples: Float32Array): Uint8Array {
  const bytes = new Uint8Array(samples.length * 2)
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  for (let i = 0; i < samples.length; i++) {
    const clamped = Math.max(-1, Math.min(1, samples[i]!))
    const sample = clamped < 0 ? Math.round(clamped * 0x8000) : Math.round(clamped * 0x7fff)
    view.setInt16(i * 2, sample, true)
  }
  return bytes
}

/** Decode little-endian signed 16-bit PCM bytes into mono Float32 samples in [-1, 1]. */
export function pcm16LeBytesToFloat32(bytes: Uint8Array): Float32Array {
  const sampleCount = Math.floor(bytes.byteLength / 2)
  const out = new Float32Array(sampleCount)
  const view = new DataView(bytes.buffer, bytes.byteOffset, sampleCount * 2)
  for (let i = 0; i < sampleCount; i++) {
    out[i] = view.getInt16(i * 2, true) / 0x8000
  }
  return out
}

const BASE64_ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"

/** Encode bytes to standard base64 without assuming Node `Buffer` or DOM `btoa`. */
export function encodeBase64Bytes(bytes: Uint8Array): string {
  if (bytes.length === 0) return ""
  let out = ""
  for (let i = 0; i < bytes.length; i += 3) {
    const b0 = bytes[i]!
    const has1 = i + 1 < bytes.length
    const has2 = i + 2 < bytes.length
    const b1 = has1 ? bytes[i + 1]! : 0
    const b2 = has2 ? bytes[i + 2]! : 0
    const triplet = (b0 << 16) | (b1 << 8) | b2
    out += BASE64_ALPHABET[(triplet >> 18) & 0x3f]!
    out += BASE64_ALPHABET[(triplet >> 12) & 0x3f]!
    out += has1 ? BASE64_ALPHABET[(triplet >> 6) & 0x3f]! : "="
    out += has2 ? BASE64_ALPHABET[triplet & 0x3f]! : "="
  }
  return out
}

const BASE64_LOOKUP = (() => {
  const table = new Int16Array(128).fill(-1)
  for (let i = 0; i < BASE64_ALPHABET.length; i++) {
    table[BASE64_ALPHABET.charCodeAt(i)] = i
  }
  return table
})()

/** Decode standard base64 to bytes without assuming Node `Buffer` or DOM `atob`. */
export function decodeBase64Bytes(encoded: string): Uint8Array {
  const clean = encoded.replace(/\s+/g, "")
  if (clean.length === 0) return new Uint8Array(0)
  if (clean.length % 4 !== 0) throw new Error("Invalid base64 PCM length.")
  const padding = clean.endsWith("==") ? 2 : clean.endsWith("=") ? 1 : 0
  const outLen = (clean.length / 4) * 3 - padding
  const out = new Uint8Array(outLen)
  let outIdx = 0
  for (let i = 0; i < clean.length; i += 4) {
    const c0 = clean.charCodeAt(i)
    const c1 = clean.charCodeAt(i + 1)
    const c2 = clean.charCodeAt(i + 2)
    const c3 = clean.charCodeAt(i + 3)
    const v0 = c0 < 128 ? BASE64_LOOKUP[c0]! : -1
    const v1 = c1 < 128 ? BASE64_LOOKUP[c1]! : -1
    const v2 = c2 === 61 ? 0 : c2 < 128 ? BASE64_LOOKUP[c2]! : -1
    const v3 = c3 === 61 ? 0 : c3 < 128 ? BASE64_LOOKUP[c3]! : -1
    if (v0 < 0 || v1 < 0 || v2 < 0 || v3 < 0) throw new Error("Invalid base64 PCM character.")
    const triplet = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3
    if (outIdx < outLen) out[outIdx++] = (triplet >> 16) & 0xff
    if (outIdx < outLen) out[outIdx++] = (triplet >> 8) & 0xff
    if (outIdx < outLen) out[outIdx++] = triplet & 0xff
  }
  return out
}

/** Downsample (if needed), quantize to 16-bit LE mono PCM, and encode to base64 for `CallCommand::PushAudio`. */
export function float32ToPcm16LeBase64(
  samples: Float32Array,
  fromRate = REMOTE_CALL_AUDIO_SAMPLE_RATE,
  toRate = REMOTE_CALL_AUDIO_SAMPLE_RATE,
): string {
  const resampled = fromRate === toRate ? samples : resampleMonoFloat32(samples, fromRate, toRate)
  return encodeBase64Bytes(float32ToPcm16LeBytes(resampled))
}

/** Decode base64 PCM16LE from the kernel `call_audio` feed into Float32 samples for WebAudio playback. */
export function pcm16LeBase64ToFloat32(base64: string): Float32Array {
  return pcm16LeBytesToFloat32(decodeBase64Bytes(base64))
}

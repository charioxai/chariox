// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Single speech-gated uplink leveler shared by browser-taken calls and live voice conversations (row 1248).
// Runs after the browser's echo cancellation and noise suppression: lifts quiet human speech toward -26 dBFS
// without clipping, leaves room silence/pauses at unity (0 dB), and never boosts while far-end downlink audio
// is playing (or within its room echo tail) so remaining echo is never amplified.

const TARGET_SPEECH_RMS_DB = -22.5
const MAX_GAIN_DB = 20.0
const MIN_GAIN_DB = -12.0
/** -2.0 dBFS peak ceiling so 0.0 dBFS clipping is impossible even on sudden loud speech after a whisper. */
const PEAK_CEILING = 0.7943
const NOISE_FLOOR_MIN_DB = -95
const NOISE_FLOOR_MAX_DB = -52
const SPEECH_SNR_OPEN_DB = 12
const SPEECH_ABS_OPEN_DB = -55
const SPEECH_HOLD_HYST_DB = 4
const SPEECH_ONSET_MS = 20
const SPEECH_HANG_MS = 120
const ZCR_MIN_HZ = 60
const ZCR_MAX_HZ = 4800

function clamp(v: number, lo: number, hi: number): number {
  return Math.max(lo, Math.min(hi, v))
}

export class UplinkVoiceLeveler {
  private noiseInitialized = false
  private noiseFloorDb = -75
  private speechInitialized = false
  private speechPowerEma = 0
  private gateOpen = false
  private onsetMs = 0
  private hangRemainingMs = 0
  private appliedGain = 1.0
  private limiterEnv = 0

  reset(): void {
    this.noiseInitialized = false
    this.noiseFloorDb = -75
    this.speechInitialized = false
    this.speechPowerEma = 0
    this.gateOpen = false
    this.onsetMs = 0
    this.hangRemainingMs = 0
    this.appliedGain = 1.0
    this.limiterEnv = 0
  }

  get currentGain(): number {
    return this.appliedGain
  }

  get isSpeechGateOpen(): boolean {
    return this.gateOpen
  }

  process(samples: Float32Array, sampleRateHz: number, downlinkActive: boolean): Float32Array {
    const n = samples.length
    if (n === 0 || !Number.isFinite(sampleRateHz) || sampleRateHz <= 0) return samples
    const dtMs = (n / sampleRateHz) * 1000

    let sumSq = 0
    let peak = 0
    let zeroCrossings = 0
    let prev = samples[0]!
    for (let i = 0; i < n; i++) {
      const s = samples[i]!
      sumSq += s * s
      const a = Math.abs(s)
      if (a > peak) peak = a
      if (i > 0 && (s >= 0) !== (prev >= 0)) zeroCrossings += 1
      prev = s
    }
    const meanSq = sumSq / n
    const rms = Math.sqrt(meanSq)
    const chunkDb = rms > 1e-6 ? 20 * Math.log10(rms) : -120
    const zcrHz = (zeroCrossings / 2) * (sampleRateHz / n)
    const isSpeechBand = zcrHz >= ZCR_MIN_HZ && zcrHz <= ZCR_MAX_HZ

    // Track room noise floor only when far-end audio is silent so echo never masks real noise or opens the gate.
    if (!downlinkActive) {
      if (!this.noiseInitialized) {
        this.noiseFloorDb = clamp(chunkDb, NOISE_FLOOR_MIN_DB, NOISE_FLOOR_MAX_DB)
        this.noiseInitialized = true
      } else if (chunkDb < this.noiseFloorDb) {
        const alpha = 1 - Math.exp(-dtMs / 120)
        this.noiseFloorDb = clamp(this.noiseFloorDb + alpha * (chunkDb - this.noiseFloorDb), NOISE_FLOOR_MIN_DB, NOISE_FLOOR_MAX_DB)
      } else if (!this.gateOpen && chunkDb < this.noiseFloorDb + 10) {
        const alpha = 1 - Math.exp(-dtMs / 2500)
        this.noiseFloorDb = clamp(this.noiseFloorDb + alpha * (chunkDb - this.noiseFloorDb), NOISE_FLOOR_MIN_DB, NOISE_FLOOR_MAX_DB)
      }
    }

    const gateOpenDb = Math.max(this.noiseFloorDb + SPEECH_SNR_OPEN_DB, SPEECH_ABS_OPEN_DB)
    const gateHoldDb = gateOpenDb - SPEECH_HOLD_HYST_DB

    if (downlinkActive) {
      this.onsetMs = 0
      this.hangRemainingMs = 0
      this.gateOpen = false
    } else if (!this.gateOpen) {
      if (chunkDb >= gateOpenDb && isSpeechBand) {
        this.onsetMs += dtMs
        if (this.onsetMs >= SPEECH_ONSET_MS) {
          this.gateOpen = true
          this.hangRemainingMs = SPEECH_HANG_MS
        }
      } else {
        this.onsetMs = 0
      }
    } else {
      if (chunkDb >= gateHoldDb && isSpeechBand) {
        this.hangRemainingMs = SPEECH_HANG_MS
      } else {
        this.hangRemainingMs = Math.max(0, this.hangRemainingMs - dtMs)
        if (this.hangRemainingMs === 0) {
          this.gateOpen = false
          this.onsetMs = 0
        }
      }
    }

    // Update active speech power only on confident near-end speech chunks (never on silence, hang tail, or downlink echo).
    if (!downlinkActive && this.gateOpen && chunkDb >= gateOpenDb && isSpeechBand) {
      if (!this.speechInitialized) {
        this.speechPowerEma = meanSq
        this.speechInitialized = true
      } else {
        // Fast upward tracking prevents overshoot when switching from quiet to normal/loud speech.
        const tauMs = meanSq > this.speechPowerEma ? 45 : 260
        const alpha = 1 - Math.exp(-dtMs / tauMs)
        this.speechPowerEma += alpha * (meanSq - this.speechPowerEma)
      }
    }

    let desiredGain = 1.0
    if (this.gateOpen && !downlinkActive && this.speechInitialized) {
      const activeSpeechDb = 10 * Math.log10(Math.max(this.speechPowerEma, 1e-12))
      const desiredGainDb = clamp(TARGET_SPEECH_RMS_DB - activeSpeechDb, MIN_GAIN_DB, MAX_GAIN_DB)
      desiredGain = Math.pow(10, desiredGainDb / 20)
      if (peak > 1e-6) {
        desiredGain = Math.min(desiredGain, PEAK_CEILING / peak)
      }
    }

    const prevGain = this.appliedGain
    const tauGainMs = downlinkActive
      ? 12
      : desiredGain < prevGain
        ? (this.gateOpen ? 15 : 65)
        : 25
    const alphaGain = 1 - Math.exp(-dtMs / tauGainMs)
    let nextGain = prevGain + alphaGain * (desiredGain - prevGain)
    if (downlinkActive && nextGain > 1.0 && prevGain <= 1.0) nextGain = 1.0
    if (!this.gateOpen && Math.abs(nextGain - 1.0) < 1e-3) nextGain = 1.0
    this.appliedGain = nextGain

    // Fast path: untouched unity pass-through when idle and well below peak ceiling.
    if (prevGain === 1.0 && nextGain === 1.0 && peak <= PEAK_CEILING && this.limiterEnv <= PEAK_CEILING) {
      return samples
    }

    const out = new Float32Array(n)
    const limRelease = Math.exp(-1 / (0.045 * sampleRateHz))
    let limEnv = this.limiterEnv
    const gainStep = (nextGain - prevGain) / n
    for (let i = 0; i < n; i++) {
      const y = samples[i]! * (prevGain + gainStep * i)
      const ay = Math.abs(y)
      limEnv = ay > limEnv ? ay : limEnv * limRelease
      out[i] = limEnv > PEAK_CEILING ? (y * PEAK_CEILING) / limEnv : y
    }
    this.limiterEnv = limEnv
    return out
  }
}

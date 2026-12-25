// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Full-duplex acoustic echo canceller (PBFDAF + per-bin spectral residual suppressor with
// coherence double-talk protection) for browser live audio.
// Runs at 16 kHz with 16 ms blocks (B=256, N=512 FFT) and 28 partitions (448 ms echo tail),
// covering OS audio latency + acoustic propagation (20..150 ms) + room reverberation,
// while passing near-end human speech on top untouched (true full duplex, never a half-duplex gate).

const INTERNAL_RATE = 16_000
const BLOCK = 256 // 16 ms hop
const FFT_SIZE = 512 // 2 * BLOCK (overlap-save)
const BINS = (FFT_SIZE >> 1) + 1 // 257 complex bins
const PARTITIONS = 28 // 28 * 16 ms = 448 ms linear echo tail

// Precomputed radix-2 FFT tables for N=512
const BIT_REV = new Uint16Array(FFT_SIZE)
const COS_TAB = new Float32Array(FFT_SIZE >> 1)
const SIN_TAB = new Float32Array(FFT_SIZE >> 1)
{
  const bits = 9
  for (let i = 0; i < FFT_SIZE; i++) {
    let x = i
    let r = 0
    for (let b = 0; b < bits; b++) {
      r = (r << 1) | (x & 1)
      x >>= 1
    }
    BIT_REV[i] = r
  }
  for (let i = 0; i < (FFT_SIZE >> 1); i++) {
    const ang = (-2 * Math.PI * i) / FFT_SIZE
    COS_TAB[i] = Math.cos(ang)
    SIN_TAB[i] = Math.sin(ang)
  }
}

function fftInPlace(re: Float32Array, im: Float32Array, inverse: boolean): void {
  for (let i = 0; i < FFT_SIZE; i++) {
    const j = BIT_REV[i]!
    if (j > i) {
      const tr = re[i]!; re[i] = re[j]!; re[j] = tr
      const ti = im[i]!; im[i] = im[j]!; im[j] = ti
    }
  }
  const sign = inverse ? -1 : 1
  for (let len = 2; len <= FFT_SIZE; len <<= 1) {
    const half = len >> 1
    const step = FFT_SIZE / len
    for (let i = 0; i < FFT_SIZE; i += len) {
      for (let j = 0; j < half; j++) {
        const k = j * step
        const wr = COS_TAB[k]!
        const wi = sign * SIN_TAB[k]!
        const u = i + j
        const v = u + half
        const vr = re[v]! * wr - im[v]! * wi
        const vi = re[v]! * wi + im[v]! * wr
        re[v] = re[u]! - vr
        im[v] = im[u]! - vi
        re[u] = re[u]! + vr
        im[u] = im[u]! + vi
      }
    }
  }
  if (inverse) {
    const inv = 1 / FFT_SIZE
    for (let i = 0; i < FFT_SIZE; i++) {
      re[i] = re[i]! * inv
      im[i] = im[i]! * inv
    }
  }
}

function resampleLinear(input: Float32Array, srcRate: number, dstRate: number): Float32Array {
  if (srcRate === dstRate || input.length === 0) return input
  const ratio = srcRate / dstRate
  const outLen = Math.max(1, Math.round(input.length / ratio))
  const out = new Float32Array(outLen)
  const last = input.length - 1
  for (let i = 0; i < outLen; i++) {
    const pos = i * ratio
    const idx = Math.floor(pos)
    const frac = pos - idx
    const a = input[Math.min(idx, last)]!
    const b = input[Math.min(idx + 1, last)]!
    out[i] = a + (b - a) * frac
  }
  return out
}

export interface FullDuplexAecStats {
  preAecRmsDb: number
  postAecRmsDb: number
  maxPostAecDbDuringFarSpeech: number
  erleDb: number
  farActive: boolean
  uplinkBlocks: number
}

function energyToDb(energy: number, count: number): number {
  const mean = energy / Math.max(1, count)
  return mean > 1e-12 ? Math.round(100 * Math.log10(mean)) / 10 : -120
}

export class FullDuplexEchoCanceller {
  // Reference FIFO (16 kHz) fed continuously at render-time by startDownlink; sized to cover
  // 2048-sample uplink chunks even at 16 kHz (128 ms) plus main-thread jitter without drift.
  private readonly refQueue = new Float32Array(BLOCK * 12)
  private refRead = 0
  private refWrite = 0
  private refCount = 0

  // Overlap-save input history for far-end x and near-end d (512 samples each)
  private readonly xPrev = new Float32Array(BLOCK)
  private readonly dPrev = new Float32Array(BLOCK)
  private readonly micAccum = new Float32Array(BLOCK)
  private micAccumLen = 0

  // Partitioned far-end spectra X[p][k] and adaptive filter weights W[p][k]
  private readonly xRe = Array.from({ length: PARTITIONS }, () => new Float32Array(BINS))
  private readonly xIm = Array.from({ length: PARTITIONS }, () => new Float32Array(BINS))
  private readonly wRe = Array.from({ length: PARTITIONS }, () => new Float32Array(BINS))
  private readonly wIm = Array.from({ length: PARTITIONS }, () => new Float32Array(BINS))
  private partHead = 0

  // Smoothed per-bin power estimates for NLMS normalization & Wiener residual suppression
  private readonly xPower = new Float32Array(BINS)
  private readonly sEcho = new Float32Array(BINS)
  private readonly sErr = new Float32Array(BINS)
  private readonly sMic = new Float32Array(BINS)
  private readonly sRefTail = new Float32Array(BINS)

  // Scratch FFT buffers
  private readonly fftRe = new Float32Array(FFT_SIZE)
  private readonly fftIm = new Float32Array(FFT_SIZE)
  private readonly yRe = new Float32Array(BINS)
  private readonly yIm = new Float32Array(BINS)
  private readonly eRe = new Float32Array(BINS)
  private readonly eIm = new Float32Array(BINS)

  // Smooth overlap-add window for post-filtered output
  private readonly prevOutTail = new Float32Array(BLOCK)
  private readonly hann = new Float32Array(FFT_SIZE)

  // Smoothed echo-return-loss enhancement (ERLE) & far-end activity tracker
  private farActiveBlocks = 0
  private erleSmooth = 1
  private lastPreAecRmsDb = -120
  private lastPostAecRmsDb = -120
  private maxPostAecDbDuringFarSpeech = -120
  private uplinkBlocks = 0

  constructor() {
    for (let i = 0; i < FFT_SIZE; i++) {
      this.hann[i] = 0.5 * (1 - Math.cos((2 * Math.PI * i) / FFT_SIZE))
    }
  }

  /** Record downlink audio just scheduled for playback as far-end AEC reference. */
  feedDownlink(samples: Float32Array, sampleRateHz: number): void {
    if (samples.length === 0 || sampleRateHz <= 0) return
    const pcm16 = resampleLinear(samples, sampleRateHz, INTERNAL_RATE)
    const cap = this.refQueue.length
    for (let i = 0; i < pcm16.length; i++) {
      if (this.refCount >= cap) {
        this.refRead = (this.refRead + 1) % cap
        this.refCount -= 1
      }
      this.refQueue[this.refWrite] = pcm16[i]!
      this.refWrite = (this.refWrite + 1) % cap
      this.refCount += 1
    }
  }

  /** Clear queued future reference audio on barge-in playback stop. */
  clearDownlink(): void {
    // Keep already-playing tail inside partition history xRe/xIm, only drop unplayed future queue.
    this.refRead = this.refWrite
    this.refCount = 0
  }

  /** Reset transient and adaptive state between separate conversations. */
  reset(): void {
    this.refRead = 0
    this.refWrite = 0
    this.refCount = 0
    this.xPrev.fill(0)
    this.dPrev.fill(0)
    this.micAccum.fill(0)
    this.micAccumLen = 0
    this.partHead = 0
    for (let p = 0; p < PARTITIONS; p++) {
      this.xRe[p]!.fill(0)
      this.xIm[p]!.fill(0)
      this.wRe[p]!.fill(0)
      this.wIm[p]!.fill(0)
    }
    this.xPower.fill(0)
    this.sEcho.fill(0)
    this.sErr.fill(0)
    this.sMic.fill(0)
    this.sRefTail.fill(0)
    this.prevOutTail.fill(0)
    this.farActiveBlocks = 0
    this.erleSmooth = 1
    this.lastPreAecRmsDb = -120
    this.lastPostAecRmsDb = -120
    this.maxPostAecDbDuringFarSpeech = -120
    this.uplinkBlocks = 0
  }

  /** Read-only numeric echo telemetry (no audio samples) for live diagnostics. */
  stats(): FullDuplexAecStats {
    return {
      preAecRmsDb: this.lastPreAecRmsDb,
      postAecRmsDb: this.lastPostAecRmsDb,
      maxPostAecDbDuringFarSpeech: this.maxPostAecDbDuringFarSpeech,
      erleDb: Math.round(100 * Math.log10(Math.max(1, this.erleSmooth))) / 10,
      farActive: this.farActiveBlocks > 0,
      uplinkBlocks: this.uplinkBlocks,
    }
  }

  /**
   * Process one microphone capture chunk, returning echo-cancelled audio at the original sample rate.
   * Full-duplex: near-end human voice passes straight through even while downlink is playing.
   */
  processUplink(samples: Float32Array, sampleRateHz: number): Float32Array {
    if (samples.length === 0 || sampleRateHz <= 0) return samples
    const mic16 = resampleLinear(samples, sampleRateHz, INTERNAL_RATE)
    const totalBlocks = Math.floor((this.micAccumLen + mic16.length) / BLOCK)
    if (totalBlocks === 0) {
      for (let i = 0; i < mic16.length; i++) {
        this.micAccum[this.micAccumLen++] = mic16[i]!
      }
      return new Float32Array(0)
    }
    const out16 = new Float32Array(totalBlocks * BLOCK)
    let outPos = 0

    for (let i = 0; i < mic16.length; i++) {
      this.micAccum[this.micAccumLen++] = mic16[i]!
      if (this.micAccumLen === BLOCK) {
        const cleaned = this.processBlock16k(this.micAccum)
        out16.set(cleaned, outPos)
        outPos += BLOCK
        this.micAccumLen = 0
      }
    }
    return resampleLinear(out16, INTERNAL_RATE, sampleRateHz)
  }

  private popRefBlock(): Float32Array {
    const block = new Float32Array(BLOCK)
    const cap = this.refQueue.length
    const take = Math.min(BLOCK, this.refCount)
    for (let i = 0; i < take; i++) {
      block[i] = this.refQueue[this.refRead]!
      this.refRead = (this.refRead + 1) % cap
    }
    this.refCount -= take
    return block
  }

  private processBlock16k(dBlock: Float32Array): Float32Array {
    const xBlock = this.popRefBlock()

    // 1. FFT of far-end block [xPrev, xBlock] into ring slot partHead
    this.fftRe.set(this.xPrev, 0)
    this.fftRe.set(xBlock, BLOCK)
    this.fftIm.fill(0)
    fftInPlace(this.fftRe, this.fftIm, false)
    this.xPrev.set(xBlock)

    const curXRe = this.xRe[this.partHead]!
    const curXIm = this.xIm[this.partHead]!
    let xEnergyNow = 0
    for (let k = 0; k < BINS; k++) {
      const xr = this.fftRe[k]!
      const xi = this.fftIm[k]!
      curXRe[k] = xr
      curXIm[k] = xi
      xEnergyNow += xr * xr + xi * xi
    }

    // Track total far-end energy across the entire 448 ms echo window
    let xWindowEnergy = 0
    let maxFarPartEnergy = 0
    for (let p = 0; p < PARTITIONS; p++) {
      const slot = (this.partHead - p + PARTITIONS) % PARTITIONS
      const xrArr = this.xRe[slot]!
      const xiArr = this.xIm[slot]!
      let pE = 0
      for (let k = 0; k < BINS; k++) {
        pE += xrArr[k]! * xrArr[k]! + xiArr[k]! * xiArr[k]!
      }
      if (pE > maxFarPartEnergy) maxFarPartEnergy = pE
    }
    for (let k = 0; k < BINS; k++) {
      let sumP = 0
      for (let p = 0; p < PARTITIONS; p++) {
        const slot = (this.partHead - p + PARTITIONS) % PARTITIONS
        const xr = this.xRe[slot]![k]!
        const xi = this.xIm[slot]![k]!
        sumP += xr * xr + xi * xi
      }
      this.xPower[k] = 0.5 * this.xPower[k]! + 0.5 * sumP
      xWindowEnergy += sumP
      // Slow-decay reference spectrum envelope (models diffuse room tail + nonlinear harmonics up to ~250ms)
      const curP = curXRe[k]! * curXRe[k]! + curXIm[k]! * curXIm[k]!
      this.sRefTail[k] = Math.max(curP, 0.94 * this.sRefTail[k]!)
    }

    const farPresent = xWindowEnergy > 1e-3
    if (farPresent) this.farActiveBlocks = Math.min(this.farActiveBlocks + 1, 100)
    else this.farActiveBlocks = Math.max(this.farActiveBlocks - 1, 0)

    // 2. Partitioned convolution: Y[k] = sum_p W_p[k] * X_{head-p}[k]
    this.yRe.fill(0)
    this.yIm.fill(0)
    for (let p = 0; p < PARTITIONS; p++) {
      const slot = (this.partHead - p + PARTITIONS) % PARTITIONS
      const xrArr = this.xRe[slot]!
      const xiArr = this.xIm[slot]!
      const wrArr = this.wRe[p]!
      const wiArr = this.wIm[p]!
      for (let k = 0; k < BINS; k++) {
        const xr = xrArr[k]!
        const xi = xiArr[k]!
        const wr = wrArr[k]!
        const wi = wiArr[k]!
        this.yRe[k] = this.yRe[k]! + (wr * xr - wi * xi)
        this.yIm[k] = this.yIm[k]! + (wr * xi + wi * xr)
      }
    }

    // IFFT(Y) -> take second half (overlap-save linear echo estimate y[n])
    this.fftRe[0] = this.yRe[0]!; this.fftIm[0] = 0
    this.fftRe[BLOCK] = this.yRe[BLOCK]!; this.fftIm[BLOCK] = 0
    for (let k = 1; k < BLOCK; k++) {
      this.fftRe[k] = this.yRe[k]!; this.fftIm[k] = this.yIm[k]!
      this.fftRe[FFT_SIZE - k] = this.yRe[k]!; this.fftIm[FFT_SIZE - k] = -this.yIm[k]!
    }
    fftInPlace(this.fftRe, this.fftIm, true)

    // 3. Linear echo subtraction in time domain: e[n] = d[n] - y[n]
    const eBlock = new Float32Array(BLOCK)
    let dEnergy = 0
    let yEnergy = 0
    let eEnergy = 0
    for (let i = 0; i < BLOCK; i++) {
      const d = dBlock[i]!
      const y = this.fftRe[BLOCK + i]!
      const e = d - y
      eBlock[i] = e
      dEnergy += d * d
      yEnergy += y * y
      eEnergy += e * e
    }

    // 4. FFT of zero-padded error [0, eBlock] for constrained PBFDAF gradient update
    this.fftRe.fill(0, 0, BLOCK)
    this.fftRe.set(eBlock, BLOCK)
    this.fftIm.fill(0)
    fftInPlace(this.fftRe, this.fftIm, false)
    for (let k = 0; k < BINS; k++) {
      this.eRe[k] = this.fftRe[k]!
      this.eIm[k] = this.fftIm[k]!
    }

    // 5. Double-talk detection:
    // Never lock out initial convergence when yEnergy is still near zero (e.g. long 150ms acoustic delay).
    // Once converged (erleSmooth >= 1.8 and yEnergy > 1e-4), freeze weights whenever residual error jumps
    // relative to the predicted linear echo, or if mic energy exceeds far-end peak (Geigel rule).
    const instErle = eEnergy > 1e-9 ? dEnergy / eEnergy : 1
    const farTimePeakEnergy = maxFarPartEnergy / FFT_SIZE
    const geigelDoubleTalk = dEnergy > 1.8 * Math.max(farTimePeakEnergy, 1e-5) && dEnergy > 2e-3
    const convergedDoubleTalk =
      this.erleSmooth >= 1.8
      && yEnergy > 1e-4
      && eEnergy > 1.2 * yEnergy
      && instErle < 1.5
    const likelyDoubleTalk = farPresent && (geigelDoubleTalk || convergedDoubleTalk)

    if (farPresent && !likelyDoubleTalk && instErle > 1.05 && yEnergy > 1e-5) {
      this.erleSmooth = 0.92 * this.erleSmooth + 0.08 * Math.min(instErle, 30)
    }

    // 6. Adaptive PBFDAF weight update (frozen during double-talk to protect near-end voice)
    if (farPresent && !likelyDoubleTalk) {
      const mu = 0.5
      const eps = 1e-3
      for (let p = 0; p < PARTITIONS; p++) {
        const slot = (this.partHead - p + PARTITIONS) % PARTITIONS
        const xrArr = this.xRe[slot]!
        const xiArr = this.xIm[slot]!
        const wrArr = this.wRe[p]!
        const wiArr = this.wIm[p]!
        for (let k = 0; k < BINS; k++) {
          const norm = mu / (this.xPower[k]! + eps)
          const er = this.eRe[k]!
          const ei = this.eIm[k]!
          const xr = xrArr[k]!
          const xi = xiArr[k]!
          // grad = conj(X) * E
          const gr = xr * er + xi * ei
          const gi = xr * ei - xi * er
          wrArr[k] = wrArr[k]! + norm * gr
          wiArr[k] = wiArr[k]! + norm * gi
        }
        // Constrain impulse response of each partition to first BLOCK samples (anti-aliasing, 4 partitions/block)
        if ((p & 3) === (this.partHead & 3)) {
          this.fftRe[0] = wrArr[0]!; this.fftIm[0] = 0
          this.fftRe[BLOCK] = wrArr[BLOCK]!; this.fftIm[BLOCK] = 0
          for (let k = 1; k < BLOCK; k++) {
            this.fftRe[k] = wrArr[k]!; this.fftIm[k] = wiArr[k]!
            this.fftRe[FFT_SIZE - k] = wrArr[k]!; this.fftIm[FFT_SIZE - k] = -wiArr[k]!
          }
          fftInPlace(this.fftRe, this.fftIm, true)
          this.fftRe.fill(0, BLOCK, FFT_SIZE)
          this.fftIm.fill(0)
          fftInPlace(this.fftRe, this.fftIm, false)
          for (let k = 0; k < BINS; k++) {
            wrArr[k] = this.fftRe[k]!
            wiArr[k] = this.fftIm[k]!
          }
        }
      }
    }

    // 7. Per-bin spectral residual echo suppressor (NOT a half-duplex gate!):
    // Attenuates only frequency bins dominated by residual linear+nonlinear echo while preserving
    // uncorrelated near-end human voice bins at full gain.
    this.fftRe.set(this.dPrev, 0)
    this.fftRe.set(eBlock, BLOCK)
    this.dPrev.set(eBlock)
    for (let i = 0; i < FFT_SIZE; i++) {
      this.fftRe[i] = this.fftRe[i]! * this.hann[i]!
      this.fftIm[i] = 0
    }
    fftInPlace(this.fftRe, this.fftIm, false)

    // Estimate nonlinear/tail leakage coupling factor from far-end to residual error
    const leakageScale = farPresent
      ? Math.min(0.65, 0.12 + 0.35 / Math.max(1, this.erleSmooth))
      : 0

    for (let k = 0; k < BINS; k++) {
      const er = this.fftRe[k]!
      const ei = this.fftIm[k]!
      const pErr = er * er + ei * ei
      const pY = this.yRe[k]! * this.yRe[k]! + this.yIm[k]! * this.yIm[k]!
      this.sErr[k] = 0.55 * this.sErr[k]! + 0.45 * pErr
      this.sEcho[k] = 0.55 * this.sEcho[k]! + 0.45 * (pY * 0.35 + this.sRefTail[k]! * leakageScale * 0.25)
      this.sMic[k] = 0.55 * this.sMic[k]! + 0.45 * (dEnergy / BINS)

      let gain = 1
      if (farPresent) {
        const echoEst = this.sEcho[k]!
        const errEst = this.sErr[k]! + 1e-10
        // Wiener gain: ~0.04 on pure echo bins, -> 1.0 on bins where near-end human speech exceeds echo
        const overSub = 2.2
        const cleanEst = Math.max(0, errEst - overSub * echoEst)
        gain = Math.max(0.03, Math.min(1, cleanEst / errEst))
      }
      this.fftRe[k] = er * gain
      this.fftIm[k] = ei * gain
      if (k > 0 && k < BLOCK) {
        this.fftRe[FFT_SIZE - k] = this.fftRe[k]!
        this.fftIm[FFT_SIZE - k] = -this.fftIm[k]!
      }
    }
    this.fftIm[0] = 0
    this.fftIm[BLOCK] = 0
    fftInPlace(this.fftRe, this.fftIm, true)

    // Overlap-add synthesis (50% Hann COLA sums to 1.0 exactly)
    const out = new Float32Array(BLOCK)
    let outEnergy = 0
    for (let i = 0; i < BLOCK; i++) {
      const sample = Math.max(-1, Math.min(1, this.prevOutTail[i]! + this.fftRe[i]!))
      out[i] = sample
      outEnergy += sample * sample
      this.prevOutTail[i] = this.fftRe[BLOCK + i]!
    }

    this.uplinkBlocks += 1
    this.lastPreAecRmsDb = energyToDb(dEnergy, BLOCK)
    this.lastPostAecRmsDb = energyToDb(outEnergy, BLOCK)
    if (farPresent && this.lastPostAecRmsDb > this.maxPostAecDbDuringFarSpeech) {
      this.maxPostAecDbDuringFarSpeech = this.lastPostAecRmsDb
    }

    this.partHead = (this.partHead + 1) % PARTITIONS
    return out
  }
}

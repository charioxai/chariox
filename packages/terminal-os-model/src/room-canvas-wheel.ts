// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A wheel or trackpad gesture over the Room strip switches panes only on clear horizontal intent:
// accumulated horizontal distance past a pane-width threshold, clearly more horizontal than vertical,
// one switch per gesture while ignoring the swipe's decaying run-out, and never while scrolling inside
// horizontally scrollable content or an interactive terminal.
// After switching, `"switched"` reopens on clear opposite-direction travel, a distance-window speed
// rise above the decayed valley, a fresh post-silence (>= 60 ms, non-stalled) trackpad stroke, or
// idle silence (`wheelGestureIdleMs`). Shift + wheel uses a short discrete-click debounce (`50 ms`).

/** Milliseconds of silence after which an active wheel/trackpad gesture ends (unchanged from Row 1258). */
export const wheelGestureIdleMs = 220
/** Minimum |dx| / |dy| ratio required to treat a gesture as clearly horizontal. */
export const wheelHorizontalDominance = 2
/** Fraction of the pane width a horizontal trackpad swipe must travel to switch panes. */
export const wheelPaneWidthFraction = 0.25
export const wheelMinThresholdPx = 140
export const wheelMaxThresholdPx = 260
/** Default pane width used when a layout has not been measured yet. */
export const wheelDefaultPaneWidthPx = 560
/** Threshold for explicit Shift + wheel horizontal steps (one discrete wheel click). */
export const wheelShiftThresholdPx = 80

/** Discrete Shift + wheel click debounce (ignores 30 ms double-events, allows rapid 55+ ms clicks). */
const shiftDebounceMs = 50
/** Vertical travel beyond which a non-horizontal gesture locks as vertical reading. */
const verticalLockPx = 12
/** Minimum accumulated opposite-direction distance (px) required before a direction reversal reopens `"switched"`. */
const reversalCommitPx = 24
/** Gap above loaded 20-30 FPS frame intervals (and just below `silenceGapMs`) that starts a clean speed window without dividing by gap dt. */
const gapThresholdMs = 55
/** Real silence between fingers lifting and a new stroke landing when the page did not stall. */
const silenceGapMs = 60
/** Maximum per-frame interval (ms) considered normal trackpad cadence (60-120 Hz with browser jitter). */
const trackpadFrameMaxMs = 24
/** Genuine elapsed duration (ms) required per speed window (2 frames at 60 Hz, 4 frames at 120 Hz). */
const windowSpanMs = 28
/** Speed must drop below this fraction of the swipe's running peak before a later rise can reopen `"switched"`. */
const decayEnterRatio = 0.8
const riseMultiplier = 1.45
const postGapRiseMultiplier = 1.3
const defaultFrameDtMs = 16

export type WheelGesturePhase = "pending" | "horizontal" | "vertical" | "switched" | "blocked"

export interface WheelSample {
  readonly dx: number
  readonly dy: number
  readonly at: number
  readonly paneWidth?: number
  readonly shiftKey?: boolean
  readonly blockedByContent?: boolean
  /** Set by the caller when the page's frame clock showed a main-thread stall during this gap. */
  readonly stalled?: boolean
}

export interface WheelGesture {
  readonly phase: WheelGesturePhase
  readonly startedAt: number
  readonly lastAt: number
  readonly switchedAt: number | null
  readonly switchDirection?: -1 | 1
  readonly totalDx: number
  readonly totalAbsDy: number
  readonly peakSpeed?: number
  readonly valleySpeed?: number
  readonly valleyFrameDx?: number
  readonly inDecay?: boolean
  readonly gapMs?: number
  readonly firstGapDx?: number
  readonly winDx?: number
  readonly winDy?: number
  readonly winDt?: number
  readonly winFrames?: number
  readonly oppositeDx?: number
  readonly oppositeAbsDy?: number
}

export interface WheelStep {
  readonly navigate: -1 | 0 | 1
  readonly preventDefault: boolean
  readonly gesture: WheelGesture
}

/** The facts about a scrollable element the platform measures for the model. */
export interface ScrollNode {
  readonly parentElement: ScrollNode | null
  readonly scrollWidth: number
  readonly clientWidth: number
  readonly scrollHeight: number
  readonly clientHeight: number
  readonly scrollLeft: number
  readonly scrollTop: number
}

export function wheelSwitchThreshold(paneWidth: number, shiftKey = false): number {
  if (shiftKey) return wheelShiftThresholdPx
  const width = Number.isFinite(paneWidth) && paneWidth > 0 ? paneWidth : wheelDefaultPaneWidthPx
  return Math.max(wheelMinThresholdPx, Math.min(wheelMaxThresholdPx, Math.round(width * wheelPaneWidthFraction)))
}

/** Whether `target` sits inside a horizontally scrollable descendant of `boundary` (even when already at its edge). */
export function hasNestedHorizontalScroller<N extends ScrollNode>(
  target: N | null,
  boundary: N | null,
  overflowXFor: (node: N) => string,
): boolean {
  for (let node = target; node && node !== boundary; node = node.parentElement as N | null) {
    const overflow = overflowXFor(node)
    if (overflow !== "auto" && overflow !== "scroll" && overflow !== "overlay") continue
    if (node.scrollWidth - node.clientWidth > 1) return true
  }
  return false
}

export function advanceWheelGesture(previous: WheelGesture | null, sample: WheelSample): WheelStep {
  const dx = Number.isFinite(sample.dx) ? sample.dx : 0
  const dy = Number.isFinite(sample.dy) ? sample.dy : 0
  const shiftKey = sample.shiftKey === true
  const blockedByContent = sample.blockedByContent === true
  const stalled = sample.stalled === true
  const dt = previous ? Math.max(0, sample.at - previous.lastAt) : defaultFrameDtMs
  const idleLimit = shiftKey ? shiftDebounceMs : wheelGestureIdleMs
  const idleEnded = !previous || (!stalled && dt >= idleLimit)
  const absDxSample = Math.abs(dx)
  const absDySample = Math.abs(dy)

  let current: WheelGesture = idleEnded
    ? { phase: "pending", startedAt: sample.at, lastAt: sample.at, switchedAt: null, totalDx: 0, totalAbsDy: 0 }
    : previous!

  if (current.phase === "switched") {
    if (blockedByContent) {
      return {
        navigate: 0,
        preventDefault: false,
        gesture: { phase: "blocked", startedAt: sample.at, lastAt: sample.at, switchedAt: null, totalDx: 0, totalAbsDy: 0 },
      }
    }
    if (shiftKey) {
      return { navigate: 0, preventDefault: absDxSample > 0, gesture: { ...current, lastAt: sample.at } }
    }
    if (absDySample >= verticalLockPx && absDxSample < absDySample) {
      return {
        navigate: 0,
        preventDefault: false,
        gesture: { phase: "vertical", startedAt: sample.at, lastAt: sample.at, switchedAt: null, totalDx: dx, totalAbsDy: absDySample },
      }
    }
    if (absDxSample === 0 && absDySample === 0) {
      return { navigate: 0, preventDefault: false, gesture: { ...current, lastAt: sample.at } }
    }

    const switchDir: -1 | 1 = current.switchDirection ?? (current.totalDx >= 0 ? 1 : -1)
    const horizontalEvent = absDxSample > absDySample
    const sameDirection = dx !== 0 && Math.sign(dx) === switchDir
    const oppositeDirection = dx !== 0 && Math.sign(dx) !== switchDir

    if (oppositeDirection && horizontalEvent) {
      const oppositeDx = (current.oppositeDx ?? 0) + dx
      const oppositeAbsDy = (current.oppositeAbsDy ?? 0) + absDySample
      const absOpp = Math.abs(oppositeDx)
      if (absOpp >= reversalCommitPx && absOpp >= wheelHorizontalDominance * oppositeAbsDy) {
        current = {
          phase: "pending",
          startedAt: sample.at,
          lastAt: sample.at,
          switchedAt: null,
          totalDx: current.oppositeDx ?? 0,
          totalAbsDy: current.oppositeAbsDy ?? 0,
        }
      } else {
        return { navigate: 0, preventDefault: true, gesture: { ...current, lastAt: sample.at, oppositeDx, oppositeAbsDy } }
      }
    } else if (sameDirection && horizontalEvent) {
      let peakSpeed = current.peakSpeed ?? (absDxSample / defaultFrameDtMs)
      let inDecay = current.inDecay === true
      let valleySpeed = current.valleySpeed ?? peakSpeed
      let valleyFrameDx = current.valleyFrameDx ?? absDxSample

      if (stalled || dt >= gapThresholdMs) {
        // Flush a meaningful trailing pre-gap frame (>= 12 px, normal cadence) into valleySpeed; never divide by gap dt.
        const prevWinDx = current.winDx ?? 0
        const prevWinDt = current.winDt ?? 0
        const prevWinFrames = current.winFrames ?? 0
        if (!stalled && prevWinDx >= verticalLockPx && prevWinDt > 0 && prevWinDt <= trackpadFrameMaxMs) {
          const tailSpeed = prevWinDx / Math.max(4, prevWinDt)
          if (tailSpeed < peakSpeed) {
            inDecay = true
            valleySpeed = Math.min(valleySpeed, tailSpeed)
            if (prevWinFrames > 0) valleyFrameDx = Math.min(valleyFrameDx, prevWinDx / prevWinFrames)
          }
        }
        return {
          navigate: 0,
          preventDefault: true,
          gesture: {
            ...current,
            lastAt: sample.at,
            peakSpeed,
            inDecay: stalled ? inDecay : true,
            gapMs: stalled ? 0 : dt,
            firstGapDx: stalled ? 0 : absDxSample,
            valleySpeed,
            valleyFrameDx,
            winDx: absDxSample,
            winDy: absDySample,
            winDt: 0,
            winFrames: 1,
            oppositeDx: 0,
            oppositeAbsDy: 0,
          },
        }
      }

      const winDx = (current.winDx ?? 0) + absDxSample
      const winDy = (current.winDy ?? 0) + absDySample
      const winDt = (current.winDt ?? 0) + dt
      const winFrames = (current.winFrames ?? 0) + 1
      const gapMs = current.gapMs ?? 0
      const firstGapDx = current.firstGapDx ?? 0
      const clearlyHorizontal = winDx >= wheelHorizontalDominance * winDy
      const threshold = wheelSwitchThreshold(sample.paneWidth ?? wheelDefaultPaneWidthPx, false)

      // After real silence (>= 60 ms, not stalled), a crisp 2-frame burst reaching full threshold at trackpad cadence is a new flick.
      const crispBurstAfterSilence =
        gapMs >= silenceGapMs && dt <= trackpadFrameMaxMs && clearlyHorizontal &&
        winDx >= threshold && absDxSample >= firstGapDx * 0.9

      if (!crispBurstAfterSilence && (winDt < windowSpanMs || winFrames < 2)) {
        return {
          navigate: 0,
          preventDefault: true,
          gesture: {
            ...current,
            lastAt: sample.at,
            peakSpeed,
            inDecay,
            valleySpeed,
            winDx,
            winDy,
            winDt,
            winFrames,
            oppositeDx: 0,
            oppositeAbsDy: 0,
          },
        }
      }

      const spanMs = gapMs > 0 ? (winDt * winFrames) / Math.max(1, winFrames - 1) : winDt
      const speed = winDx / Math.max(4, spanMs)
      const avgFrameDx = winDx / winFrames
      const mult = gapMs > 0 ? postGapRiseMultiplier : riseMultiplier
      const avgDt = winDt / Math.max(1, winFrames - 1)
      // After real silence (>= 60 ms, not stalled), a non-decaying accelerating stroke at trackpad cadence is a fresh swipe.
      const freshRisingAfterSilence =
        gapMs >= silenceGapMs && avgDt <= trackpadFrameMaxMs && firstGapDx > 0 && absDxSample >= firstGapDx * 1.15

      if (!inDecay) {
        if (speed >= peakSpeed * decayEnterRatio) {
          peakSpeed = Math.max(peakSpeed, speed)
          valleySpeed = peakSpeed
          valleyFrameDx = Math.max(valleyFrameDx, avgFrameDx)
        } else {
          inDecay = true
          valleySpeed = speed
          valleyFrameDx = avgFrameDx
        }
      } else if (clearlyHorizontal && (crispBurstAfterSilence || freshRisingAfterSilence || (speed > valleySpeed * mult && avgFrameDx > valleyFrameDx))) {
        current = {
          phase: "pending",
          startedAt: sample.at,
          lastAt: sample.at,
          switchedAt: null,
          totalDx: switchDir * Math.max(0, winDx - absDxSample),
          totalAbsDy: Math.max(0, winDy - absDySample),
          peakSpeed: speed,
        }
      } else {
        valleySpeed = Math.min(valleySpeed, speed)
        valleyFrameDx = Math.min(valleyFrameDx, avgFrameDx)
      }

      if (current.phase === "switched") {
        return {
          navigate: 0,
          preventDefault: true,
          gesture: {
            ...current,
            lastAt: sample.at,
            peakSpeed,
            inDecay,
            gapMs: 0,
            firstGapDx: 0,
            valleySpeed,
            valleyFrameDx,
            winDx: 0,
            winDy: 0,
            winDt: 0,
            winFrames: 0,
            oppositeDx: 0,
            oppositeAbsDy: 0,
          },
        }
      }
    } else {
      return { navigate: 0, preventDefault: horizontalEvent, gesture: { ...current, lastAt: sample.at } }
    }
  }

  if (blockedByContent || current.phase === "blocked") {
    return { navigate: 0, preventDefault: false, gesture: { ...current, phase: "blocked", lastAt: sample.at } }
  }
  if (current.phase === "vertical") {
    return { navigate: 0, preventDefault: false, gesture: { ...current, lastAt: sample.at } }
  }

  const totalDx = current.totalDx + dx
  const totalAbsDy = current.totalAbsDy + absDySample
  const absDx = Math.abs(totalDx)
  const winDx = (current.winDx ?? 0) + absDxSample
  const winDt = (current.winDt ?? 0) + (current.totalDx === 0 ? defaultFrameDtMs : Math.min(gapThresholdMs, dt))
  const peakSpeed = winDt >= windowSpanMs
    ? Math.max(current.peakSpeed ?? 0, winDx / Math.max(4, winDt))
    : Math.max(current.peakSpeed ?? 0, absDxSample / defaultFrameDtMs)

  if (!shiftKey && totalAbsDy >= verticalLockPx && absDx < wheelHorizontalDominance * totalAbsDy) {
    return { navigate: 0, preventDefault: false, gesture: { ...current, phase: "vertical", lastAt: sample.at, totalDx, totalAbsDy } }
  }

  const clearlyHorizontal = shiftKey ? absDx > 0 : absDx >= wheelHorizontalDominance * totalAbsDy && absDx > 0
  const sampleHorizontal = shiftKey ? absDxSample > 0 : absDxSample >= wheelHorizontalDominance * absDySample && absDxSample > 0
  const threshold = wheelSwitchThreshold(sample.paneWidth ?? wheelDefaultPaneWidthPx, shiftKey)

  if (clearlyHorizontal && absDx >= threshold) {
    const direction: -1 | 1 = totalDx > 0 ? 1 : -1
    const switchSpeed = Math.max(peakSpeed, winDx / Math.max(defaultFrameDtMs, winDt))
    return {
      navigate: direction,
      preventDefault: true,
      gesture: {
        phase: "switched",
        startedAt: current.startedAt,
        lastAt: sample.at,
        switchedAt: sample.at,
        switchDirection: direction,
        totalDx,
        totalAbsDy,
        peakSpeed: switchSpeed,
        valleySpeed: switchSpeed,
        valleyFrameDx: absDxSample,
        inDecay: false,
        gapMs: 0,
        firstGapDx: 0,
        winDx: 0,
        winDy: 0,
        winDt: 0,
        winFrames: 0,
        oppositeDx: 0,
        oppositeAbsDy: 0,
      },
    }
  }

  const nextPhase: WheelGesturePhase = clearlyHorizontal && absDx >= verticalLockPx ? "horizontal" : current.phase
  const preventDefault = shiftKey ? absDxSample > 0 : (nextPhase === "horizontal" || sampleHorizontal) && absDxSample > absDySample
  return {
    navigate: 0,
    preventDefault,
    gesture: {
      ...current,
      phase: nextPhase,
      lastAt: sample.at,
      totalDx,
      totalAbsDy,
      peakSpeed,
      winDx: winDt >= windowSpanMs ? 0 : winDx,
      winDt: winDt >= windowSpanMs ? 0 : winDt,
    },
  }
}

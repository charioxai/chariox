// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A wheel or trackpad gesture over the Room strip switches panes only on clear horizontal intent:
// accumulated horizontal distance past a pane-width threshold, clearly more horizontal than vertical,
// one switch per gesture while ignoring the swipe's decaying run-out (reopening on a quiet gap,
// clear opposite-direction travel, or smoothed speed rising again after deep decay), and never
// while scrolling inside horizontally scrollable content or an interactive terminal.

/** Milliseconds of silence after which a trackpad gesture has ended (absorbs post-switch render stalls). */
export const wheelGestureIdleMs = 250
/** Milliseconds of silence after which an explicit Shift + wheel discrete click gesture has ended. */
const shiftGestureIdleMs = 120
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
/** Vertical travel beyond which a non-horizontal gesture locks as vertical reading. */
const verticalLockPx = 12
/** Minimum delay after a switch before smoothed re-acceleration can reopen `"switched"`. */
const reaccelMinDelayMs = 120
/** Minimum accumulated opposite-direction distance (px) required before a direction reversal reopens `"switched"`. */
const reversalCommitPx = 24
/** Smoothed window bounds: at least 3 same-direction events spanning at least 32 ms of event timestamps. */
const smoothWindowMinSamples = 3
const smoothWindowMinSpanMs = 32
const smoothWindowMaxSamples = 8
/** Single-event interval above which a still-large delta looks like a render stall rather than decayed run-out. */
const stallDtMs = 80
const stallMinDxPx = 12
/** Smoothed speed (px/ms) must fall below both this ratio of peak and this ceiling to confirm deep run-out decay. */
const fallenSpeedRatio = 0.35
const fallenSpeedPxPerMs = 0.42
/** Smoothed speed (px/ms) and average delta must rise clearly above the smoothed trough to confirm a new finger stroke. */
const riseSpeedMultiplier = 2.6
const riseMinSpeedPxPerMs = 0.85
const riseAvgDxMultiplier = 1.8
const riseMinAvgDxPx = 12
const riseMinSampleDxPx = 10
const defaultFrameDtMs = 16

export type WheelGesturePhase = "pending" | "horizontal" | "vertical" | "switched" | "blocked"

export interface WheelSample {
  readonly dx: number
  readonly dy: number
  readonly at: number
  readonly paneWidth?: number
  readonly shiftKey?: boolean
  readonly blockedByContent?: boolean
}

export interface WheelTailSample {
  readonly dt: number
  readonly absDx: number
  readonly absDy: number
}

export interface WheelGesture {
  readonly phase: WheelGesturePhase
  readonly startedAt: number
  readonly lastAt: number
  readonly switchedAt: number | null
  readonly switchDirection?: -1 | 1
  readonly totalDx: number
  readonly totalAbsDy: number
  /** Peak smoothed or single-frame speed (px/ms) seen in this gesture before decay. */
  readonly peakSpeed?: number
  /** Lowest smoothed multi-event speed (px/ms) seen after the switch (never latched by one tiny tick). */
  readonly troughSpeed?: number
  /** Average per-event |dx| in the window that recorded `troughSpeed`. */
  readonly troughAvgDx?: number
  /** Recent same-direction samples used to compute smoothed multi-event speed. */
  readonly tail?: readonly WheelTailSample[]
  /** Accumulated opposite-direction travel while still in `"switched"` (filters lift bounces). */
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

interface SmoothedWindow {
  readonly speed: number
  readonly avgDx: number
  readonly minDx: number
  readonly firstDx: number
  readonly lastDx: number
  readonly sumDx: number
  readonly sumDy: number
  readonly hasStallGap: boolean
}

function smoothedTailWindow(tail: readonly WheelTailSample[]): SmoothedWindow | null {
  const n = tail.length
  if (n < smoothWindowMinSamples) return null
  let sumDx = 0
  let sumDy = 0
  let sumDt = 0
  let minDx = Infinity
  let count = 0
  let firstDx = 0
  let hasStallGap = false
  const lastDx = tail[n - 1]!.absDx
  for (let i = n - 1; i >= 0; i -= 1) {
    const item = tail[i]!
    sumDx += item.absDx
    sumDy += item.absDy
    sumDt += item.dt
    if (item.absDx < minDx) minDx = item.absDx
    if (item.dt >= stallDtMs && item.absDx >= stallMinDxPx) hasStallGap = true
    firstDx = item.absDx
    count += 1
    if (count >= smoothWindowMinSamples && sumDt >= smoothWindowMinSpanMs) {
      return {
        speed: sumDx / sumDt,
        avgDx: sumDx / count,
        minDx,
        firstDx,
        lastDx,
        sumDx,
        sumDy,
        hasStallGap,
      }
    }
  }
  return null
}

function appendTail(tail: readonly WheelTailSample[] | undefined, entry: WheelTailSample): readonly WheelTailSample[] {
  const base = tail ?? []
  const next = base.length >= smoothWindowMaxSamples ? base.slice(base.length - smoothWindowMaxSamples + 1) : base.slice()
  next.push(entry)
  return next
}

export function advanceWheelGesture(previous: WheelGesture | null, sample: WheelSample): WheelStep {
  const dx = Number.isFinite(sample.dx) ? sample.dx : 0
  const dy = Number.isFinite(sample.dy) ? sample.dy : 0
  const shiftKey = sample.shiftKey === true
  const blockedByContent = sample.blockedByContent === true
  const dt = previous ? Math.max(0, sample.at - previous.lastAt) : defaultFrameDtMs
  const idleLimit = shiftKey ? shiftGestureIdleMs : wheelGestureIdleMs
  const idleEnded = !previous || dt >= idleLimit
  const absDxSample = Math.abs(dx)
  const absDySample = Math.abs(dy)
  const sampleSpeed = absDxSample / Math.max(defaultFrameDtMs, dt)

  let current: WheelGesture = idleEnded
    ? { phase: "pending", startedAt: sample.at, lastAt: sample.at, switchedAt: null, totalDx: 0, totalAbsDy: 0 }
    : previous!

  // After a switch, keep swallowing the previous swipe's decaying run-out until one of three signals
  // shows a new user intent: a quiet gap (`idleEnded`), clear accumulated opposite-direction travel
  // (`>= reversalCommitPx`), or smoothed multi-event speed rising strongly after deep run-out decay.
  // Reopening always starts a fresh `"pending"` gesture so the full sensitivity threshold still applies.
  if (current.phase === "switched") {
    if (blockedByContent) {
      return {
        navigate: 0,
        preventDefault: false,
        gesture: { phase: "blocked", startedAt: sample.at, lastAt: sample.at, switchedAt: null, totalDx: 0, totalAbsDy: 0 },
      }
    }
    if (!shiftKey && absDySample >= verticalLockPx && absDxSample < absDySample) {
      return {
        navigate: 0,
        preventDefault: false,
        gesture: { phase: "vertical", startedAt: sample.at, lastAt: sample.at, switchedAt: null, totalDx: dx, totalAbsDy: absDySample },
      }
    }
    const switchDir: -1 | 1 = current.switchDirection ?? (current.totalDx >= 0 ? 1 : -1)
    const horizontalEvent = shiftKey || absDxSample > absDySample
    const sameDirection = dx !== 0 && Math.sign(dx) === switchDir
    const oppositeDirection = dx !== 0 && Math.sign(dx) !== switchDir

    if (oppositeDirection && horizontalEvent) {
      const oppositeDx = (current.oppositeDx ?? 0) + dx
      const oppositeAbsDy = (current.oppositeAbsDy ?? 0) + absDySample
      const absOpposite = Math.abs(oppositeDx)
      const clearOpposite = shiftKey
        ? absOpposite >= reversalCommitPx
        : absOpposite >= reversalCommitPx && absOpposite >= wheelHorizontalDominance * oppositeAbsDy
      if (clearOpposite) {
        // Seed fresh `"pending"` with prior opposite travel so the current sample adds on top without losing distance.
        current = {
          phase: "pending",
          startedAt: sample.at,
          lastAt: sample.at,
          switchedAt: null,
          totalDx: current.oppositeDx ?? 0,
          totalAbsDy: current.oppositeAbsDy ?? 0,
          peakSpeed: sampleSpeed,
        }
      } else {
        return {
          navigate: 0,
          preventDefault: true,
          gesture: {
            ...current,
            lastAt: sample.at,
            oppositeDx,
            oppositeAbsDy,
          },
        }
      }
    } else if (sameDirection && horizontalEvent) {
      const nextTail = appendTail(current.tail, { dt, absDx: absDxSample, absDy: absDySample })
      const win = smoothedTailWindow(nextTail)
      const peakSpeed = Math.max(current.peakSpeed ?? sampleSpeed, win ? win.speed : sampleSpeed)
      const sinceSwitch = current.switchedAt !== null ? Math.max(0, sample.at - current.switchedAt) : reaccelMinDelayMs
      let troughSpeed = current.troughSpeed
      let troughAvgDx = current.troughAvgDx

      if (win && sinceSwitch >= reaccelMinDelayMs && troughSpeed !== undefined && troughAvgDx !== undefined) {
        const hasFallen = troughSpeed <= Math.min(peakSpeed * fallenSpeedRatio, fallenSpeedPxPerMs)
        const clearlyHorizontalWindow = shiftKey || win.sumDx >= wheelHorizontalDominance * win.sumDy
        const isRising = hasFallen
          && clearlyHorizontalWindow
          && win.minDx >= riseMinSampleDxPx
          && win.lastDx >= win.firstDx * 0.85
          && win.speed >= Math.max(troughSpeed * riseSpeedMultiplier, riseMinSpeedPxPerMs)
          && win.avgDx >= Math.max(troughAvgDx * riseAvgDxMultiplier, riseMinAvgDxPx)
        if (isRising) {
          // Seed fresh `"pending"` with the prior frames in this rising window (excluding the current sample, which falls through).
          current = {
            phase: "pending",
            startedAt: sample.at,
            lastAt: sample.at,
            switchedAt: null,
            totalDx: switchDir * (win.sumDx - absDxSample),
            totalAbsDy: win.sumDy - absDySample,
            peakSpeed: win.speed,
          }
        } else {
          if (!win.hasStallGap && win.speed < troughSpeed) {
            troughSpeed = win.speed
            troughAvgDx = win.avgDx
          }
          return {
            navigate: 0,
            preventDefault: true,
            gesture: {
              ...current,
              lastAt: sample.at,
              peakSpeed,
              troughSpeed,
              troughAvgDx,
              tail: nextTail,
              oppositeDx: 0,
              oppositeAbsDy: 0,
            },
          }
        }
      } else {
        if (win && !win.hasStallGap) {
          if (troughSpeed === undefined || win.speed < troughSpeed) {
            troughSpeed = win.speed
            troughAvgDx = win.avgDx
          }
        }
        return {
          navigate: 0,
          preventDefault: true,
          gesture: {
            ...current,
            lastAt: sample.at,
            peakSpeed,
            troughSpeed,
            troughAvgDx,
            tail: nextTail,
            oppositeDx: 0,
            oppositeAbsDy: 0,
          },
        }
      }
    } else {
      return {
        navigate: 0,
        preventDefault: horizontalEvent,
        gesture: { ...current, lastAt: sample.at },
      }
    }
  }

  // Scrolling inside a wide code block, table, or terminal locks this gesture to content until it ends.
  if (blockedByContent || current.phase === "blocked") {
    return {
      navigate: 0,
      preventDefault: false,
      gesture: { ...current, phase: "blocked", lastAt: sample.at },
    }
  }

  // Once a gesture is vertical reading or diagonal drift, tail sideways ticks never hijack it into a pane switch.
  if (current.phase === "vertical") {
    return {
      navigate: 0,
      preventDefault: false,
      gesture: { ...current, lastAt: sample.at },
    }
  }

  const totalDx = current.totalDx + dx
  const totalAbsDy = current.totalAbsDy + absDySample
  const absDx = Math.abs(totalDx)
  const nextTail = appendTail(current.tail, { dt, absDx: absDxSample, absDy: absDySample })
  const win = smoothedTailWindow(nextTail)
  const nextPeakSpeed = Math.max(current.peakSpeed ?? 0, win ? win.speed : sampleSpeed)

  // If meaningful vertical movement has accumulated and horizontal travel is not clearly dominant,
  // lock this gesture as vertical reading so neither diagonal scroll nor tail drift can switch panes.
  if (!shiftKey && totalAbsDy >= verticalLockPx && absDx < wheelHorizontalDominance * totalAbsDy) {
    return {
      navigate: 0,
      preventDefault: false,
      gesture: { ...current, phase: "vertical", lastAt: sample.at, totalDx, totalAbsDy },
    }
  }

  const clearlyHorizontal = shiftKey ? absDx > 0 : absDx >= wheelHorizontalDominance * totalAbsDy && absDx > 0
  const sampleHorizontal = shiftKey ? absDxSample > 0 : absDxSample >= wheelHorizontalDominance * absDySample && absDxSample > 0
  const threshold = wheelSwitchThreshold(sample.paneWidth ?? wheelDefaultPaneWidthPx, shiftKey)

  if (clearlyHorizontal && absDx >= threshold) {
    const direction: -1 | 1 = totalDx > 0 ? 1 : -1
    const switchTail: readonly WheelTailSample[] = [{ dt: Math.max(defaultFrameDtMs, dt), absDx: absDxSample, absDy: absDySample }]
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
        peakSpeed: nextPeakSpeed,
        tail: switchTail,
        oppositeDx: 0,
        oppositeAbsDy: 0,
      },
    }
  }

  const nextPhase: WheelGesturePhase = clearlyHorizontal && absDx >= verticalLockPx ? "horizontal" : current.phase
  const preventDefault = shiftKey
    ? absDxSample > 0
    : (nextPhase === "horizontal" || sampleHorizontal) && absDxSample > absDySample

  return {
    navigate: 0,
    preventDefault,
    gesture: {
      ...current,
      phase: nextPhase,
      lastAt: sample.at,
      totalDx,
      totalAbsDy,
      peakSpeed: nextPeakSpeed,
      tail: nextTail,
    },
  }
}

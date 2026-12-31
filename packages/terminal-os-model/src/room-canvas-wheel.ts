// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A wheel or trackpad gesture over the Room strip switches panes only on clear horizontal intent:
// accumulated horizontal distance past a pane-width threshold, clearly more horizontal than vertical,
// one switch per gesture while ignoring the swipe's decaying run-out (reopening on a quiet gap,
// direction reversal, or speed rising again after falling), and never while scrolling inside
// horizontally scrollable content or an interactive terminal.

/** Milliseconds of silence after which a wheel/trackpad gesture has ended. */
export const wheelGestureIdleMs = 120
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
/** Clamped sample interval bounds (ms) used to compute horizontal wheel speed. */
const minSpeedDtMs = 8
const maxSpeedDtMs = 64
const defaultFrameDtMs = 16
/** Minimum delay after a switch before a speed rise can reopen `"switched"` (avoids peak continuation & Shift+wheel double ticks). */
const reaccelMinDelayMs = 80
/** Minimum opposite-direction travel (px) to treat a direction reversal as intentional rather than a 1–3 px lift bounce. */
const reversalMinDxPx = 4
/** Speed fall thresholds that confirm the previous swipe's run-out has started decaying. */
const fallenSpeedRatio = 0.55
const fallenSpeedPxPerMs = 0.45
/** Speed & magnitude rise thresholds that distinguish a new finger stroke from run-out jitter. */
const riseSpeedMultiplier = 2.2
const riseMinSpeedPxPerMs = 0.6
const riseDxMultiplier = 1.8
const riseMinDxPx = 10
/** Single-frame jump large and fast enough to reopen immediately without waiting for a second frame. */
const immediateRiseDxPx = 45
const immediateRiseSpeedPxPerMs = 2.0
const immediateRiseDxMultiplier = 2.5

export type WheelGesturePhase = "pending" | "horizontal" | "vertical" | "switched" | "blocked"

export interface WheelSample {
  readonly dx: number
  readonly dy: number
  readonly at: number
  readonly paneWidth?: number
  readonly shiftKey?: boolean
  readonly blockedByContent?: boolean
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
  readonly peakAbsDx?: number
  readonly minSpeed?: number
  readonly minAbsDx?: number
  readonly riseStreak?: number
  readonly pendingRiseDx?: number
  readonly pendingRiseAbsDy?: number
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
  const dt = previous ? Math.max(0, sample.at - previous.lastAt) : defaultFrameDtMs
  const idleEnded = !previous || dt >= wheelGestureIdleMs
  const speedDt = previous ? Math.max(minSpeedDtMs, Math.min(maxSpeedDtMs, dt)) : defaultFrameDtMs
  const absDxSample = Math.abs(dx)
  const absDySample = Math.abs(dy)
  const speed = absDxSample / speedDt

  let current: WheelGesture = idleEnded
    ? { phase: "pending", startedAt: sample.at, lastAt: sample.at, switchedAt: null, totalDx: 0, totalAbsDy: 0 }
    : previous!

  // After a switch, keep swallowing the previous swipe's decaying run-out until one of three signals
  // shows a new user intent: a quiet gap (`idleEnded`), a clear direction reversal, or speed rising
  // again after having fallen. Reopening always starts a fresh `"pending"` gesture so the full
  // sensitivity threshold is still required.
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
    const reversed = dx !== 0 && Math.sign(dx) !== switchDir && horizontalEvent && absDxSample >= reversalMinDxPx
    if (reversed) {
      current = { phase: "pending", startedAt: sample.at, lastAt: sample.at, switchedAt: null, totalDx: 0, totalAbsDy: 0 }
    } else if (dx !== 0 && Math.sign(dx) === switchDir && horizontalEvent) {
      const peakSpeed = current.peakSpeed ?? speed
      const peakAbsDx = current.peakAbsDx ?? absDxSample
      const minSpeed = current.minSpeed ?? speed
      const minAbsDx = current.minAbsDx ?? absDxSample
      const sinceSwitch = current.switchedAt !== null ? Math.max(0, sample.at - current.switchedAt) : reaccelMinDelayMs
      const hasFallen = minSpeed <= peakSpeed * fallenSpeedRatio || minSpeed <= fallenSpeedPxPerMs
      const isRising = sinceSwitch >= reaccelMinDelayMs
        && hasFallen
        && speed >= Math.max(minSpeed * riseSpeedMultiplier, riseMinSpeedPxPerMs)
        && absDxSample >= Math.max(minAbsDx * riseDxMultiplier, riseMinDxPx)
      if (isRising) {
        const nextStreak = (current.riseStreak ?? 0) + 1
        const immediate = absDxSample >= immediateRiseDxPx
          && speed >= immediateRiseSpeedPxPerMs
          && absDxSample >= minAbsDx * immediateRiseDxMultiplier
        if (nextStreak >= 2 || immediate) {
          current = {
            phase: "pending",
            startedAt: current.riseStreak ? current.lastAt : sample.at,
            lastAt: sample.at,
            switchedAt: null,
            totalDx: current.pendingRiseDx ?? 0,
            totalAbsDy: current.pendingRiseAbsDy ?? 0,
            peakSpeed: speed,
            peakAbsDx: absDxSample,
          }
        } else {
          return {
            navigate: 0,
            preventDefault: true,
            gesture: {
              ...current,
              lastAt: sample.at,
              riseStreak: nextStreak,
              pendingRiseDx: dx,
              pendingRiseAbsDy: absDySample,
            },
          }
        }
      } else {
        const stillClimbingPeak = sinceSwitch < reaccelMinDelayMs
        const nextPeakSpeed = Math.max(peakSpeed, speed)
        const nextPeakAbsDx = Math.max(peakAbsDx, absDxSample)
        const nextMinSpeed = stillClimbingPeak && speed > peakSpeed ? speed : Math.min(minSpeed, speed)
        const nextMinAbsDx = stillClimbingPeak && absDxSample > peakAbsDx ? absDxSample : Math.min(minAbsDx, absDxSample)
        return {
          navigate: 0,
          preventDefault: true,
          gesture: {
            ...current,
            lastAt: sample.at,
            peakSpeed: nextPeakSpeed,
            peakAbsDx: nextPeakAbsDx,
            minSpeed: nextMinSpeed,
            minAbsDx: nextMinAbsDx,
            riseStreak: 0,
            pendingRiseDx: 0,
            pendingRiseAbsDy: 0,
          },
        }
      }
    } else {
      return {
        navigate: 0,
        preventDefault: horizontalEvent,
        gesture: { ...current, lastAt: sample.at, riseStreak: 0, pendingRiseDx: 0, pendingRiseAbsDy: 0 },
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
  const nextPeakSpeed = Math.max(current.peakSpeed ?? 0, speed)
  const nextPeakAbsDx = Math.max(current.peakAbsDx ?? 0, absDxSample)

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
        peakAbsDx: nextPeakAbsDx,
        minSpeed: speed,
        minAbsDx: absDxSample,
        riseStreak: 0,
        pendingRiseDx: 0,
        pendingRiseAbsDy: 0,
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
      peakAbsDx: nextPeakAbsDx,
    },
  }
}

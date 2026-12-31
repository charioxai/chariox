// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A wheel or trackpad gesture over the Room strip switches panes only on clear horizontal intent:
// accumulated horizontal distance past a pane-width threshold, clearly more horizontal than vertical,
// one switch per gesture while ignoring the swipe's decaying run-out (reopening immediately on
// opposite-direction travel or when same-direction speed in px/ms stays clearly above what the
// run-out would have now), and never while scrolling inside horizontally scrollable content or an
// interactive terminal.

/** Milliseconds of silence after which an active wheel/trackpad gesture ends (unchanged from Row 1258). */
export const wheelGestureIdleMs = 220
/** Milliseconds of silence after which a `"switched"` run-out envelope ends on its own (no rest wait required before this). */
const switchedGestureIdleMs = 400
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
/** Minimum accumulated opposite-direction distance (px) required before a direction reversal reopens `"switched"`. */
const reversalCommitPx = 24
/** Minimum event-timestamp span (ms) per speed reading: 1 frame at 60 Hz, 2 frames at 120 Hz. */
const velocityWindowMs = 15
const minSampleDtMs = 4
/** Fastest physical decay constant (ms) allowed per non-gap window (stops frame-interval jitter from collapsing `runoutSpeed`). */
const maxDecayRateTauMs = 140
/** Exponential decay constant (ms) for what the run-out would have now while speed holds above it. */
const runoutDecayTauMs = 240
/** Quiet/stall gap threshold (ms): below 60 ms so 60 ms gaps count, above frame-interval jitter. */
const gapCheckMs = 55
/** Drop below running peak needed to enter decay (ignores slow-drag ramp-up ripples). */
const decayEntryRatio = 0.75
/** Margin above `runoutSpeed` required before counterfactual run-out decay starts (ignores slow-drag wobble). */
const aboveMarginMultiplier = 1.12
/** Same-direction speed must exceed expected run-out speed by this factor for two consecutive windows. */
const riseSpeedMultiplier = 1.5
const riseConfirmWindows = 2
/** Post-gap or dropped-frame (> 24 ms) rising windows must not decay. */
const nonDecayingRatio = 0.96
const fastCadenceWinDtMs = 24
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

export interface WheelGesture {
  readonly phase: WheelGesturePhase
  readonly startedAt: number
  readonly lastAt: number
  readonly switchedAt: number | null
  readonly switchDirection?: -1 | 1
  readonly totalDx: number
  readonly totalAbsDy: number
  /** Current run-out speed (px/ms): only drops when two consecutive windows are slower (or across a quiet gap). */
  readonly runoutSpeed?: number
  /** Previous completed speed window (px/ms and px), filtering single-tick dips and dropped-frame jitter. */
  readonly prevWinSpeed?: number
  readonly prevWinDx?: number
  /** Whether speed has clearly entered decay (below peak) or crossed a quiet gap. */
  readonly decaying?: boolean
  /** Whether the current reference came from a quiet/stall gap (requires non-decaying post-gap windows). */
  readonly afterGap?: boolean
  /** Horizontal distance of the event that ended the gap (decays below this on a stalled/jittered tail, rises above on a new swipe). */
  readonly gapDx?: number
  /** Elapsed time (ms) while speed has stayed clearly above `runoutSpeed` (counterfactual run-out decay clock). */
  readonly aboveMs?: number
  /** Uncompleted velocity window accumulator (fills to >= velocityWindowMs before emitting one speed reading). */
  readonly winDx?: number
  readonly winDy?: number
  readonly winDt?: number
  /** Consecutive completed speed windows clearly above `expectedNow * riseSpeedMultiplier`. */
  readonly riseCount?: number
  readonly prevRiseSpeed?: number
  readonly prevRiseDx?: number
  /** Accumulated travel while speed stayed above `runoutSpeed` (seeded into fresh `"pending"` on reopen). */
  readonly riseDx?: number
  readonly riseAbsDy?: number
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

export function advanceWheelGesture(previous: WheelGesture | null, sample: WheelSample): WheelStep {
  const dx = Number.isFinite(sample.dx) ? sample.dx : 0
  const dy = Number.isFinite(sample.dy) ? sample.dy : 0
  const shiftKey = sample.shiftKey === true
  const blockedByContent = sample.blockedByContent === true
  const dt = previous ? Math.max(0, sample.at - previous.lastAt) : defaultFrameDtMs
  const idleLimit = shiftKey ? shiftGestureIdleMs : previous?.phase === "switched" ? switchedGestureIdleMs : wheelGestureIdleMs
  const idleEnded = !previous || dt >= idleLimit
  const absDxSample = Math.abs(dx)
  const absDySample = Math.abs(dy)
  const sampleSpeed = absDxSample / Math.max(minSampleDtMs, dt)

  let current: WheelGesture = idleEnded
    ? { phase: "pending", startedAt: sample.at, lastAt: sample.at, switchedAt: null, totalDx: 0, totalAbsDy: 0 }
    : previous!

  // After a switch, swallow the previous swipe's decaying run-out until one of three signals shows a
  // new user intent: silence (`idleEnded`), clear accumulated opposite-direction travel (`>= reversalCommitPx`),
  // or same-direction speed (in px/ms) staying clearly above what the run-out would have now.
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
    // Zero-delta sentinel events (e.g. precision touchpad finger-up) advance `lastAt` without pulling `runoutSpeed` down.
    if (absDxSample === 0 && absDySample === 0) {
      return {
        navigate: 0,
        preventDefault: false,
        gesture: { ...current, lastAt: sample.at },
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
          runoutSpeed: sampleSpeed,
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
      const winDx = (current.winDx ?? 0) + absDxSample
      const winDy = (current.winDy ?? 0) + absDySample
      const winDt = (current.winDt ?? 0) + dt

      if (winDt < velocityWindowMs) {
        return {
          navigate: 0,
          preventDefault: true,
          gesture: {
            ...current,
            lastAt: sample.at,
            winDx,
            winDy,
            winDt,
            oppositeDx: 0,
            oppositeAbsDy: 0,
          },
        }
      }

      const speed = winDx / Math.max(minSampleDtMs, winDt)
      let runoutSpeed = current.runoutSpeed ?? speed
      const prevWin = current.prevWinSpeed ?? runoutSpeed
      const prevWinDx = current.prevWinDx ?? winDx
      let decaying = current.decaying === true
      let afterGap = current.afterGap === true
      let gapDx = current.gapDx ?? 0
      let aboveMs = current.aboveMs ?? 0
      let riseCount = current.riseCount ?? 0
      let prevRiseSpeed = current.prevRiseSpeed ?? 0
      let prevRiseDx = current.prevRiseDx ?? 0
      let riseDx = current.riseDx ?? 0
      let riseAbsDy = current.riseAbsDy ?? 0

      const clearlyHorizontalWindow = (shiftKey || winDx >= wheelHorizontalDominance * winDy) && winDt < gapCheckMs
      const isGapWindow = dt >= gapCheckMs

      if (isGapWindow) {
        // Quiet gap or stall gap: speed dropped across the gap; subsequent windows must be rising/sustained (not decaying).
        decaying = true
        afterGap = true
        gapDx = winDx
        runoutSpeed = Math.min(runoutSpeed, speed)
        aboveMs = 0
        riseCount = 0
        prevRiseSpeed = 0
        prevRiseDx = 0
        riseDx = 0
        riseAbsDy = 0
      } else if (!decaying) {
        // Right after switching, the same stroke may still be accelerating or crossing the ~25 ms lift-to-momentum handoff.
        // Enter decay only once two consecutive windows are both clearly slower than peak.
        const pairHigh = Math.max(prevWin, speed)
        if (pairHigh < runoutSpeed * decayEntryRatio) {
          decaying = true
          runoutSpeed = pairHigh
        } else {
          runoutSpeed = Math.max(runoutSpeed, speed)
        }
      } else if (clearlyHorizontalWindow && speed > runoutSpeed * aboveMarginMultiplier) {
        // Speed jumped noticeably above the recorded run-out speed. Compare against what the run-out
        // would have decayed to by now (`expectedNow`), and after a gap require the post-gap windows not to decay
        // (ignoring frame-interval jitter when horizontal distance is still growing).
        const expectedNow = runoutSpeed * Math.exp(-aboveMs / runoutDecayTauMs)
        const rateDropped = riseCount > 0 && speed < prevRiseSpeed * nonDecayingRatio && winDx <= prevRiseDx
        const postGapDecaying = afterGap && (rateDropped || winDx < gapDx * nonDecayingRatio)
        const slowCadenceDecaying = winDt > fastCadenceWinDtMs && (winDx < prevWinDx * aboveMarginMultiplier || rateDropped)
        if (postGapDecaying || slowCadenceDecaying) {
          // Post-gap tail is slowing/shrinking -> stalled or jittered decaying run-out, not a new swipe.
          runoutSpeed = Math.max(runoutSpeed, speed)
          afterGap = false
          gapDx = 0
          aboveMs = 0
          riseCount = 0
          prevRiseSpeed = 0
          prevRiseDx = 0
          riseDx = 0
          riseAbsDy = 0
        } else {
          aboveMs += winDt
          riseDx += winDx
          riseAbsDy += winDy
          if (speed > expectedNow * riseSpeedMultiplier) {
            riseCount += 1
            prevRiseSpeed = speed
            prevRiseDx = winDx
          } else {
            riseCount = 0
            prevRiseSpeed = speed
            prevRiseDx = winDx
          }
        }
      } else {
        // A run-out only gets slower, lowering only when two consecutive windows are slower and never faster
        // than `maxDecayRateTauMs` (ignores 25 ms handoff dips, single tiny ticks, and frame-interval jitter).
        const pairHigh = Math.max(prevWin, speed)
        const rateFloor = runoutSpeed * Math.exp(-winDt / maxDecayRateTauMs)
        runoutSpeed = Math.min(runoutSpeed, Math.max(rateFloor, pairHigh))
        afterGap = false
        gapDx = 0
        aboveMs = 0
        riseCount = 0
        prevRiseSpeed = 0
        prevRiseDx = 0
        riseDx = 0
        riseAbsDy = 0
      }

      if (riseCount >= riseConfirmWindows) {
        // Seed fresh `"pending"` with prior rising travel (excluding the current sample, which falls through below).
        current = {
          phase: "pending",
          startedAt: sample.at,
          lastAt: sample.at,
          switchedAt: null,
          totalDx: switchDir * Math.max(0, riseDx - absDxSample),
          totalAbsDy: Math.max(0, riseAbsDy - absDySample),
          runoutSpeed: speed,
        }
      } else {
        return {
          navigate: 0,
          preventDefault: true,
          gesture: {
            ...current,
            lastAt: sample.at,
            runoutSpeed,
            prevWinSpeed: speed,
            prevWinDx: winDx,
            decaying,
            afterGap,
            gapDx,
            aboveMs,
            winDx: 0,
            winDy: 0,
            winDt: 0,
            riseCount,
            prevRiseSpeed,
            prevRiseDx,
            riseDx,
            riseAbsDy,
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

  // Track smoothed speed in px/ms during the active swipe so `"switched"` starts with the true physical speed.
  let winDx = (current.winDx ?? 0) + absDxSample
  let winDt = (current.winDt ?? 0) + dt
  let runoutSpeed = current.runoutSpeed ?? sampleSpeed
  if (winDt >= velocityWindowMs) {
    runoutSpeed = Math.max(runoutSpeed, winDx / Math.max(minSampleDtMs, winDt))
    winDx = 0
    winDt = 0
  }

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
    const switchSpeed = winDt > 0 ? Math.max(runoutSpeed, winDx / Math.max(minSampleDtMs, winDt)) : runoutSpeed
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
        runoutSpeed: switchSpeed,
        prevWinSpeed: switchSpeed,
        prevWinDx: switchSpeed * velocityWindowMs,
        decaying: false,
        afterGap: false,
        gapDx: 0,
        aboveMs: 0,
        winDx: 0,
        winDy: 0,
        winDt: 0,
        riseCount: 0,
        prevRiseSpeed: 0,
        prevRiseDx: 0,
        riseDx: 0,
        riseAbsDy: 0,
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
      runoutSpeed,
      winDx,
      winDt,
    },
  }
}

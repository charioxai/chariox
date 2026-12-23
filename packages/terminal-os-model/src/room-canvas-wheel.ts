// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A wheel or trackpad gesture over the Room strip switches panes only on clear horizontal intent:
// accumulated horizontal distance past a pane-width threshold, clearly more horizontal than vertical,
// one switch per gesture with cooldown until the gesture ends, and never while scrolling inside
// horizontally scrollable content or an interactive terminal.

/** Milliseconds of silence after which a wheel/trackpad gesture has ended. */
export const wheelGestureIdleMs = 220
/** Minimum cooldown after a switch before a subsequent gesture may switch again. */
export const wheelSwitchCooldownMs = 350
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
  readonly totalDx: number
  readonly totalAbsDy: number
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
  const idleEnded = !previous || sample.at - previous.lastAt >= wheelGestureIdleMs
  const prevSwitchedAt = previous?.switchedAt ?? null
  const inSwitchCooldown = prevSwitchedAt !== null && sample.at - prevSwitchedAt < wheelSwitchCooldownMs

  // After a switch, ignore all remaining events in the same gesture (momentum tail) and keep a cooldown
  // against horizontal re-triggering until both the gesture ends and the cooldown window elapses.
  if (previous && previous.phase === "switched") {
    const horizontalEvent = Math.abs(dx) > Math.abs(dy)
    if (!idleEnded || (inSwitchCooldown && (horizontalEvent || shiftKey))) {
      return {
        navigate: 0,
        preventDefault: !blockedByContent && (shiftKey || horizontalEvent),
        gesture: { ...previous, lastAt: sample.at },
      }
    }
  }

  const current: WheelGesture = idleEnded
    ? { phase: "pending", startedAt: sample.at, lastAt: sample.at, switchedAt: inSwitchCooldown ? prevSwitchedAt : null, totalDx: 0, totalAbsDy: 0 }
    : previous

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
  const totalAbsDy = current.totalAbsDy + Math.abs(dy)
  const absDx = Math.abs(totalDx)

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
  const sampleHorizontal = shiftKey ? Math.abs(dx) > 0 : Math.abs(dx) >= wheelHorizontalDominance * Math.abs(dy) && Math.abs(dx) > 0
  const threshold = wheelSwitchThreshold(sample.paneWidth ?? wheelDefaultPaneWidthPx, shiftKey)

  if (clearlyHorizontal && absDx >= threshold && !inSwitchCooldown) {
    const direction: -1 | 1 = totalDx > 0 ? 1 : -1
    return {
      navigate: direction,
      preventDefault: true,
      gesture: {
        phase: "switched",
        startedAt: current.startedAt,
        lastAt: sample.at,
        switchedAt: sample.at,
        totalDx,
        totalAbsDy,
      },
    }
  }

  const nextPhase: WheelGesturePhase = clearlyHorizontal && absDx >= verticalLockPx ? "horizontal" : current.phase
  const preventDefault = shiftKey
    ? Math.abs(dx) > 0
    : (nextPhase === "horizontal" || sampleHorizontal) && Math.abs(dx) > Math.abs(dy)

  return {
    navigate: 0,
    preventDefault,
    gesture: {
      ...current,
      phase: nextPhase,
      lastAt: sample.at,
      totalDx,
      totalAbsDy,
    },
  }
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A wheel gesture over the Room canvas navigates once per gesture, not once
// per wheel event; the nested scroll check lets inner scrollers keep their input.

const idleMs = 120
const restartMs = 160
const restartDelta = 12
const restartAcceleration = 1.8

export type WheelAxis = "x" | "y"

export interface WheelSample {
  axis: WheelAxis
  direction: number
  at: number
  magnitude: number
}

export interface WheelGesture {
  axis: WheelAxis
  direction: number
  startedAt: number
  lastAt: number
  lastMagnitude: number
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

export function nestedScrollCanConsume<N extends ScrollNode>(
  target: N | null,
  boundary: N | null,
  axis: WheelAxis,
  direction: number,
  overflowFor: (node: N, axis: WheelAxis) => string,
): boolean {
  // The platform builds the whole chain from one node type.
  for (let node = target; node && node !== boundary; node = node.parentElement as N | null) {
    const overflow = overflowFor(node, axis)
    if (overflow !== "auto" && overflow !== "scroll" && overflow !== "overlay") continue
    const horizontal = axis === "x"
    const extent = horizontal ? node.scrollWidth - node.clientWidth : node.scrollHeight - node.clientHeight
    const position = horizontal ? node.scrollLeft : node.scrollTop
    if (extent > 1) return direction > 0 ? position < extent - 1 : position > 1
  }
  return false
}

export function advanceWheelGesture(gesture: WheelGesture | null, sample: WheelSample): { navigate: boolean; gesture: WheelGesture } {
  const navigate =
    !gesture ||
    sample.at - gesture.lastAt >= idleMs ||
    (sample.at - gesture.startedAt >= restartMs && sample.magnitude >= restartDelta && sample.magnitude >= gesture.lastMagnitude * restartAcceleration)

  return {
    navigate,
    gesture: navigate
      ? { axis: sample.axis, direction: sample.direction, startedAt: sample.at, lastAt: sample.at, lastMagnitude: sample.magnitude }
      : { ...gesture, lastAt: sample.at, lastMagnitude: sample.magnitude },
  }
}

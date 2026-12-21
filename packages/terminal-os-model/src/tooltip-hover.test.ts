// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import { createTooltipHover } from "./tooltip-hover.js"
import { sidebarSessionHoverDelay } from "./flyout.js"

function fixture() {
  const timers = new Map<number, { callback: () => void; delay: number }>()
  const shown: { isConnected: boolean }[] = []
  let next = 0
  const hover = createTooltipHover({
    show: target => shown.push(target), hide() {},
    setTimer(callback: () => void, delay: number) { timers.set(++next, { callback, delay }); return next },
    clearTimer(id: number | undefined) { timers.delete(id ?? -1) },
  })
  return { hover, timers, shown }
}

test("every tooltip waits the same full dwell delay as a sidebar session", () => {
  const { hover, timers, shown } = fixture()
  const target = { isConnected: true }
  hover.schedule(target, () => true)
  assert.equal(shown.length, 0)
  const timer = [...timers.values()][0]
  assert.equal(timer.delay, sidebarSessionHoverDelay(false))
  timer.callback()
  assert.deepEqual(shown, [target])
})

test("leaving, switching, or removing a target cannot show a stale tooltip", () => {
  const { hover, timers, shown } = fixture()
  const first = { isConnected: true }, second = { isConnected: true }
  hover.schedule(first, () => true)
  hover.cancel()
  assert.equal(timers.size, 0)
  hover.schedule(first, () => true)
  hover.schedule(second, () => true)
  assert.equal(timers.size, 1)
  assert.equal([...timers.values()][0]!.delay, 1000)
  second.isConnected = false
  ;[...timers.values()][0]!.callback()
  assert.deepEqual(shown, [])
  hover.schedule(first, () => false)
  ;[...timers.values()].at(-1)!.callback()
  assert.deepEqual(shown, [])
})

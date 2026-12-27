// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react"
import type { ComponentProps } from "react"
import { Clock } from "./calendar-clock.js"

const calendar = {
  app: { key: "calendar", kernel: "studio" }, openCalendar: () => {}, navigator: { requestKernel: async () => ({}) },
} as unknown as NonNullable<ComponentProps<typeof Clock>["calendar"]>

test.afterEach(cleanup)
// First: later tests find the month already loaded.
test("a press elsewhere while the month loads closes it, so it never opens after that", async () => {
  render(<Clock calendar={calendar} />)
  const clock = screen.getByRole("button", { name: /Calendar/ })
  fireEvent.click(clock)
  assert.ok(!screen.queryByRole("dialog"), "the month is still loading")
  assert.equal(clock.getAttribute("aria-expanded"), "true")
  fireEvent.pointerDown(document.body)
  fireEvent.click(document.body)
  assert.equal(clock.getAttribute("aria-expanded"), "false")
  await act(async () => { await import("./calendar-popover.js"); await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.ok(!screen.queryByRole("dialog"))
})
test("the month is loaded when the pointer reaches the clock, so the click opens it at once", async () => {
  render(<Clock calendar={calendar} />)
  const clock = screen.getByRole("button", { name: /Calendar/ })
  await act(async () => { fireEvent.pointerEnter(clock); await import("./calendar-popover.js"); await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.ok(!screen.queryByRole("dialog"), "reaching the clock opens nothing")
  fireEvent.click(clock)
  assert.ok(screen.getByRole("dialog"), "open in the same frame as the click")
  fireEvent.click(clock)
  assert.ok(!screen.queryByRole("dialog"))
})

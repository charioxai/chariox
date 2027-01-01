// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react"
import type { ComponentProps } from "react"
import type { AppNavigationRequest } from "./app-deep-links.js"
import { Clock, formatCompactClock, formatSystemBarClock } from "./calendar-clock.js"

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

test("Open Calendar sends a day navigation request for the chosen date", async () => {
  const opened: (AppNavigationRequest | undefined)[] = []
  const tracked = {
    ...calendar,
    openCalendar: (navigation?: AppNavigationRequest) => { opened.push(navigation) },
  }
  const today = new Date()
  const nextMonth = new Date(today.getFullYear(), today.getMonth() + 1, 1)
  render(<Clock calendar={tracked} />)
  const clock = screen.getByRole("button", { name: /Calendar/ })
  await act(async () => { fireEvent.pointerEnter(clock); await import("./calendar-popover.js"); await new Promise(resolve => setTimeout(resolve, 0)) })
  fireEvent.click(clock)
  const panel = screen.getByRole("dialog")
  fireEvent.click(screen.getByRole("button", { name: "Next month" }))
  fireEvent.click(within(panel).getByText("15"))
  fireEvent.click(screen.getByRole("button", { name: "Open Calendar" }))
  assert.equal(opened.length, 1)
  assert.equal(opened[0]?.route, "/calendar/day")
  const parsed = new Date(opened[0]!.params.startMs)
  assert.ok(!Number.isNaN(parsed.getTime()), "startMs must parse as a local date")
  assert.equal(parsed.getFullYear(), nextMonth.getFullYear())
  assert.equal(parsed.getMonth(), nextMonth.getMonth())
  assert.equal(parsed.getDate(), 15)

  fireEvent.click(clock)
  const panel2 = screen.getByRole("dialog")
  fireEvent.click(within(panel2).getByText("1"))
  fireEvent.click(screen.getByRole("button", { name: "Open Calendar" }))
  assert.equal(opened.length, 2)
  assert.notEqual(opened[1]?.nonce, opened[0]?.nonce)
  const parsed2 = new Date(opened[1]!.params.startMs)
  assert.equal(parsed2.getFullYear(), today.getFullYear())
  assert.equal(parsed2.getMonth(), today.getMonth())
  assert.equal(parsed2.getDate(), 1)
})

test("row 1447: desktop and phone clocks both follow the person's system locale (12h/24h and day/month order)", () => {
  const sample = new Date(2026, 11, 31, 17, 5)
  const us = formatSystemBarClock(sample, "en-US")
  assert.match(us.date, /Thu.*Dec.*31|Thu.*31.*Dec/)
  assert.match(us.time, /5:05\s*PM/i)
  assert.equal(us.isoTime, "17:05")
  const usCompact = formatCompactClock(sample, "en-US")
  assert.match(usCompact.time, /5:05\s*PM/i)
  assert.equal(usCompact.date, "12/31")

  const gb = formatSystemBarClock(sample, "en-GB")
  assert.match(gb.date, /Thu.*31.*Dec/)
  assert.equal(gb.time, "17:05")
  assert.equal(gb.isoTime, "17:05")
  const gbCompact = formatCompactClock(sample, "en-GB")
  assert.equal(gbCompact.time, "17:05")
  assert.equal(gbCompact.date, "31/12")

  const es = formatSystemBarClock(sample, "es-ES")
  assert.equal(es.date, "Thu, 31 Dec")
  assert.equal(es.time, "17:05")
  assert.doesNotMatch(es.date, /jue|dic/i)
  const esMorning = formatSystemBarClock(new Date(2026, 11, 31, 8, 5), "es-ES")
  assert.equal(esMorning.time, "08:05")
  const esCompact = formatCompactClock(sample, "es-ES")
  assert.equal(esCompact.time, "17:05")
  assert.equal(esCompact.date, "31/12")

  const br = formatSystemBarClock(sample, "pt-BR")
  assert.equal(br.date, "Thu, 31 Dec")
  assert.equal(br.time, "17:05")
  assert.equal(formatCompactClock(sample, "pt-BR").date, "31/12")

  const { container } = render(<Clock compact locale="es-ES" />)
  assert.match(container.textContent!, /^\d{2}:\d{2} \d{2}\/\d{2}$/)
})

test("row 1447: New entry in the clock popover opens Calendar with the chosen day pre-filled for creation", async () => {
  const opened: (AppNavigationRequest | undefined)[] = []
  const tracked = {
    ...calendar,
    openCalendar: (navigation?: AppNavigationRequest) => { opened.push(navigation) },
  }
  const today = new Date()
  const nextMonth = new Date(today.getFullYear(), today.getMonth() + 1, 1)
  render(<Clock calendar={tracked} locale="en-GB" />)
  const clock = screen.getByRole("button", { name: /Calendar/ })
  await act(async () => { fireEvent.pointerEnter(clock); await import("./calendar-popover.js"); await new Promise(resolve => setTimeout(resolve, 0)) })
  fireEvent.click(clock)
  const panel = screen.getByRole("dialog")
  fireEvent.click(screen.getByRole("button", { name: "Next month" }))
  fireEvent.click(within(panel).getByText("15"))
  fireEvent.click(screen.getByRole("button", { name: "New entry" }))
  assert.equal(opened.length, 1)
  assert.equal(opened[0]?.route, "/calendar/new")
  assert.equal(opened[0]?.params.create, "1")
  assert.equal(opened[0]?.oneTime, true)
  assert.equal(opened[0]?.persistRoute, "/calendar/day")
  assert.deepEqual(opened[0]?.persistParams, { startMs: opened[0]!.params.startMs })
  const parsed = new Date(opened[0]!.params.startMs)
  assert.equal(parsed.getFullYear(), nextMonth.getFullYear())
  assert.equal(parsed.getMonth(), nextMonth.getMonth())
  assert.equal(parsed.getDate(), 15)

  // Pressing New entry again for the exact same day produces a fresh one-time nonce so it opens again.
  fireEvent.click(clock)
  const panel2 = screen.getByRole("dialog")
  fireEvent.click(screen.getByRole("button", { name: "Next month" }))
  fireEvent.click(within(panel2).getByText("15"))
  fireEvent.click(screen.getByRole("button", { name: "New entry" }))
  assert.equal(opened.length, 2)
  assert.equal(opened[1]?.route, "/calendar/new")
  assert.equal(opened[1]?.params.startMs, opened[0]?.params.startMs)
  assert.equal(opened[1]?.oneTime, true)
  assert.notEqual(opened[1]?.nonce, opened[0]?.nonce)
})

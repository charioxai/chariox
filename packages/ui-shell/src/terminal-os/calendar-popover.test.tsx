// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react"
import { type ComponentProps } from "react"
import { CalendarPopover, firstDayOfWeekForLocale, weekdayHeadersForLocale } from "./calendar-popover.js"

const now = new Date(2028, 1, 29, 13)
const day = (date: number, hour = 0) => new Date(2028, 1, date, hour).getTime()
const entry = (title: string, date: number, hour: number) => ({
  id: title, title, startMs: day(date, hour), endMs: day(date, hour + 1),
})

function show(loadEvents: ComponentProps<typeof CalendarPopover>["loadEvents"]) {
  const actions: string[] = []
  render(<div className="terminal-os"><div className="shell">
    <button>Clock</button>
    <CalendarPopover now={now} loadEvents={loadEvents} onDismiss={() => actions.push("dismiss")} openCalendar={() => actions.push("open")} />
  </div></div>)
  return actions
}

test.afterEach(cleanup)
test("leap day, local and whole-date bounds, sorted agenda, next week and opening Calendar", async () => {
  const actions = show(async (start, end) => {
    assert.ok(start <= Math.min(day(1), Date.UTC(2028, 1, 1)))
    assert.ok(end >= Math.max(day(37), Date.UTC(2028, 1, 37)))
    return [
      entry("Tomorrow", 30, 9), entry("Later", 29, 17), entry("Earlier", 29, 9),
      entry("Last night", 28, 20), entry("Next month", 39, 12),
      { id: "date", title: "Day off", startMs: Date.UTC(2028, 1, 29), endMs: Date.UTC(2028, 2, 1), allDay: true },
    ]
  })
  const panel = screen.getByRole("dialog")
  await screen.findByText("Day off")
  assert.equal(panel.querySelector('[aria-current="date"]')?.textContent, "29")
  assert.match(panel.textContent!, /Day off.*Earlier.*Later.*Upcoming.*Tomorrow/)
  assert.doesNotMatch(panel.textContent!, /Last night|Next month/)
  fireEvent.click(screen.getByRole("button", { name: "Open Calendar" }))
  assert.deepEqual(actions, ["dismiss", "open"])
})

test("select a date, change month without stale results, return to today and dismiss", async () => {
  let finish!: (items: ReturnType<typeof entry>[]) => void
  const actions = show(async start => start <= day(1) ? [entry("Yesterday", 28, 14)] : new Promise(resolve => { finish = resolve }))
  await screen.findByText("No events")
  const panel = screen.getByRole("dialog")
  fireEvent.click(within(panel).getByText("28"))
  assert.ok(screen.getByText("Yesterday"))
  fireEvent.click(screen.getByRole("button", { name: "Next month" }))
  assert.ok(panel.textContent!.includes("March 2028"))
  assert.ok(!screen.queryByText("Yesterday"))
  fireEvent.click(screen.getByRole("button", { name: "Today" }))
  await act(async () => finish([entry("Stale", 29, 10)]))
  assert.ok(!screen.queryByText("Stale"))
  assert.equal(panel.querySelector('[aria-pressed="true"]')?.textContent, "29")
  fireEvent.keyDown(document, { key: "Escape" })
  assert.deepEqual(actions, ["dismiss"])
  assert.equal(document.activeElement?.textContent, "Clock")
})

test("a failed request can be retried and an outside press dismisses the flyout", async () => {
  let tries = 0
  const actions = show(async () => {
    if (!tries++) throw Error("offline")
    return [entry("Ready", 29, 11)]
  })
  fireEvent.click(await screen.findByText("Try again"))
  await screen.findByText("Ready")
  fireEvent.pointerDown(document.body)
  fireEvent.click(document.body)
  assert.deepEqual(actions, ["dismiss"])
})

test("the phone clock anchors the panel in its shell and tracks midnight until a day is chosen", async () => {
  const events = async () => [entry("Tomorrow", 30, 10)]
  const clock = (at: Date) => <div className="terminal-os">
    <header className="phone-status-bar">
      <button>Clock</button>
      <CalendarPopover now={at} loadEvents={events} onDismiss={() => {}} openCalendar={() => {}} />
    </header>
    <div className="shell" />
  </div>
  const view = render(clock(now))
  const panel = screen.getByRole("dialog")
  assert.ok(panel.parentElement?.matches(".shell"))
  await screen.findByText("Upcoming")
  view.rerender(clock(new Date(2028, 2, 1)))
  await screen.findByText("Tomorrow")
  assert.equal(panel.querySelector('[aria-current="date"]')?.textContent, "1")
  assert.equal(screen.queryByText("Upcoming"), null)
  fireEvent.click(screen.getByRole("button", { name: "Previous month" }))
  assert.ok(panel.textContent!.includes("February 2028"))
  await screen.findByText("No events")
})

test("Omarchy keyboard navigation moves across days, weeks, months, and back to today", async () => {
  show(async () => [])
  await screen.findByText("No events")
  const panel = screen.getByRole("dialog")
  const selected = () => panel.querySelector<HTMLButtonElement>('[aria-pressed="true"]')!

  selected().focus()
  assert.equal(selected().textContent, "29")
  assert.ok(panel.textContent!.includes("February 2028"))

  // Cross month boundary forward and back by day.
  fireEvent.keyDown(selected(), { key: "ArrowRight" })
  assert.ok(panel.textContent!.includes("March 2028"))
  assert.equal(selected().textContent, "1")
  assert.equal(document.activeElement, selected())

  fireEvent.keyDown(selected(), { key: "ArrowLeft" })
  assert.ok(panel.textContent!.includes("February 2028"))
  assert.equal(selected().textContent, "29")
  assert.equal(document.activeElement, selected())

  // Move by week up and down.
  fireEvent.keyDown(selected(), { key: "ArrowUp" })
  assert.equal(selected().textContent, "22")
  fireEvent.keyDown(selected(), { key: "ArrowDown" })
  assert.equal(selected().textContent, "29")

  // PageDown / PageUp keep day-of-month and clamp when target month is shorter.
  fireEvent.keyDown(selected(), { key: "PageDown" })
  assert.ok(panel.textContent!.includes("March 2028"))
  assert.equal(selected().textContent, "29")

  fireEvent.keyDown(selected(), { key: "ArrowRight" })
  fireEvent.keyDown(selected(), { key: "ArrowRight" })
  assert.equal(selected().textContent, "31")
  fireEvent.keyDown(selected(), { key: "PageUp" })
  assert.ok(panel.textContent!.includes("February 2028"))
  assert.equal(selected().textContent, "29")

  // Jump another month back, then Home returns to today.
  fireEvent.keyDown(selected(), { key: "PageUp" })
  assert.ok(panel.textContent!.includes("January 2028"))
  assert.equal(selected().textContent, "29")
  fireEvent.keyDown(selected(), { key: "Home" })
  assert.ok(panel.textContent!.includes("February 2028"))
  assert.equal(selected().textContent, "29")
  assert.equal(document.activeElement, selected())
})

test("Open Calendar passes the chosen day instead of today", async () => {
  const actions: string[] = []
  const opened: (Date | undefined)[] = []
  render(<div className="terminal-os"><div className="shell">
    <button>Clock</button>
    <CalendarPopover now={now} loadEvents={async () => []} onDismiss={() => actions.push("dismiss")} openCalendar={(picked?: Date) => { actions.push("open"); opened.push(picked) }} />
  </div></div>)
  await screen.findByText("No events")
  const panel = screen.getByRole("dialog")

  fireEvent.click(within(panel).getByText("28"))
  fireEvent.click(screen.getByRole("button", { name: "Open Calendar" }))
  assert.deepEqual(actions, ["dismiss", "open"])
  assert.equal(opened.length, 1)
  assert.ok(opened[0] instanceof Date)
  assert.equal(opened[0].getFullYear(), 2028)
  assert.equal(opened[0].getMonth(), 1)
  assert.equal(opened[0].getDate(), 28)

  fireEvent.click(screen.getByRole("button", { name: "Next month" }))
  fireEvent.click(within(panel).getByText("5"))
  fireEvent.click(screen.getByRole("button", { name: "Open Calendar" }))
  assert.equal(opened.length, 2)
  assert.ok(opened[1] instanceof Date)
  assert.equal(opened[1].getFullYear(), 2028)
  assert.equal(opened[1].getMonth(), 2)
  assert.equal(opened[1].getDate(), 5)
})

test("row 1447: month grid shows event dots on busy timed and multi-day all-day dates and clears stale dots on month change", async () => {
  let finishNext!: (items: ReturnType<typeof entry>[]) => void
  show(async start => {
    if (start <= day(1)) {
      return [
        entry("Standup", 14, 9),
        { id: "trip", title: "Offsite", startMs: Date.UTC(2028, 1, 20), endMs: Date.UTC(2028, 1, 22), allDay: true },
        entry("March kickoff", 32, 9),
      ]
    }
    return new Promise(resolve => { finishNext = resolve })
  })
  const panel = screen.getByRole("dialog")
  await screen.findByText("March kickoff")
  const cellButton = (dayNum: string) =>
    within(panel).getAllByRole("button").find(btn => btn.textContent === dayNum)!
  for (const busy of ["14", "20", "21"]) {
    const btn = cellButton(busy)
    assert.equal(btn.getAttribute("data-has-events"), "true", `Feb ${busy} must be marked as having events`)
    assert.ok(btn.querySelector(".calendar-day-dot"), `Feb ${busy} must render an event dot`)
  }
  for (const free of ["15", "22", "29"]) {
    const btn = cellButton(free)
    assert.equal(btn.getAttribute("data-has-events"), null, `Feb ${free} must not show an event dot`)
    assert.equal(btn.querySelector(".calendar-day-dot"), null)
  }
  fireEvent.click(screen.getByRole("button", { name: "Next month" }))
  assert.equal(panel.querySelectorAll(".calendar-day-dot").length, 0, "dots clear while the next month loads")
  await act(async () => finishNext([]))
})

test("row 1447: Omarchy-inspired top-bar calendar shows ISO week numbers and clicking an agenda event opens Calendar", async () => {
  const actions = show(async () => [entry("Design review", 29, 14)])
  const panel = screen.getByRole("dialog")
  const eventButton = await screen.findByRole("button", { name: /Design review/ })
  // February 2028 starts on Tuesday in ISO week 5 and ends on Tuesday Feb 29 in ISO week 9.
  const weeks = [...panel.querySelectorAll("[data-iso-week]")].map(el => el.getAttribute("data-iso-week"))
  assert.deepEqual(weeks, ["5", "6", "7", "8", "9"], "ISO week numbers render alongside every month row")
  fireEvent.click(eventButton)
  assert.deepEqual(actions, ["dismiss", "open"], "clicking an agenda event dismisses the popover and opens Calendar")
})

test("row 1447: clicking an event in the popover agenda opens Calendar on that chosen day", async () => {
  const actions: string[] = []
  const opened: Date[] = []
  render(<div className="terminal-os"><div className="shell">
    <button>Clock</button>
    <CalendarPopover now={now} loadEvents={async () => [entry("Dentist", 28, 10), entry("Leap sync", 29, 14)]} onDismiss={() => actions.push("dismiss")} openCalendar={picked => { actions.push("open"); opened.push(picked) }} />
  </div></div>)
  await screen.findByRole("button", { name: /Leap sync/ })
  const panel = screen.getByRole("dialog")

  fireEvent.click(within(panel).getByText("28"))
  const eventButton = await screen.findByRole("button", { name: /Dentist/ })
  fireEvent.click(eventButton)
  assert.deepEqual(actions, ["dismiss", "open"])
  assert.equal(opened.length, 1)
  assert.ok(opened[0] instanceof Date)
  assert.equal(opened[0].getFullYear(), 2028)
  assert.equal(opened[0].getMonth(), 1)
  assert.equal(opened[0].getDate(), 28)
})

test("row 1447: clicking an Upcoming agenda row opens Calendar on that event's civil day while Open Calendar stays on the selected date", async () => {
  const opened: Date[] = []
  render(<div className="terminal-os"><div className="shell">
    <button>Clock</button>
    <CalendarPopover
      now={now}
      loadEvents={async () => [
        entry("Today sync", 29, 14),
        entry("Tomorrow dentist", 30, 10),
        { id: "offsite", title: "Offsite", startMs: Date.UTC(2028, 2, 3), endMs: Date.UTC(2028, 2, 4), allDay: true },
      ]}
      onDismiss={() => {}}
      openCalendar={picked => { opened.push(picked) }}
    />
  </div></div>)
  await screen.findByText("Upcoming")

  fireEvent.click(await screen.findByRole("button", { name: /Tomorrow dentist/ }))
  fireEvent.click(await screen.findByRole("button", { name: /Offsite/ }))
  fireEvent.click(screen.getByRole("button", { name: "Open Calendar" }))

  assert.equal(opened.length, 3)
  assert.deepEqual(
    opened.map(d => [d.getFullYear(), d.getMonth(), d.getDate()]),
    [[2028, 2, 1], [2028, 2, 3], [2028, 1, 29]],
  )
})

test("row 1447: first weekday follows the person's region and week numbers never duplicate", async () => {
  assert.equal(firstDayOfWeekForLocale("en-US"), 0)
  assert.equal(firstDayOfWeekForLocale("en-GB"), 1)
  assert.equal(firstDayOfWeekForLocale("es-ES"), 1)
  assert.equal(firstDayOfWeekForLocale("de-DE"), 1)
  assert.equal(weekdayHeadersForLocale("en-US").labels[0]?.day, 0)
  assert.equal(weekdayHeadersForLocale("en-GB").labels[0]?.day, 1)

  const renderFor = async (locale: string) => {
    cleanup()
    render(<div className="terminal-os"><div className="shell">
      <button>Clock</button>
      <CalendarPopover now={now} locale={locale} loadEvents={async () => []} onDismiss={() => {}} openCalendar={() => {}} />
    </div></div>)
    await screen.findByText("No events")
    return screen.getByRole("dialog")
  }

  // en-US: Sunday-first -> Feb 1, 2028 (Tuesday) starts in gridColumn 4 (col 1 = W5, col 2 = Sun, col 3 = Mon, col 4 = Tue).
  const usPanel = await renderFor("en-US")
  const usHeaders = [...usPanel.querySelectorAll(".calendar-weekday")].map(el => el.textContent)
  assert.equal(usHeaders[0], "Sun")
  assert.equal(usHeaders[6], "Sat")
  const usFirst = within(usPanel).getAllByRole("button").find(btn => btn.textContent === "1")!
  assert.equal(usFirst.style.gridColumn, "4")
  const usWeeks = [...usPanel.querySelectorAll("[data-iso-week]")].map(el => el.getAttribute("data-iso-week"))
  assert.deepEqual(usWeeks, ["5", "6", "7", "8", "9"])

  // en-GB: Monday-first -> Feb 1, 2028 (Tuesday) starts in gridColumn 3 (col 1 = W5, col 2 = Mon, col 3 = Tue).
  const gbPanel = await renderFor("en-GB")
  const gbHeaders = [...gbPanel.querySelectorAll(".calendar-weekday")].map(el => el.textContent)
  assert.equal(gbHeaders[0], "Mon")
  assert.equal(gbHeaders[6], "Sun")
  const gbFirst = within(gbPanel).getAllByRole("button").find(btn => btn.textContent === "1")!
  assert.equal(gbFirst.style.gridColumn, "3")
  const gbWeeks = [...gbPanel.querySelectorAll("[data-iso-week]")].map(el => el.getAttribute("data-iso-week"))
  assert.deepEqual(gbWeeks, ["5", "6", "7", "8", "9"])
})

test("row 1447: wheel steps through months, pressing 't' or the month heading jumps to today, and New entry passes the chosen day", async () => {
  const actions: string[] = []
  const created: Date[] = []
  render(<div className="terminal-os"><div className="shell">
    <button>Clock</button>
    <CalendarPopover
      now={now}
      locale="en-GB"
      loadEvents={async () => []}
      onDismiss={() => actions.push("dismiss")}
      openCalendar={() => actions.push("open")}
      createEvent={picked => { actions.push("create"); created.push(picked) }}
    />
  </div></div>)
  await screen.findByText("No events")
  const panel = screen.getByRole("dialog")
  const grid = within(panel).getByRole("grid")

  // Today circle markup is present.
  const todayBtn = panel.querySelector<HTMLButtonElement>('[aria-current="date"]')!
  assert.ok(todayBtn.querySelector(".calendar-day-num"), "today wraps its digit in .calendar-day-num for the circle")

  // Mouse wheel down advances a month; immediate rapid burst in same direction stays on March; wheel up returns to February.
  fireEvent.wheel(grid, { deltaY: 120 })
  assert.ok(panel.textContent!.includes("March 2028"))
  fireEvent.wheel(grid, { deltaY: 120 })
  assert.ok(panel.textContent!.includes("March 2028"), "same-direction burst within cooldown steps once")
  fireEvent.wheel(grid, { deltaY: -120 })
  assert.ok(panel.textContent!.includes("February 2028"))

  // Clicking the month heading button jumps back to today from another month.
  fireEvent.click(screen.getByRole("button", { name: "Next month" }))
  assert.ok(panel.textContent!.includes("March 2028"))
  const headingBtn = panel.querySelector<HTMLButtonElement>(".calendar-heading-button")!
  fireEvent.click(headingBtn)
  assert.ok(panel.textContent!.includes("February 2028"))
  assert.equal(panel.querySelector('[aria-pressed="true"]')?.textContent, "29")

  // Pressing 't' even while focused on Next month (outside the grid) jumps back to today and focuses today's day button.
  const nextBtn = screen.getByRole("button", { name: "Next month" })
  fireEvent.click(nextBtn)
  assert.ok(panel.textContent!.includes("March 2028"))
  nextBtn.focus()
  fireEvent.keyDown(nextBtn, { key: "t" })
  assert.ok(panel.textContent!.includes("February 2028"))
  assert.equal(panel.querySelector('[aria-pressed="true"]')?.textContent, "29")
  assert.equal(document.activeElement, panel.querySelector('[aria-pressed="true"]'))

  // Choosing a day and clicking New entry dismisses and passes the chosen day to createEvent.
  fireEvent.click(within(panel).getByText("14"))
  fireEvent.click(screen.getByRole("button", { name: "New entry" }))
  assert.deepEqual(actions, ["dismiss", "create"])
  assert.equal(created.length, 1)
  assert.deepEqual([created[0]!.getFullYear(), created[0]!.getMonth(), created[0]!.getDate()], [2028, 1, 14])
})

test("row 1447: popover agenda times follow the same 12h/24h locale as the bar and place titles in a left-aligned column behind time", async () => {
  const renderAgenda = async (locale: string) => {
    cleanup()
    render(<div className="terminal-os"><div className="shell">
      <button>Clock</button>
      <CalendarPopover now={now} locale={locale} loadEvents={async () => [entry("Design review", 29, 16)]} onDismiss={() => {}} openCalendar={() => {}} />
    </div></div>)
    await screen.findByText("Design review")
    return screen.getByRole("dialog")
  }

  const esPanel = await renderAgenda("es-ES")
  const esRow = esPanel.querySelector<HTMLElement>(".calendar-agenda-row")!
  assert.equal(esRow.querySelector(".calendar-agenda-time")?.textContent, "16:00")
  assert.equal(esRow.querySelector(".calendar-agenda-title")?.textContent, "Design review")

  const usPanel = await renderAgenda("en-US")
  const usRow = usPanel.querySelector<HTMLElement>(".calendar-agenda-row")!
  assert.match(usRow.querySelector(".calendar-agenda-time")?.textContent ?? "", /4:00\s*PM/i)
  assert.equal(usRow.querySelector(".calendar-agenda-title")?.textContent, "Design review")
})

test("row 1447: English interface with Spain region keeps English month and weekday names while taking Monday-first week, DMY dates, and 24h times from region", async () => {
  const decNow = new Date(2026, 11, 31, 20, 4)
  const decDay = (d: number, hour = 0) => new Date(2026, 11, d, hour).getTime()
  render(<div className="terminal-os"><div className="shell">
    <button>Clock</button>
    <CalendarPopover
      now={decNow}
      locale="es-ES"
      loadEvents={async () => [{ id: "e1", title: "Design review", startMs: decDay(15, 16), endMs: decDay(15, 17) }]}
      onDismiss={() => {}}
      openCalendar={() => {}}
    />
  </div></div>)
  await screen.findByText("No events")
  const panel = screen.getByRole("dialog")

  assert.equal(panel.querySelector(".calendar-heading-button")?.textContent, "December 2026")
  const headers = [...panel.querySelectorAll(".calendar-weekday")].map(el => el.textContent)
  assert.deepEqual(headers, ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"])
  assert.deepEqual(
    weekdayHeadersForLocale("es-ES").labels.map(l => l.short),
    ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
  )

  fireEvent.click(within(panel).getByText("15"))
  await screen.findByText("Design review")
  assert.ok(panel.textContent!.includes("15 Dec"), `selected day heading should use English DMY order, got: ${panel.textContent}`)
  assert.equal(panel.querySelector(".calendar-agenda-time")?.textContent, "16:00")
  assert.doesNotMatch(panel.textContent!, /\b(diciembre|dic|lun|mar|mié|jue|vie|sáb|dom)\b/i)
})

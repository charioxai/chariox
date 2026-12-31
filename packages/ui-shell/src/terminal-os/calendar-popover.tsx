// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { NavRowButton } from "../design-system/NavRowButton.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from "react"
import { createPortal } from "react-dom"
import { clockTime, type Navigator } from "@chariox/terminal-domain"
import { useCalendarEvents } from "./data/use-calendar-events.js"
import type { MachineAppEntry } from "./machine-apps.js"
import { Icon } from "./icon.js"
import { loaderDelayMs } from "./programs/files/delayed-loading-mark.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import "./press-styles.js"

type CalendarEvent = {
  readonly id: string
  readonly title: string
  readonly startMs: number
  readonly endMs: number
  readonly allDay?: boolean
}

type Props = {
  readonly now: Date
  readonly loadEvents: (startMs: number, endMs: number) => Promise<readonly CalendarEvent[]>
  readonly openCalendar: (date: Date) => void
  readonly onDismiss: () => void
}

const midnight = (date: Date, offset = 0) => new Date(date.getFullYear(), date.getMonth(), date.getDate() + offset)
function shiftMonthClamped(date: Date, by: number) {
  const targetMonth = date.getMonth() + by
  const lastDay = new Date(date.getFullYear(), targetMonth + 1, 0).getDate()
  return new Date(date.getFullYear(), targetMonth, Math.min(date.getDate(), lastDay))
}
const wholeDate = (date: Date) => Date.UTC(date.getFullYear(), date.getMonth(), date.getDate())
const shortDateFormat = new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric" })
const monthYearFormat = new Intl.DateTimeFormat(undefined, { month: "long", year: "numeric" })
const fullDateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: "full" })
const shortDate = (date: Date) => shortDateFormat.format(date)
const WEEKDAYS = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"] as const

// All-day boundaries are UTC dates, while timed events follow local days, including across DST.
function localTime(ms: number, allDay?: boolean) {
  if (!allDay) return ms
  const date = new Date(ms)
  return new Date(date.getUTCFullYear(), date.getUTCMonth(), date.getUTCDate()).getTime()
}

function isoWeek(date: Date) {
  const utc = new Date(Date.UTC(date.getFullYear(), date.getMonth(), date.getDate()))
  const day = utc.getUTCDay() || 7
  utc.setUTCDate(utc.getUTCDate() + 4 - day)
  const yearStart = new Date(Date.UTC(utc.getUTCFullYear(), 0, 1))
  return Math.ceil((((utc.getTime() - yearStart.getTime()) / 86400000) + 1) / 7)
}

const Agenda = memo(function Agenda({ events, date, onOpen }: { events: readonly CalendarEvent[]; date: Date; onOpen: (targetDate: Date) => void }) {
  const { selected, upcoming, dayStart, tomorrow } = useMemo(() => {
    const dayStart = date.getTime()
    const tomorrow = midnight(date, 1).getTime()
    const until = midnight(date, 8).getTime()
    const sorted = events.map(event => ({
      ...event, start: localTime(event.startMs, event.allDay), end: localTime(event.endMs, event.allDay),
    })).filter(event => event.end > dayStart && event.start < until)
      .sort((a, b) => a.start - b.start || a.title.localeCompare(b.title))
    return {
      dayStart,
      tomorrow,
      selected: sorted.filter(event => event.start < tomorrow),
      upcoming: sorted.filter(event => event.start >= tomorrow).slice(0, 3),
    }
  }, [events, date])
  function row(event: typeof selected[number]) {
    const start = new Date(event.start)
    const time = event.allDay ? "All day" : clockTime(start)
    const targetDay = event.start >= tomorrow ? midnight(start) : date
    return <button key={event.id} type="button" className="nav-row nav-row-primary" style={{ justifyContent: "space-between", gap: "calc(var(--px) * 8)" }} onClick={() => onOpen(targetDay)}>
      <span>{event.start < dayStart ? "Ongoing" : event.start >= tomorrow ? shortDate(start) + " · " + time : time}</span>
      <span className="room-footer-value">{event.title}</span>
    </button>
  }
  return <>
    {selected.length ? selected.map(row) : <div className="agent-option-row"><span>No events</span></div>}
    {upcoming.length > 0 && <><strong className="agent-option-row">Upcoming</strong>{upcoming.map(row)}</>}
  </>
})

// Mount immediately after the clock button. The portal keeps the panel outside the status bar's clipped slots.
export const CalendarPopover = memo(function CalendarPopover({ now, loadEvents, openCalendar, onDismiss }: Props) {
  const compact = useCompact()
  const marker = useRef<HTMLTemplateElement>(null)
  const panel = useRef<HTMLElement>(null)
  const [anchor, setAnchor] = useState<HTMLElement | null>(null)
  useLayoutEffect(() => {
    setAnchor(marker.current?.previousElementSibling as HTMLElement | null)
  }, [])
  useChoiceMenu(anchor, panel, onDismiss)
  const [picked, setPicked] = useState<Date | null>(null)
  const nowYear = now.getFullYear(), nowMonth = now.getMonth(), nowDate = now.getDate()
  const today = useMemo(() => new Date(nowYear, nowMonth, nowDate), [nowYear, nowMonth, nowDate])
  const todayMs = today.getTime()
  const date = picked ?? today
  const year = date.getFullYear(), month = date.getMonth()
  const { startMs, endMs, monthTitle, monthCells, monthWeeks } = useMemo(() => {
    const first = new Date(year, month, 1)
    const days = new Date(year, month + 1, 0).getDate()
    const end = new Date(year, month + 1, 8)
    const firstColumn = (first.getDay() + 6) % 7 + 1
    const cells = Array.from({ length: days }, (_, i) => {
      const day = midnight(first, i)
      return { index: i, day, time: day.getTime(), nextTime: midnight(first, i + 1).getTime(), label: fullDateFormat.format(day), column: i === 0 ? firstColumn + 1 : undefined }
    })
    const weeks: { week: number; cells: typeof cells }[] = []
    for (const cell of cells) {
      const weekday = (cell.day.getDay() + 6) % 7
      if (!weeks.length || weekday === 0) weeks.push({ week: isoWeek(cell.day), cells: [cell] })
      else weeks[weeks.length - 1].cells.push(cell)
    }
    return {
      startMs: Math.min(first.getTime(), wholeDate(first)),
      endMs: Math.max(end.getTime(), wholeDate(end)),
      monthTitle: monthYearFormat.format(first),
      monthCells: cells,
      monthWeeks: weeks,
    }
  }, [year, month])
  const [retry, setRetry] = useState(0)
  const [result, setResult] = useState<{ start: number; events: readonly CalendarEvent[] | null }>()
  const [lateLoad, setLateLoad] = useState(false)
  const loadingEvents = result?.start !== startMs
  useEffect(() => {
    if (!loadingEvents) { setLateLoad(false); return }
    const timer = setTimeout(() => setLateLoad(true), loaderDelayMs)
    return () => clearTimeout(timer)
  }, [loadingEvents, startMs])
  useEffect(() => {
    let active = true
    setResult(undefined)
    loadEvents(startMs, endMs).then(
      events => { if (active) setResult({ start: startMs, events }) },
      () => { if (active) setResult({ start: startMs, events: null }) },
    )
    return () => { active = false }
  }, [startMs, endMs, loadEvents, retry])
  const eventDays = useMemo(() => {
    const daysWithEvents = new Set<number>()
    if (result?.start !== startMs || !result.events?.length) return daysWithEvents
    for (const event of result.events) {
      const start = localTime(event.startMs, event.allDay)
      const end = localTime(event.endMs, event.allDay)
      for (const cell of monthCells) {
        if (end > cell.time && start < cell.nextTime) daysWithEvents.add(cell.time)
      }
    }
    return daysWithEvents
  }, [result, startMs, monthCells])

  const host = anchor?.closest(".shell") ?? anchor?.closest(".terminal-os")?.querySelector(".shell") ?? anchor?.parentElement
  useFastTouchTap(panel, compact && Boolean(host), "button:not(:disabled)", ".session-flyout-panel")
  const gridRef = useRef<HTMLDivElement>(null)
  const focusSelectedDay = useRef(false)
  const selectedTime = date.getTime()
  useLayoutEffect(() => {
    if (!focusSelectedDay.current) return
    focusSelectedDay.current = false
    gridRef.current?.querySelector<HTMLButtonElement>('[aria-pressed="true"]')?.focus()
  }, [selectedTime])
  const onGridKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    let next: Date | null | undefined
    switch (event.key) {
      case "ArrowLeft": next = midnight(date, -1); break
      case "ArrowRight": next = midnight(date, 1); break
      case "ArrowUp": next = midnight(date, -7); break
      case "ArrowDown": next = midnight(date, 7); break
      case "PageUp": next = shiftMonthClamped(date, -1); break
      case "PageDown": next = shiftMonthClamped(date, 1); break
      case "Home": next = null; break
      default: return
    }
    event.preventDefault()
    focusSelectedDay.current = true
    setPicked(next)
  }
  const changeMonth = (by: number) => setPicked(new Date(year, month + by, 1))
  const isToday = selectedTime === todayMs
  return <>
    <template ref={marker} />
    {host && createPortal(
      <section ref={panel} role="dialog" aria-label="Calendar" className="session-flyout-panel room-window-settings-menu"
        style={{ width: "min(var(--workflow-settings-width), 100%)" }} onPointerDown={event => event.stopPropagation()}>
        <header className="nav-row-primary">
          <strong aria-live="polite">{monthTitle}</strong>
          <div className="inner-panel-head-actions">
            <ToolbarButton className="bar-button" label="Previous month" onClick={() => changeMonth(-1)}>
              <span style={{ display: "flex", rotate: "180deg" }}><Icon name="chevron" /></span>
            </ToolbarButton>
            <ToolbarButton className="bar-button" label="Next month" onClick={() => changeMonth(1)}><Icon name="chevron" /></ToolbarButton>
            <ToolbarButton className="bar-button" label="Close calendar" onClick={onDismiss}><Icon name="close" /></ToolbarButton>
          </div>
        </header>
        <div ref={gridRef} role="grid" onKeyDown={onGridKeyDown} style={{ display: "grid", gridTemplateColumns: "auto repeat(7, minmax(0, 1fr))", textAlign: "center" }}>
          <small aria-hidden="true" />
          {WEEKDAYS.map(day => <small key={day}>{day}</small>)}
          {monthWeeks.flatMap(row => [
            <small key={`w-${row.week}-${row.cells[0].index}`} data-iso-week={String(row.week)} aria-hidden="true"
              style={{ gridColumn: 1, alignSelf: "center", paddingInlineEnd: "calc(var(--px) * 4)", color: "var(--muted)", fontVariantNumeric: "tabular-nums" }}>
              W{row.week}
            </small>,
            ...row.cells.map(cell => {
              const selected = date.getDate() === cell.index + 1
              const current = cell.time === todayMs
              const hasEvents = eventDays.has(cell.time)
              return <button type="button" key={cell.index} aria-current={current ? "date" : undefined} aria-pressed={selected}
                data-has-events={hasEvents ? "true" : undefined}
                aria-label={cell.label}
                className={selected ? "nav-row nav-row-primary active" : "nav-row nav-row-primary"}
                style={{ flexDirection: "column", justifyContent: "center", alignItems: "center", gap: "calc(var(--px) * 2)", gridColumn: cell.column }}
                onClick={() => setPicked(cell.day)}>
                {current ? <strong>{cell.index + 1}</strong> : cell.index + 1}
                {hasEvents && <span className="calendar-day-dot" aria-hidden="true" style={{ width: "calc(var(--px) * 4)", height: "calc(var(--px) * 4)", borderRadius: "50%", background: selected ? "currentColor" : "var(--accent)" }} />}
              </button>
            }),
          ])}
        </div>
        <div className="room-settings-section" aria-live="polite">
          <div className="nav-row-primary">
            <strong>{isToday ? "Today" : shortDate(date)}</strong>
            {!isToday && <div className="inner-panel-head-actions">
              <NavRowButton className="nav-row-compact" onClick={() => setPicked(null)}>Today</NavRowButton>
            </div>}
          </div>
          {loadingEvents ? (lateLoad ? <div className="agent-option-row">Loading events…</div> : null)
            : result.events ? <Agenda events={result.events} date={date} onOpen={targetDay => { onDismiss(); openCalendar(targetDay) }} />
            : <div className="nav-row-primary">Events unavailable
              <NavRowButton className="nav-row-compact" onClick={() => setRetry(value => value + 1)}>Try again</NavRowButton>
            </div>}
        </div>
        <NavRowButton className="nav-row-primary" onClick={() => { onDismiss(); openCalendar(date) }}>
          <Icon name="popout" />Open Calendar
        </NavRowButton>
      </section>, host)}
  </>
})

export const ConnectedCalendarPopover = memo(function ConnectedCalendarPopover({ navigator, app, now, openCalendar, onDismiss }: {
  readonly navigator: Navigator
  readonly app: MachineAppEntry
  readonly now: Date
  readonly openCalendar: (date: Date) => void
  readonly onDismiss: () => void
}) {
  const loadEvents = useCalendarEvents(navigator, app)
  return <CalendarPopover now={now} loadEvents={loadEvents} openCalendar={openCalendar} onDismiss={onDismiss} />
})

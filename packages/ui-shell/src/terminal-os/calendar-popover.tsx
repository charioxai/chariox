// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { NavRowButton } from "../design-system/NavRowButton.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { clockTime } from "@chariox/terminal-domain"
import { Icon } from "./icon.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"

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
  readonly openCalendar: () => void
  readonly onDismiss: () => void
}

const midnight = (date: Date, offset = 0) => new Date(date.getFullYear(), date.getMonth(), date.getDate() + offset)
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

const Agenda = memo(function Agenda({ events, date }: { events: readonly CalendarEvent[]; date: Date }) {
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
    return <div key={event.id} className="agent-option-row">
      <span>{event.start < dayStart ? "Ongoing" : event.start >= tomorrow ? shortDate(start) + " · " + time : time}</span>
      <div className="room-footer-value">{event.title}</div>
    </div>
  }
  return <>
    {selected.length ? selected.map(row) : <div className="agent-option-row"><span>No events</span></div>}
    {upcoming.length > 0 && <><strong className="agent-option-row">Upcoming</strong>{upcoming.map(row)}</>}
  </>
})

const MAX_CACHED_MONTHS = 12
const monthEventsCache = new WeakMap<Props["loadEvents"], Map<string, readonly CalendarEvent[]>>()

function monthCacheKey(startMs: number, endMs: number) {
  return `${startMs}:${endMs}`
}

function readCachedMonth(loadEvents: Props["loadEvents"], startMs: number, endMs: number): readonly CalendarEvent[] | undefined {
  return monthEventsCache.get(loadEvents)?.get(monthCacheKey(startMs, endMs))
}

function writeCachedMonth(loadEvents: Props["loadEvents"], startMs: number, endMs: number, events: readonly CalendarEvent[]) {
  let byMonth = monthEventsCache.get(loadEvents)
  if (!byMonth) {
    byMonth = new Map()
    monthEventsCache.set(loadEvents, byMonth)
  }
  const key = monthCacheKey(startMs, endMs)
  if (byMonth.has(key)) byMonth.delete(key)
  else if (byMonth.size >= MAX_CACHED_MONTHS) {
    const oldest = byMonth.keys().next().value
    if (oldest !== undefined) byMonth.delete(oldest)
  }
  byMonth.set(key, events)
}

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
  const { startMs, endMs, monthTitle, monthCells } = useMemo(() => {
    const first = new Date(year, month, 1)
    const days = new Date(year, month + 1, 0).getDate()
    const end = new Date(year, month + 1, 8)
    const firstColumn = (first.getDay() + 6) % 7 + 1
    return {
      startMs: Math.min(first.getTime(), wholeDate(first)),
      endMs: Math.max(end.getTime(), wholeDate(end)),
      monthTitle: monthYearFormat.format(first),
      monthCells: Array.from({ length: days }, (_, i) => {
        const day = midnight(first, i)
        return { index: i, day, time: day.getTime(), label: fullDateFormat.format(day), column: i === 0 ? firstColumn : undefined }
      }),
    }
  }, [year, month])
  const [retry, setRetry] = useState(0)
  const [result, setResult] = useState<{ start: number; events: readonly CalendarEvent[] | null } | undefined>(() => {
    const remembered = readCachedMonth(loadEvents, startMs, endMs)
    return remembered ? { start: startMs, events: remembered } : undefined
  })
  useEffect(() => {
    let active = true
    const remembered = readCachedMonth(loadEvents, startMs, endMs)
    setResult(remembered ? { start: startMs, events: remembered } : undefined)
    loadEvents(startMs, endMs).then(
      events => {
        if (!active) return
        writeCachedMonth(loadEvents, startMs, endMs, events)
        setResult({ start: startMs, events })
      },
      () => {
        if (active && !remembered) setResult({ start: startMs, events: null })
      },
    )
    return () => { active = false }
  }, [startMs, endMs, loadEvents, retry])

  const host = anchor?.closest(".shell") ?? anchor?.closest(".terminal-os")?.querySelector(".shell") ?? anchor?.parentElement
  useFastTouchTap(panel, compact && Boolean(host), "button:not(:disabled)", ".session-flyout-panel")
  const changeMonth = (by: number) => setPicked(new Date(year, month + by, 1))
  const isToday = date.getTime() === todayMs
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
        <div style={{ display: "grid", gridTemplateColumns: "repeat(7, minmax(0, 1fr))", textAlign: "center" }}>
          {WEEKDAYS.map(day => <small key={day}>{day}</small>)}
          {monthCells.map(cell => {
            const selected = date.getDate() === cell.index + 1
            const current = cell.time === todayMs
            return <button type="button" key={cell.index} aria-current={current ? "date" : undefined} aria-pressed={selected}
              aria-label={cell.label}
              className={selected ? "nav-row nav-row-primary active" : "nav-row nav-row-primary"}
              style={{ justifyContent: "center", gridColumn: cell.column }}
              onClick={() => setPicked(cell.day)}>{current ? <strong>{cell.index + 1}</strong> : cell.index + 1}</button>
          })}
        </div>
        <div className="room-settings-section" aria-live="polite">
          <div className="nav-row-primary">
            <strong>{isToday ? "Today" : shortDate(date)}</strong>
            {!isToday && <div className="inner-panel-head-actions">
              <NavRowButton className="nav-row-compact" onClick={() => setPicked(null)}>Today</NavRowButton>
            </div>}
          </div>
          {result?.start !== startMs ? <div className="agent-option-row">Loading events…</div>
            : result.events ? <Agenda events={result.events} date={date} />
            : <div className="nav-row-primary">Events unavailable
              <NavRowButton className="nav-row-compact" onClick={() => setRetry(value => value + 1)}>Try again</NavRowButton>
            </div>}
        </div>
        <NavRowButton className="nav-row-primary" onClick={() => { onDismiss(); openCalendar() }}>
          <Icon name="popout" />Open Calendar
        </NavRowButton>
      </section>, host)}
  </>
})

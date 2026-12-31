// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { NavRowButton } from "../design-system/NavRowButton.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from "react"
import { createPortal } from "react-dom"
import type { Navigator } from "@chariox/terminal-domain"
import { interfaceLocaleForRegion, is24HourLocale } from "./calendar-clock.js"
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
  readonly locale?: string
  readonly loadEvents: (startMs: number, endMs: number) => Promise<readonly CalendarEvent[]>
  readonly openCalendar: (date: Date) => void
  readonly createEvent?: (date: Date) => void
  readonly onDismiss: () => void
}

const midnight = (date: Date, offset = 0) => new Date(date.getFullYear(), date.getMonth(), date.getDate() + offset)
function shiftMonthClamped(date: Date, by: number) {
  const targetMonth = date.getMonth() + by
  const lastDay = new Date(date.getFullYear(), targetMonth + 1, 0).getDate()
  return new Date(date.getFullYear(), targetMonth, Math.min(date.getDate(), lastDay))
}
const wholeDate = (date: Date) => Date.UTC(date.getFullYear(), date.getMonth(), date.getDate())

type LocaleWithWeekInfo = Intl.Locale & {
  getWeekInfo?: () => { readonly firstDay?: number }
  readonly weekInfo?: { readonly firstDay?: number }
}

// Fallback regions when neither Intl.Locale.prototype.getWeekInfo nor .weekInfo is available.
const SUNDAY_FIRST_REGIONS = new Set([
  "AG", "AS", "BR", "BS", "BT", "BW", "BZ", "CA", "CN", "CO", "DM", "DO", "ET", "GT", "GU",
  "HK", "HN", "ID", "IL", "IN", "JM", "JP", "KE", "KH", "KR", "LA", "MH", "MM", "MO", "MT",
  "MX", "MZ", "NI", "NP", "PA", "PE", "PH", "PK", "PR", "PT", "PY", "SA", "SG", "SV", "TH",
  "TT", "TW", "UM", "US", "VE", "VI", "WS", "YE", "ZA", "ZW",
])
const SATURDAY_FIRST_REGIONS = new Set([
  "AE", "AF", "BH", "DJ", "DZ", "EG", "IQ", "IR", "JO", "KW", "LY", "MA", "OM", "QA", "SD", "SY",
])

/** Returns the region's first day of the week as a JS Date.getDay() index (0 = Sunday .. 6 = Saturday). */
export function firstDayOfWeekForLocale(locale?: string): number {
  try {
    const tag = locale ?? Intl.DateTimeFormat().resolvedOptions().locale
    const parsed = new Intl.Locale(tag) as LocaleWithWeekInfo
    const info = typeof parsed.getWeekInfo === "function" ? parsed.getWeekInfo() : parsed.weekInfo
    if (info && typeof info.firstDay === "number" && info.firstDay >= 1 && info.firstDay <= 7) {
      return info.firstDay % 7
    }
    const region = parsed.maximize().region?.toUpperCase()
    if (region && SUNDAY_FIRST_REGIONS.has(region)) return 0
    if (region && SATURDAY_FIRST_REGIONS.has(region)) return 6
  } catch {
    // Fall back to Monday (ISO 8601).
  }
  return 1
}

/** Short weekday column headers in the interface language, ordered from the region's first day of the week. */
export function weekdayHeadersForLocale(locale?: string): {
  readonly firstDay: number
  readonly labels: readonly { readonly day: number; readonly short: string }[]
} {
  const firstDay = firstDayOfWeekForLocale(locale)
  const fmt = new Intl.DateTimeFormat(interfaceLocaleForRegion(locale), { weekday: "short" })
  // 2026-01-04 is a Sunday (getDay() === 0).
  const labels = Array.from({ length: 7 }, (_, offset) => {
    const day = (firstDay + offset) % 7
    const short = fmt.format(new Date(2026, 0, 4 + day)).replace(/\.$/, "")
    return { day, short }
  })
  return { firstDay, labels }
}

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

const Agenda = memo(function Agenda({ events, date, shortDate, formatTime, onOpen }: {
  events: readonly CalendarEvent[]
  date: Date
  shortDate: (date: Date) => string
  formatTime: (date: Date) => string
  onOpen: (targetDate: Date) => void
}) {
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
    const time = event.allDay ? "All day" : formatTime(start)
    const targetDay = event.start >= tomorrow ? midnight(start) : date
    return <button key={event.id} type="button" className="nav-row nav-row-primary calendar-agenda-row" onClick={() => onOpen(targetDay)}>
      <span className="calendar-agenda-time">{event.start < dayStart ? "Ongoing" : event.start >= tomorrow ? shortDate(start) + " · " + time : time}</span>
      <span className="calendar-agenda-title" title={event.title}>{event.title}</span>
    </button>
  }
  return <>
    {selected.length ? selected.map(row) : <div className="agent-option-row"><span>No events</span></div>}
    {upcoming.length > 0 && <><strong className="agent-option-row">Upcoming</strong>{upcoming.map(row)}</>}
  </>
})

const WHEEL_COOLDOWN_MS = 180
const WHEEL_MIN_DELTA = 4

// Mount immediately after the clock button. The portal keeps the panel outside the status bar's clipped slots.
export const CalendarPopover = memo(function CalendarPopover({ now, locale, loadEvents, openCalendar, createEvent, onDismiss }: Props) {
  const compact = useCompact()
  const marker = useRef<HTMLTemplateElement>(null)
  const panel = useRef<HTMLElement>(null)
  const monthAreaRef = useRef<HTMLDivElement>(null)
  const gridRef = useRef<HTMLDivElement>(null)
  const focusSelectedDay = useRef(false)
  const [anchor, setAnchor] = useState<HTMLElement | null>(null)
  useLayoutEffect(() => {
    setAnchor(marker.current?.previousElementSibling as HTMLElement | null)
  }, [])
  const [picked, setPicked] = useState<Date | null>(null)
  const [focusTick, setFocusTick] = useState(0)
  const goToToday = useCallback((focus = false) => {
    if (focus) {
      focusSelectedDay.current = true
      setFocusTick(value => value + 1)
    }
    setPicked(null)
  }, [])
  // Handle "t" before useChoiceMenu's capture-phase typeahead so pressing "t" anywhere in the calendar jumps to today.
  useEffect(() => {
    if (!anchor) return
    const doc = anchor.ownerDocument
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.ctrlKey || event.metaKey || event.altKey) return
      if (event.key !== "t" && event.key !== "T") return
      const target = event.target as Element | null
      if (!target || !panel.current?.contains(target)) return
      if (target.matches("input, textarea, select, [contenteditable]")) return
      event.preventDefault()
      event.stopPropagation()
      goToToday(true)
    }
    doc.addEventListener("keydown", onKeyDown, true)
    return () => doc.removeEventListener("keydown", onKeyDown, true)
  }, [anchor, goToToday])
  useChoiceMenu(anchor, panel, onDismiss)
  const nowYear = now.getFullYear(), nowMonth = now.getMonth(), nowDate = now.getDate()
  const today = useMemo(() => new Date(nowYear, nowMonth, nowDate), [nowYear, nowMonth, nowDate])
  const todayMs = today.getTime()
  const date = picked ?? today
  const year = date.getFullYear(), month = date.getMonth()
  const { shortDate, formatTime, monthYearFormat, fullDateFormat, firstDay, weekdays } = useMemo(() => {
    const displayLocale = interfaceLocaleForRegion(locale)
    const shortFmt = new Intl.DateTimeFormat(displayLocale, { month: "short", day: "numeric" })
    const timeFmt = new Intl.DateTimeFormat(displayLocale, { hour: is24HourLocale(locale) ? "2-digit" : "numeric", minute: "2-digit" })
    const monthYearFormat = new Intl.DateTimeFormat(displayLocale, { month: "long", year: "numeric" })
    const fullDateFormat = new Intl.DateTimeFormat(displayLocale, { dateStyle: "full" })
    const { firstDay, labels } = weekdayHeadersForLocale(locale)
    return {
      shortDate: (value: Date) => shortFmt.format(value),
      formatTime: (value: Date) => timeFmt.format(value),
      monthYearFormat,
      fullDateFormat,
      firstDay,
      weekdays: labels,
    }
  }, [locale])
  const { startMs, endMs, monthTitle, monthCells, monthWeeks } = useMemo(() => {
    const first = new Date(year, month, 1)
    const days = new Date(year, month + 1, 0).getDate()
    const end = new Date(year, month + 1, 8)
    const firstOffset = (first.getDay() - firstDay + 7) % 7
    const cells = Array.from({ length: days }, (_, i) => {
      const day = midnight(first, i)
      return { index: i, day, time: day.getTime(), nextTime: midnight(first, i + 1).getTime(), label: fullDateFormat.format(day), column: i === 0 ? firstOffset + 2 : undefined }
    })
    const weeks: { week: number; cells: typeof cells }[] = []
    for (const cell of cells) {
      const weekdayOffset = (cell.day.getDay() - firstDay + 7) % 7
      if (!weeks.length || weekdayOffset === 0) {
        // Use the last slot of this 7-day calendar row so the ISO week matches the row's Thursday regardless of firstDay.
        const rowEnd = midnight(cell.day, 6 - weekdayOffset)
        weeks.push({ week: isoWeek(rowEnd), cells: [cell] })
      } else {
        weeks[weeks.length - 1].cells.push(cell)
      }
    }
    return {
      startMs: Math.min(first.getTime(), wholeDate(first)),
      endMs: Math.max(end.getTime(), wholeDate(end)),
      monthTitle: monthYearFormat.format(first),
      monthCells: cells,
      monthWeeks: weeks,
    }
  }, [year, month, firstDay, fullDateFormat, monthYearFormat])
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
  const selectedTime = date.getTime()
  useLayoutEffect(() => {
    if (!focusSelectedDay.current) return
    focusSelectedDay.current = false
    gridRef.current?.querySelector<HTMLButtonElement>('[aria-pressed="true"]')?.focus()
  }, [selectedTime, focusTick])
  const changeMonth = useCallback((by: number) => {
    setPicked(current => {
      const base = current ?? today
      return new Date(base.getFullYear(), base.getMonth() + by, 1)
    })
  }, [today])
  const wheelState = useRef<{ at: number; dir: number }>({ at: 0, dir: 0 })
  useEffect(() => {
    const area = monthAreaRef.current
    if (!area) return
    const onWheel = (event: WheelEvent) => {
      if (event.ctrlKey) return
      const delta = Math.abs(event.deltaY) >= Math.abs(event.deltaX) ? event.deltaY : event.deltaX
      if (Math.abs(delta) < WHEEL_MIN_DELTA) return
      event.preventDefault()
      const dir = delta > 0 ? 1 : -1
      const stamp = Date.now()
      if (dir === wheelState.current.dir && stamp - wheelState.current.at < WHEEL_COOLDOWN_MS) return
      wheelState.current = { at: stamp, dir }
      changeMonth(dir)
    }
    area.addEventListener("wheel", onWheel, { passive: false })
    return () => area.removeEventListener("wheel", onWheel)
  }, [host, changeMonth])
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
      case "t":
      case "T":
        if (event.ctrlKey || event.metaKey || event.altKey) return
        event.preventDefault()
        goToToday(true)
        return
      default: return
    }
    event.preventDefault()
    focusSelectedDay.current = true
    setPicked(next)
  }
  const isToday = selectedTime === todayMs
  return <>
    <template ref={marker} />
    {host && createPortal(
      <section ref={panel} role="dialog" aria-label="Calendar" className="session-flyout-panel room-window-settings-menu calendar-popover"
        style={{ width: "min(var(--workflow-settings-width), 100%)" }} onPointerDown={event => event.stopPropagation()}>
        <div ref={monthAreaRef} className="calendar-month-area">
          <header className="nav-row-primary calendar-popover-header">
            <button type="button" className="calendar-heading-button" aria-live="polite" title="Go to today" aria-label={`${monthTitle}, Go to today`} onClick={() => goToToday(false)}>
              <strong>{monthTitle}</strong>
            </button>
            <div className="inner-panel-head-actions">
              <ToolbarButton className="bar-button" label="Previous month" onClick={() => changeMonth(-1)}>
                <span style={{ display: "flex", rotate: "180deg" }}><Icon name="chevron" /></span>
              </ToolbarButton>
              <ToolbarButton className="bar-button" label="Next month" onClick={() => changeMonth(1)}><Icon name="chevron" /></ToolbarButton>
              <ToolbarButton className="bar-button" label="Close calendar" onClick={onDismiss}><Icon name="close" /></ToolbarButton>
            </div>
          </header>
          <div ref={gridRef} role="grid" className="calendar-grid" onKeyDown={onGridKeyDown}>
            <small aria-hidden="true" />
            {weekdays.map(day => <small key={day.day} className="calendar-weekday">{day.short}</small>)}
            {monthWeeks.flatMap(row => [
              <small key={`w-${row.week}-${row.cells[0].index}`} className="calendar-week-num" data-iso-week={String(row.week)} aria-hidden="true">
                W{row.week}
              </small>,
              ...row.cells.map(cell => {
                const selected = date.getDate() === cell.index + 1
                const current = cell.time === todayMs
                const hasEvents = eventDays.has(cell.time)
                return <button type="button" key={cell.index} aria-current={current ? "date" : undefined} aria-pressed={selected}
                  data-has-events={hasEvents ? "true" : undefined}
                  aria-label={cell.label}
                  className={selected ? "calendar-day-cell active" : "calendar-day-cell"}
                  style={cell.column ? { gridColumn: cell.column } : undefined}
                  onClick={() => setPicked(cell.day)}>
                  {current ? <strong className="calendar-day-num">{cell.index + 1}</strong> : <span className="calendar-day-num">{cell.index + 1}</span>}
                  {hasEvents && <span className="calendar-day-dot" aria-hidden="true" />}
                </button>
              }),
            ])}
          </div>
        </div>
        <div className="room-settings-section" aria-live="polite">
          <div className="nav-row-primary">
            <strong>{isToday ? "Today" : shortDate(date)}</strong>
            {!isToday && <div className="inner-panel-head-actions">
              <NavRowButton className="nav-row-compact" onClick={() => goToToday(false)}>Today</NavRowButton>
            </div>}
          </div>
          {loadingEvents ? (lateLoad ? <div className="agent-option-row">Loading events…</div> : null)
            : result.events ? <Agenda events={result.events} date={date} shortDate={shortDate} formatTime={formatTime} onOpen={targetDay => { onDismiss(); openCalendar(targetDay) }} />
            : <div className="nav-row-primary">Events unavailable
              <NavRowButton className="nav-row-compact" onClick={() => setRetry(value => value + 1)}>Try again</NavRowButton>
            </div>}
        </div>
        <div className="calendar-popover-actions">
          <NavRowButton className="nav-row-primary calendar-new-entry" onClick={() => { onDismiss(); (createEvent ?? openCalendar)(date) }}>
            <Icon name="plus" />New entry
          </NavRowButton>
          <NavRowButton className="nav-row-primary" onClick={() => { onDismiss(); openCalendar(date) }}>
            <Icon name="popout" />Open Calendar
          </NavRowButton>
        </div>
      </section>, host)}
  </>
})

export const ConnectedCalendarPopover = memo(function ConnectedCalendarPopover({ navigator, app, now, locale, openCalendar, createEvent, onDismiss }: {
  readonly navigator: Navigator
  readonly app: MachineAppEntry
  readonly now: Date
  readonly locale?: string
  readonly openCalendar: (date: Date) => void
  readonly createEvent?: (date: Date) => void
  readonly onDismiss: () => void
}) {
  const loadEvents = useCalendarEvents(navigator, app)
  return <CalendarPopover now={now} locale={locale} loadEvents={loadEvents} openCalendar={openCalendar} createEvent={createEvent} onDismiss={onDismiss} />
})

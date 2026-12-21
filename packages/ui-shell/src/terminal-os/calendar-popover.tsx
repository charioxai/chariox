// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useLayoutEffect, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { Icon } from "./icon.js"
import { useChoiceMenu } from "./use-choice-menu.js"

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
const shortDate = (date: Date) => date.toLocaleDateString(undefined, { month: "short", day: "numeric" })

// All-day boundaries are UTC dates, while timed events follow local days, including across DST.
function localTime(ms: number, allDay?: boolean) {
  if (!allDay) return ms
  const date = new Date(ms)
  return new Date(date.getUTCFullYear(), date.getUTCMonth(), date.getUTCDate()).getTime()
}

function Agenda({ events, date }: { events: readonly CalendarEvent[]; date: Date }) {
  const tomorrow = midnight(date, 1).getTime()
  const until = midnight(date, 8).getTime()
  const sorted = events.map(event => ({
    ...event, start: localTime(event.startMs, event.allDay), end: localTime(event.endMs, event.allDay),
  })).filter(event => event.end > date.getTime() && event.start < until)
    .sort((a, b) => a.start - b.start || a.title.localeCompare(b.title))
  const selected = sorted.filter(event => event.start < tomorrow)
  const upcoming = sorted.filter(event => event.start >= tomorrow).slice(0, 3)
  function row(event: typeof sorted[number]) {
    const start = new Date(event.start)
    const time = event.allDay ? "All day" : start.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" })
    return <div key={event.id} className="agent-option-row">
      <span>{event.start < date.getTime() ? "Ongoing" : event.start >= tomorrow ? shortDate(start) + " · " + time : time}</span>
      <div className="room-footer-value">{event.title}</div>
    </div>
  }
  return <>
    {selected.length ? selected.map(row) : <div className="agent-option-row"><span>No events</span></div>}
    {upcoming.length > 0 && <><strong className="agent-option-row">Upcoming</strong>{upcoming.map(row)}</>}
  </>
}

// Mount immediately after the clock button. The portal keeps the panel outside the status bar's clipped slots.
export function CalendarPopover({ now, loadEvents, openCalendar, onDismiss }: Props) {
  const marker = useRef<HTMLTemplateElement>(null)
  const panel = useRef<HTMLElement>(null)
  const [anchor, setAnchor] = useState<HTMLElement | null>(null)
  useLayoutEffect(() => {
    setAnchor(marker.current?.previousElementSibling as HTMLElement | null)
  }, [])
  useChoiceMenu(anchor, panel, onDismiss)
  const [picked, setPicked] = useState<Date | null>(null)
  const today = midnight(now)
  const date = picked ?? today
  const year = date.getFullYear(), month = date.getMonth()
  const first = new Date(year, month, 1)
  const days = new Date(year, month + 1, 0).getDate()
  const end = new Date(year, month + 1, 8)
  const startMs = Math.min(first.getTime(), wholeDate(first))
  const endMs = Math.max(end.getTime(), wholeDate(end))
  const [retry, setRetry] = useState(0)
  const [result, setResult] = useState<{ start: number; events: readonly CalendarEvent[] | null }>()
  useEffect(() => {
    let active = true
    setResult(undefined)
    loadEvents(startMs, endMs).then(
      events => { if (active) setResult({ start: startMs, events }) },
      () => { if (active) setResult({ start: startMs, events: null }) },
    )
    return () => { active = false }
  }, [startMs, endMs, loadEvents, retry])

  const host = anchor?.closest(".shell") ?? anchor?.closest(".terminal-os")?.querySelector(".shell") ?? anchor?.parentElement
  const changeMonth = (by: number) => setPicked(new Date(year, month + by, 1))
  const isToday = date.getTime() === today.getTime()
  return <>
    <template ref={marker} />
    {host && createPortal(
      <section ref={panel} role="dialog" aria-label="Calendar" className="session-flyout-panel room-window-settings-menu"
        style={{ width: "min(var(--workflow-settings-width), 100%)" }} onPointerDown={event => event.stopPropagation()}>
        <header className="nav-row-primary">
          <strong aria-live="polite">{date.toLocaleDateString(undefined, { month: "long", year: "numeric" })}</strong>
          <div className="inner-panel-head-actions">
            <button type="button" className="bar-button" aria-label="Previous month" onClick={() => changeMonth(-1)}>
              <span style={{ display: "flex", rotate: "180deg" }}><Icon name="chevron" /></span>
            </button>
            <button type="button" className="bar-button" aria-label="Next month" onClick={() => changeMonth(1)}><Icon name="chevron" /></button>
            <button type="button" className="bar-button" aria-label="Close calendar" onClick={onDismiss}><Icon name="close" /></button>
          </div>
        </header>
        <div style={{ display: "grid", gridTemplateColumns: "repeat(7, minmax(0, 1fr))", textAlign: "center" }}>
          {["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"].map(day => <small key={day}>{day}</small>)}
          {Array.from({ length: days }, (_, i) => {
            const day = midnight(first, i)
            const selected = date.getDate() === i + 1
            const current = day.getTime() === today.getTime()
            return <button type="button" key={i} aria-current={current ? "date" : undefined} aria-pressed={selected}
              aria-label={day.toLocaleDateString(undefined, { dateStyle: "full" })}
              className={selected ? "nav-row nav-row-primary active" : "nav-row nav-row-primary"}
              style={{ justifyContent: "center", gridColumn: i === 0 ? (first.getDay() + 6) % 7 + 1 : undefined }}
              onClick={() => setPicked(day)}>{current ? <strong>{i + 1}</strong> : i + 1}</button>
          })}
        </div>
        <div className="room-settings-section" aria-live="polite">
          <div className="nav-row-primary">
            <strong>{isToday ? "Today" : shortDate(date)}</strong>
            {!isToday && <div className="inner-panel-head-actions">
              <button type="button" className="nav-row nav-row-compact" onClick={() => setPicked(null)}>Today</button>
            </div>}
          </div>
          {result?.start !== startMs ? <div className="agent-option-row">Loading events…</div>
            : result.events ? <Agenda events={result.events} date={date} />
            : <div className="nav-row-primary">Events unavailable
              <button type="button" className="nav-row nav-row-compact" onClick={() => setRetry(value => value + 1)}>Try again</button>
            </div>}
        </div>
        <button type="button" className="nav-row nav-row-primary" onClick={() => { onDismiss(); openCalendar() }}>
          <Icon name="popout" />Open Calendar
        </button>
      </section>, host)}
  </>
}

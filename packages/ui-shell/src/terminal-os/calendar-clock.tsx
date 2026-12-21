// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useState } from "react"
import type { Navigator } from "@chariox/terminal-domain"
import type { MachineAppEntry } from "./machine-apps.js"
import { CalendarPopover } from "./calendar-popover.js"
import { useCalendarEvents } from "./data/use-calendar-events.js"

function compactDate(now: Date) {
  return [now.getDate(), now.getMonth() + 1].map(n => String(n).padStart(2, "0")).join("/")
}

function StatusTime({ now, time }: { now: Date; time: string }) {
  return <span className="status-time"><time dateTime={time}>{time}</time> <small>{compactDate(now)}</small></span>
}

function CalendarClock({ navigator, app, openCalendar, now, time }: {
  navigator: Navigator; app: MachineAppEntry; openCalendar: () => void; now: Date; time: string
}) {
  const [open, setOpen] = useState(false)
  const dismiss = useCallback(() => setOpen(false), [])
  const loadEvents = useCalendarEvents(navigator, app)
  return <>
    <button className="calendar-clock" type="button" aria-label={time + ", " + compactDate(now) + ", Calendar"} aria-haspopup="dialog" aria-expanded={open} onClick={() => setOpen(value => !value)}>
      <StatusTime now={now} time={time} />
    </button>
    {open && <CalendarPopover now={now} loadEvents={loadEvents} openCalendar={openCalendar} onDismiss={dismiss} />}
  </>
}

export function Clock({ calendar }: { calendar?: { navigator: Navigator; app: MachineAppEntry; openCalendar: () => void } }) {
  const [now, setNow] = useState(() => new Date())
  useEffect(() => {
    const timer = setTimeout(() => setNow(new Date()), 60_000 - Date.now() % 60_000)
    return () => clearTimeout(timer)
  }, [now])
  const time = [now.getHours(), now.getMinutes()].map(n => String(n).padStart(2, "0")).join(":")
  if (calendar) return <CalendarClock key={calendar.app.key} {...calendar} now={now} time={time} />
  return <StatusTime now={now} time={time} />
}

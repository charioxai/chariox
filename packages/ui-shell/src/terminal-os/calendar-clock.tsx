// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useCallback, useMemo, useState } from "react"
import type { Navigator } from "@chariox/terminal-domain"
import type { MachineAppEntry } from "./machine-apps.js"
import { CalendarPopover } from "./calendar-popover.js"
import { useCalendarEvents } from "./data/use-calendar-events.js"
import { useMinuteNow } from "./minute-tick.js"

function compactDate(now: Date) {
  return [now.getDate(), now.getMonth() + 1].map(n => String(n).padStart(2, "0")).join("/")
}

const StatusTime = memo(function StatusTime({ now, time }: { now: Date; time: string }) {
  return <span className="status-time"><time dateTime={time}>{time}</time> <small>{compactDate(now)}</small></span>
})

const CalendarClock = memo(function CalendarClock({ navigator, app, openCalendar, now, time }: {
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
})

export const Clock = memo(function Clock({ calendar }: { calendar?: { navigator: Navigator; app: MachineAppEntry; openCalendar: () => void } }) {
  const nowMs = useMinuteNow(true)
  const now = useMemo(() => new Date(nowMs), [nowMs])
  const time = [now.getHours(), now.getMinutes()].map(n => String(n).padStart(2, "0")).join(":")
  if (calendar) return <CalendarClock key={calendar.app.key} {...calendar} now={now} time={time} />
  return <StatusTime now={now} time={time} />
})

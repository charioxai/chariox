// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useCallback, useMemo, useState, type ComponentProps } from "react"
import type { Navigator } from "@chariox/terminal-domain"
import type { MachineAppEntry } from "./machine-apps.js"
import { useCalendarEvents } from "./data/use-calendar-events.js"
import { ChunkLoadFailed } from "./chunk-load-failed.js"
import { DismissWhileLoading, openedSurface } from "./lazy-surfaces.js"
import { useMinuteNow } from "./minute-tick.js"
import { Overlay } from "./overlay.js"

type CalendarPopoverProps = ComponentProps<typeof import("./calendar-popover.js")["CalendarPopover"]>
const calendarPopover = openedSurface("calendar-popover.load", () => import("./calendar-popover.js"), (module, { anchor: _anchor, ...props }: CalendarPopoverProps & { readonly anchor: HTMLElement | null }) => <module.CalendarPopover {...props} />,
  props => <Overlay label="Calendar" className="overview-sheet" onClose={props.onDismiss}><ChunkLoadFailed message="Calendar did not load." autoFocus /></Overlay>,
  props => <DismissWhileLoading anchor={props.anchor} onClose={props.onDismiss} />)
/** The month loads when the pointer reaches the clock, so the click usually finds it ready. */
const loadCalendar = () => { void calendarPopover.load().catch(() => {}) }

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
  const [button, setButton] = useState<HTMLElement | null>(null)
  const dismiss = useCallback(() => setOpen(false), [])
  const loadEvents = useCalendarEvents(navigator, app)
  return <>
    <button ref={setButton} className="calendar-clock" type="button" aria-label={time + ", " + compactDate(now) + ", Calendar"} aria-haspopup="dialog" aria-expanded={open} onPointerEnter={loadCalendar} onClick={() => setOpen(value => !value)}>
      <StatusTime now={now} time={time} />
    </button>
    {open && <calendarPopover.Surface anchor={button} now={now} loadEvents={loadEvents} openCalendar={openCalendar} onDismiss={dismiss} />}
  </>
})

export const Clock = memo(function Clock({ calendar }: { calendar?: { navigator: Navigator; app: MachineAppEntry; openCalendar: () => void } }) {
  const nowMs = useMinuteNow(true)
  const now = useMemo(() => new Date(nowMs), [nowMs])
  const time = [now.getHours(), now.getMinutes()].map(n => String(n).padStart(2, "0")).join(":")
  if (calendar) return <CalendarClock key={calendar.app.key} {...calendar} now={now} time={time} />
  return <StatusTime now={now} time={time} />
})

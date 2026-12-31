// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useCallback, useMemo, useState, type ComponentProps } from "react"
import type { Navigator } from "@chariox/terminal-domain"
import type { AppNavigationRequest } from "./app-deep-links.js"
import type { MachineAppEntry } from "./machine-apps.js"
import { ChunkLoadFailed } from "./chunk-load-failed.js"
import { DismissWhileLoading, openedSurface } from "./lazy-surfaces.js"
import { useMinuteNow } from "./minute-tick.js"
import { DeferredOverlay as Overlay } from "./deferred-overlay.js"
import { withPressStyles } from "./press-ready.js"

type ConnectedCalendarPopoverProps = ComponentProps<typeof import("./calendar-popover.js")["ConnectedCalendarPopover"]>
const calendarPopover = openedSurface("calendar-popover.load", withPressStyles(() => import("./calendar-popover.js")), (module, { anchor: _anchor, ...props }: ConnectedCalendarPopoverProps & { readonly anchor: HTMLElement | null }) => <module.ConnectedCalendarPopover {...props} />,
  props => <Overlay label="Calendar" className="overview-sheet" onClose={props.onDismiss}><ChunkLoadFailed message="Calendar did not load." autoFocus /></Overlay>,
  props => <DismissWhileLoading anchor={props.anchor} onClose={props.onDismiss} />)
/** The month loads when the pointer reaches the clock, so the click usually finds it ready. */
const loadCalendar = () => { void calendarPopover.load().catch(() => {}) }

let calendarNavNonce = 0
function pad2(value: number) {
  return String(value).padStart(2, "0")
}
/** Local midnight ISO timestamp parsed by apps/calendar's displayDay() into the chosen civil day. */
export function calendarDateNavigation(date: Date): AppNavigationRequest {
  const startMs = `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())}T00:00:00`
  return { route: "/calendar/day", params: { startMs }, nonce: ++calendarNavNonce }
}

function compactDate(now: Date) {
  return [now.getDate(), now.getMonth() + 1].map(n => String(n).padStart(2, "0")).join("/")
}

const StatusTime = memo(function StatusTime({ now, time }: { now: Date; time: string }) {
  return <span className="status-time"><time dateTime={time}>{time}</time> <small>{compactDate(now)}</small></span>
})

const CalendarClock = memo(function CalendarClock({ navigator, app, openCalendar, now, time }: {
  navigator: Navigator; app: MachineAppEntry; openCalendar: (navigation?: AppNavigationRequest) => void; now: Date; time: string
}) {
  const [open, setOpen] = useState(false)
  const [button, setButton] = useState<HTMLElement | null>(null)
  const dismiss = useCallback(() => setOpen(false), [])
  const openChosenDay = useCallback((date: Date) => openCalendar(calendarDateNavigation(date)), [openCalendar])
  return <>
    <button ref={setButton} className="calendar-clock" type="button" aria-label={time + ", " + compactDate(now) + ", Calendar"} aria-haspopup="dialog" aria-expanded={open} onPointerEnter={loadCalendar} onClick={() => setOpen(value => !value)}>
      <StatusTime now={now} time={time} />
    </button>
    {open && <calendarPopover.Surface anchor={button} navigator={navigator} app={app} now={now} openCalendar={openChosenDay} onDismiss={dismiss} />}
  </>
})

export const Clock = memo(function Clock({ calendar }: { calendar?: { navigator: Navigator; app: MachineAppEntry; openCalendar: (navigation?: AppNavigationRequest) => void } }) {
  const nowMs = useMinuteNow(true)
  const now = useMemo(() => new Date(nowMs), [nowMs])
  const time = [now.getHours(), now.getMinutes()].map(n => String(n).padStart(2, "0")).join(":")
  if (calendar) return <CalendarClock key={calendar.app.key} {...calendar} now={now} time={time} />
  return <StatusTime now={now} time={time} />
})

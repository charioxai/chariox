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
export function calendarDateNavigation(date: Date, options?: { readonly create?: boolean }): AppNavigationRequest {
  const startMs = `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())}T00:00:00`
  const nonce = `${Date.now()}-${++calendarNavNonce}`
  if (options?.create) {
    return {
      route: "/calendar/new",
      params: { startMs, create: "1" },
      nonce,
      oneTime: true,
      persistRoute: "/calendar/day",
      persistParams: { startMs },
    }
  }
  return { route: "/calendar/day", params: { startMs }, nonce }
}

const barDateFormatCache = new Map<string, Intl.DateTimeFormat>()
const barTimeFormatCache = new Map<string, Intl.DateTimeFormat>()
const compactDateFormatCache = new Map<string, Intl.DateTimeFormat>()

function hourCycleForLocale(regionLocale?: string): "h11" | "h12" | "h23" | "h24" | undefined {
  try {
    const hc = new Intl.DateTimeFormat(regionLocale, { hour: "numeric", minute: "2-digit" }).resolvedOptions().hourCycle
    if (hc === "h11" || hc === "h12" || hc === "h23" || hc === "h24") return hc
  } catch {
    // Fall through to undefined.
  }
  return undefined
}

/** True when the person's regional locale uses a 24-hour clock. */
export function is24HourLocale(regionLocale?: string): boolean {
  const hc = hourCycleForLocale(regionLocale)
  return hc === "h23" || hc === "h24"
}

/**
 * Combines the interface language (English) with the person's regional date order and 12h/24h cycle:
 * month and weekday names stay in English while day/month order and 24-hour time follow the region.
 */
export function interfaceLocaleForRegion(regionLocale?: string): string {
  const raw = regionLocale ?? Intl.DateTimeFormat().resolvedOptions().locale
  const hc = hourCycleForLocale(raw)
  let region: string | undefined
  try {
    region = new Intl.Locale(raw).maximize().region?.toUpperCase()
  } catch {
    region = undefined
  }
  const suffix = hc ? `-u-hc-${hc}` : ""
  let candidate = region ? `en-${region}${suffix}` : `en${suffix}`
  try {
    const sample = new Date(2026, 11, 31)
    const dayBeforeMonth = (loc: string | undefined, opts: Intl.DateTimeFormatOptions) => {
      const parts = new Intl.DateTimeFormat(loc, opts).formatToParts(sample)
      const dayIdx = parts.findIndex(part => part.type === "day")
      const monthIdx = parts.findIndex(part => part.type === "month")
      return dayIdx >= 0 && monthIdx >= 0 && dayIdx < monthIdx
    }
    const wantShortDmy = dayBeforeMonth(raw, { day: "numeric", month: "short" })
    const wantNumDmy = dayBeforeMonth(raw, { day: "2-digit", month: "2-digit" })
    if (
      (wantShortDmy && !dayBeforeMonth(candidate, { day: "numeric", month: "short" })) ||
      (wantNumDmy && !dayBeforeMonth(candidate, { day: "2-digit", month: "2-digit" }))
    ) {
      candidate = `en-150${suffix}`
    }
  } catch {
    // Keep candidate when parts inspection fails.
  }
  return candidate
}

function clockFormatters(locale?: string) {
  const effectiveLocale = interfaceLocaleForRegion(locale)
  const key = effectiveLocale
  let dateFmt = barDateFormatCache.get(key)
  let timeFmt = barTimeFormatCache.get(key)
  let compactDateFmt = compactDateFormatCache.get(key)
  if (!dateFmt) {
    dateFmt = new Intl.DateTimeFormat(effectiveLocale, { weekday: "short", day: "numeric", month: "short" })
    barDateFormatCache.set(key, dateFmt)
  }
  if (!timeFmt) {
    timeFmt = new Intl.DateTimeFormat(effectiveLocale, { hour: is24HourLocale(locale) ? "2-digit" : "numeric", minute: "2-digit" })
    barTimeFormatCache.set(key, timeFmt)
  }
  if (!compactDateFmt) {
    compactDateFmt = new Intl.DateTimeFormat(effectiveLocale, { day: "2-digit", month: "2-digit" })
    compactDateFormatCache.set(key, compactDateFmt)
  }
  return { dateFmt, timeFmt, compactDateFmt }
}

/** Formats the desktop System bar clock in one line using the person's system locale (weekday, day, month, time; 12h or 24h). */
export function formatSystemBarClock(now: Date, locale?: string): { readonly date: string; readonly time: string; readonly isoTime: string } {
  const { dateFmt, timeFmt } = clockFormatters(locale)
  const isoTime = [now.getHours(), now.getMinutes()].map(pad2).join(":")
  return { date: dateFmt.format(now), time: timeFmt.format(now), isoTime }
}

/** Formats the compact phone status bar clock in the same system locale (12h/24h time and locale day/month order). */
export function formatCompactClock(now: Date, locale?: string): { readonly date: string; readonly time: string; readonly isoTime: string } {
  const { timeFmt, compactDateFmt } = clockFormatters(locale)
  const isoTime = [now.getHours(), now.getMinutes()].map(pad2).join(":")
  return { date: compactDateFmt.format(now), time: timeFmt.format(now), isoTime }
}

const StatusTime = memo(function StatusTime({ date, time, isoTime }: { date: string; time: string; isoTime: string }) {
  return <span className="status-time"><time dateTime={isoTime}>{time}</time> <small>{date}</small></span>
})

const CalendarClock = memo(function CalendarClock({ navigator, app, openCalendar, now, date, time, isoTime, compact, locale }: {
  navigator: Navigator; app: MachineAppEntry; openCalendar: (navigation?: AppNavigationRequest) => void; now: Date; date: string; time: string; isoTime: string; compact?: boolean; locale?: string
}) {
  const [open, setOpen] = useState(false)
  const [button, setButton] = useState<HTMLElement | null>(null)
  const dismiss = useCallback(() => setOpen(false), [])
  const openChosenDay = useCallback((day: Date) => openCalendar(calendarDateNavigation(day)), [openCalendar])
  const createOnChosenDay = useCallback((day: Date) => openCalendar(calendarDateNavigation(day, { create: true })), [openCalendar])
  const label = compact ? `${time}, ${date}, Calendar` : `${date}, ${time}, Calendar`
  return <>
    <button ref={setButton} className="calendar-clock" type="button" aria-label={label} aria-haspopup="dialog" aria-expanded={open} onPointerEnter={loadCalendar} onClick={() => setOpen(value => !value)}>
      <StatusTime date={date} time={time} isoTime={isoTime} />
    </button>
    {open && <calendarPopover.Surface anchor={button} navigator={navigator} app={app} now={now} locale={locale} openCalendar={openChosenDay} createEvent={createOnChosenDay} onDismiss={dismiss} />}
  </>
})

export const Clock = memo(function Clock({ calendar, compact = false, locale }: {
  calendar?: { navigator: Navigator; app: MachineAppEntry; openCalendar: (navigation?: AppNavigationRequest) => void }
  compact?: boolean
  locale?: string
}) {
  const nowMs = useMinuteNow(true)
  const now = useMemo(() => new Date(nowMs), [nowMs])
  const formatted = useMemo(() => (compact ? formatCompactClock(now, locale) : formatSystemBarClock(now, locale)), [now, compact, locale])
  if (calendar) return <CalendarClock key={calendar.app.key} {...calendar} now={now} {...formatted} compact={compact} locale={locale} />
  return <StatusTime {...formatted} />
})

import { roomListSessionRecencyMs } from "./room-list-activity.js"

export const DEFAULT_SESSION_BROWSER_PREVIEW_LIMIT = 2

export type SessionBrowserKeyEvent = {
  name: string
  eventType?: string | undefined
  ctrl?: boolean | undefined
  meta?: boolean | undefined
  alt?: boolean | undefined
  super?: boolean | undefined
}

export type SessionBrowserKeyAction =
  | { action: "ignore" }
  | { action: "close" }
  | { action: "move"; delta: number }
  | { action: "empty" }
  | { action: "submit"; selectedIndex: number }
  | { action: "lifecycle"; selectedIndex: number; lifecycleAction: "archive" | "delete" }
  | { action: "handled" }

export type SessionBrowserSession = {
  id?: string
  status: string
  last_prompt_sent_at_ms?: number | null
  last_activity_at_ms?: number | null
  last_used_at_ms?: number | null
  created_at_ms?: number | null
}

export type SessionBrowserVisibilityOptions = {
  includeEnded?: boolean
}

export function resolveSessionBrowserKeyAction(options: {
  open: boolean
  event: SessionBrowserKeyEvent
  sessionCount: number
  selectedIndex: number
}): SessionBrowserKeyAction {
  const event = options.event
  if (
    !options.open
    || event.eventType === "release"
    || event.ctrl
    || event.meta
    || event.alt
    || event.super
  ) {
    return { action: "ignore" }
  }
  if (event.name === "escape") {
    return { action: "close" }
  }
  if (event.name === "up") {
    return { action: "move", delta: -1 }
  }
  if (event.name === "down") {
    return { action: "move", delta: 1 }
  }
  if (
    !Number.isInteger(options.sessionCount)
    || options.sessionCount <= 0
    || !Number.isInteger(options.selectedIndex)
    || options.selectedIndex < 0
    || options.selectedIndex >= options.sessionCount
  ) {
    return { action: "empty" }
  }
  if (event.name === "return" || event.name === "enter") {
    return { action: "submit", selectedIndex: options.selectedIndex }
  }
  if (event.name === "a") {
    return { action: "lifecycle", selectedIndex: options.selectedIndex, lifecycleAction: "archive" }
  }
  if (event.name === "d" || event.name === "delete") {
    return { action: "lifecycle", selectedIndex: options.selectedIndex, lifecycleAction: "delete" }
  }
  return { action: "handled" }
}

export function nextSessionBrowserIndex(index: number, delta: number, sessionCount: number): number {
  if (!Number.isInteger(sessionCount) || sessionCount <= 0) {
    return index
  }
  if (!Number.isFinite(index) || !Number.isFinite(delta)) {
    return 0
  }
  const next = Math.trunc(index) + Math.trunc(delta)
  return ((next % sessionCount) + sessionCount) % sessionCount
}

export function sessionBrowserVisibleSessions<T extends SessionBrowserSession>(
  sessions: readonly T[],
  options: SessionBrowserVisibilityOptions = {},
): T[] {
  return sessions
    .filter((session) => options.includeEnded || session.status !== "Ended")
    .slice()
    .sort((left, right) => roomListSessionRecencyMs(right) - roomListSessionRecencyMs(left) || (left.created_at_ms ?? 0) - (right.created_at_ms ?? 0) || (left.id ?? "").localeCompare(right.id ?? ""))
}

export function sessionBrowserPreviewSessions<T extends SessionBrowserSession>(
  sessions: readonly T[],
  limit = DEFAULT_SESSION_BROWSER_PREVIEW_LIMIT,
  options: SessionBrowserVisibilityOptions = {},
): T[] {
  const normalizedLimit = Number.isNaN(limit) || limit <= 0
    ? 0
    : limit === Number.POSITIVE_INFINITY
      ? sessions.length
      : Math.trunc(limit)
  return sessionBrowserVisibleSessions(sessions, options).slice(0, normalizedLimit)
}

export function clampSessionBrowserIndex(index: number, sessionCount: number): number {
  if (!Number.isFinite(sessionCount) || sessionCount <= 0 || !Number.isFinite(index)) {
    return 0
  }
  return Math.min(Math.max(0, Math.trunc(index)), Math.max(0, Math.trunc(sessionCount) - 1))
}

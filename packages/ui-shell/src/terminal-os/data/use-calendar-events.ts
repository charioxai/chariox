// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback } from "react"
import type { Navigator } from "@chariox/terminal-domain"
import type { MachineAppEntry } from "../machine-apps.js"

function visibleCalendars(value: unknown) {
  if (!value || typeof value !== "object" || !("calendars" in value) || !Array.isArray(value.calendars)) throw new Error("Missing Calendar list")
  const visible = new Set<string>()
  for (const calendar of value.calendars) {
    if (typeof calendar?.id === "string" && calendar.id && calendar.hidden === false) visible.add(calendar.id)
  }
  return visible
}

function agenda(value: unknown, visible: ReadonlySet<string>) {
  if (!value || typeof value !== "object" || !("events" in value) || !Array.isArray(value.events)) throw new Error("Missing Calendar events")
  return value.events.flatMap((event: unknown) => {
    if (!event || typeof event !== "object") throw new Error("Invalid Calendar event")
    if (!("calendarId" in event && typeof event.calendarId === "string" && visible.has(event.calendarId))) return []
    if ("response" in event && event.response === "declined") return []
    if (!("id" in event && typeof event.id === "string" && "title" in event && typeof event.title === "string"
      && "startMs" in event && typeof event.startMs === "number" && Number.isSafeInteger(event.startMs)
      && "endMs" in event && typeof event.endMs === "number" && Number.isSafeInteger(event.endMs))) throw new Error("Invalid Calendar event")
    return [{ id: event.id, title: event.title, startMs: event.startMs, endMs: event.endMs, allDay: "allDay" in event && event.allDay === true }]
  })
}

export function useCalendarEvents(navigator: Navigator, app: MachineAppEntry) {
  const { kernelId, installationId } = app
  return useCallback(async (startMs: number, endMs: number) => {
    const link = navigator.openViewLink(kernelId)
    try {
      const opened = await link.send<{ UserAppViewOpened?: { view: { view_id: string } } }>({
        OpenUserAppView: { installation_id: installationId, host: "client_native" },
      })
      const view_id = opened.UserAppViewOpened?.view.view_id
      if (!view_id) throw new Error("Could not open Calendar")
      const read = async (method: "calendar_list" | "calendar_events", input: Record<string, number>) => {
        const response = await link.send<{ UserAppViewCallResult?: { result: unknown; error?: unknown } }>({
          CallUserAppView: { view_id, method, input },
        })
        if (response.UserAppViewCallResult?.error) throw new Error("Could not read Calendar")
        return response.UserAppViewCallResult?.result
      }
      try {
        const visible = visibleCalendars(await read("calendar_list", {}))
        if (!visible.size) return []
        return agenda(await read("calendar_events", { startMs, endMs }), visible)
      } finally {
        await link.send({ CloseUserAppView: { view_id } })
      }
    } finally {
      await link.close()
    }
  }, [navigator, kernelId, installationId])
}

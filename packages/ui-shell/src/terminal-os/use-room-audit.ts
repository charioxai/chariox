// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The recent extension audit of a Room's agents, as the stripes of their work stacks: the
// MCP tool calls an agent made and the grants and revokes of its extensions. The kernel
// records them; the Room's audit channel reads them once for every window of the Room (see
// room-audit-channel.ts). Stripes leave on their own when they get old.
import { useEffect, useMemo, useRef, useState } from "react"

import { type KernelId, type Navigator, type RoomAgent, type RoomBanner, type RoomTranscript } from "@chariox/terminal-domain"

import { openRoomAudit, type RoomAuditChannel } from "./room-audit-channel.js"
import { auditBanners, isAppEntry } from "./programs/extension-audit.js"
import type { RoomAuditReading } from "./room-audit-reader.js"
import { useHalfMinuteNow } from "./minute-tick.js"
import { reportUiError } from "./ui-error.js"

const withinMs = 10 * 60_000
const shown = 5
const emptyBanners: Readonly<Record<string, readonly RoomBanner[]>> = {}

const noNames: ReadonlyMap<string, string> = new Map()

/** The names of the machine's installed Apps by installation id, also of those without a view; read only while a stripe needs one. */
function useAppNames(navigator: Navigator, kernelId: KernelId, wanted: boolean): ReadonlyMap<string, string> {
  const [known, setKnown] = useState<{ readonly kernelId: KernelId; readonly names: ReadonlyMap<string, string> } | null>(null)
  useEffect(() => {
    if (!wanted) return
    let stop: (() => void) | undefined, closed = false
    // Its own chunk: a Room without App stripes does not load it.
    void import("@chariox/terminal-domain/dist/data/app-dev-mode-resource.js").then(({ appInstallationsResource }) => {
      if (closed) return
      stop = navigator.watchKernelResource(kernelId, appInstallationsResource, undefined, {}, apps => setKnown({ kernelId, names: new Map(apps.flatMap(app => app.name ? [[app.installationId, app.name] as const] : [])) }))
    }).catch(error => reportUiError("room.audit-app-names", error))
    return () => { closed = true; stop?.() }
  }, [navigator, kernelId, wanted])
  return known?.kernelId === kernelId ? known.names : noNames
}

/** What in a turn can have called a tool: every blob that is not the agent's own text. */
export const toolsOf = (transcript: RoomTranscript | undefined): number => (transcript?.turns.at(-1)?.blobs ?? []).filter(blob => blob.kind !== "provider_output").length

export function useRoomAudit(navigator: Navigator, kernelId: KernelId, roomId: string, agents: readonly RoomAgent[], transcripts: Readonly<Record<string, RoomTranscript>>, live: boolean): { readonly banners: Readonly<Record<string, readonly RoomBanner[]>>; readonly refresh: () => void } {
  const [reading, setReading] = useState<RoomAuditReading>({ entries: {}, problems: {} })
  const [readAt, setReadAt] = useState(() => Date.now())
  const tickNow = useHalfMinuteNow(live && Object.keys(reading.entries).length > 0)
  const now = Math.max(readAt, tickNow)
  const channel = useRef<RoomAuditChannel | null>(null)
  const watched = agents.map(agent => ({ id: agent.id, ...(agent.ref ? { ref: agent.ref } : {}), status: agent.status, tools: toolsOf(transcripts[agent.id]) }))
  const signature = watched.map(agent => `${agent.id}:${agent.ref ?? ""}:${agent.status}:${agent.tools}`).join(",")
  useEffect(() => {
    if (!live) return
    const opened = openRoomAudit(navigator, kernelId, roomId)
    channel.current = opened
    const show = () => {
      const latest = opened.view.get()
      setReading(latest)
      setReadAt(Date.now())
    }
    const stop = opened.view.subscribe(show)
    show()
    return () => { stop(); channel.current = null; opened.release() }
  }, [navigator, kernelId, roomId, live])
  useEffect(() => { channel.current?.observe(watched) }, [signature, navigator, kernelId, roomId, live])
  const appNames = useAppNames(navigator, kernelId, live && Object.values(reading.entries).some(list => list.some(isAppEntry)))
  const banners = useMemo(() => {
    const entries = Object.entries(reading.entries)
    if (entries.length === 0) return emptyBanners
    let active = false
    const result: Record<string, readonly RoomBanner[]> = {}
    for (const [id, list] of entries) {
      const visible = auditBanners(list, now, { withinMs, max: shown, appNames })
      result[id] = visible
      if (visible.length > 0) active = true
    }
    return active ? result : emptyBanners
  }, [reading, now, appNames])
  return { banners, refresh: () => { channel.current?.refresh() } }
}

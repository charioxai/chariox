// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The recent extension audit of a Room's agents, as the stripes of their work stacks: the
// MCP tool calls an agent made and the grants and revokes of its extensions. The kernel
// records them; the Room's audit channel reads them once for every window of the Room (see
// room-audit-channel.ts). Stripes leave on their own when they get old.
import { useEffect, useMemo, useRef, useState } from "react"

import { type KernelId, type Navigator, type RoomAgent, type RoomBanner, type RoomTranscript } from "@chariox/terminal-domain"

import { openRoomAudit, type RoomAuditChannel } from "./room-audit-channel.js"
import { auditBanners } from "./programs/extension-audit.js"
import type { RoomAuditReading } from "./room-audit-reader.js"

const withinMs = 10 * 60_000
const shown = 5
const agingMs = 30_000
const emptyBanners: Readonly<Record<string, readonly RoomBanner[]>> = {}

/** What in a turn can have called a tool: every blob that is not the agent's own text. */
export const toolsOf = (transcript: RoomTranscript | undefined): number => (transcript?.turns.at(-1)?.blobs ?? []).filter(blob => blob.kind !== "provider_output").length

export function useRoomAudit(navigator: Navigator, kernelId: KernelId, roomId: string, agents: readonly RoomAgent[], transcripts: Readonly<Record<string, RoomTranscript>>, live: boolean): { readonly banners: Readonly<Record<string, readonly RoomBanner[]>>; readonly refresh: () => void } {
  const [reading, setReading] = useState<RoomAuditReading>({ entries: {}, problems: {} })
  const [now, setNow] = useState(() => Date.now())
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
      setNow(Date.now())
    }
    const stop = opened.view.subscribe(show)
    show()
    return () => { stop(); channel.current = null; opened.release() }
  }, [navigator, kernelId, roomId, live])
  useEffect(() => { channel.current?.observe(watched) }, [signature, navigator, kernelId, roomId, live])
  const banners = useMemo(() => {
    const entries = Object.entries(reading.entries)
    if (entries.length === 0) return emptyBanners
    let active = false
    const result: Record<string, readonly RoomBanner[]> = {}
    for (const [id, list] of entries) {
      const visible = auditBanners(list, now, { withinMs, max: shown })
      result[id] = visible
      if (visible.length > 0) active = true
    }
    return active ? result : emptyBanners
  }, [reading, now])
  const hasActiveAudit = banners !== emptyBanners
  useEffect(() => {
    if (!hasActiveAudit) return
    const timer = setInterval(() => setNow(Date.now()), agingMs)
    return () => clearInterval(timer)
  }, [hasActiveAudit])
  return { banners, refresh: () => { channel.current?.refresh() } }
}

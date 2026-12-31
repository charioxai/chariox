// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Keeps the Room's sub-agent trees in step with the kernel while a window shows the Room (see sub-agent-feed.ts).
import { useEffect, useRef, useState } from "react"

import type { KernelId, Navigator, RoomState, RoomTranscript } from "@chariox/terminal-domain"

import { openSubAgentFeed, type SubAgentFeed } from "./data/sub-agent-feed.js"

/** What in a turn can have called a tool: every blob that is not the agent's own text. */
const toolsOf = (transcript: RoomTranscript | undefined): number => (transcript?.turns.at(-1)?.blobs ?? []).filter(blob => blob.kind !== "provider_output").length

export function useSubAgentFeed(navigator: Navigator, kernelId: KernelId, roomId: string, state: Pick<RoomState, "phase" | "agents" | "transcripts">, live: boolean): void {
  const feed = useRef<SubAgentFeed | null>(null)
  // A Room that is not ready says nothing about its agents: the trees stay as they were.
  const watched = state.phase === "ready" ? state.agents.map(agent => ({ id: agent.id, status: agent.status, tools: toolsOf(state.transcripts[agent.id]), decisions: agent.interactions?.length ?? 0 })) : null
  const signature = watched?.map(agent => `${agent.id}:${agent.status}:${agent.tools}:${agent.decisions}`).join(",") ?? null
  // The Room's own view attaches and reads first: the feed's attach, sent meanwhile, would queue the Room's first answer behind it in the kernel.
  const [answered, setAnswered] = useState<string | null>(null)
  if (state.phase !== "loading" && answered !== roomId) setAnswered(roomId)
  useEffect(() => {
    if (!live || answered !== roomId) return
    const opened = openSubAgentFeed(navigator, kernelId, roomId)
    feed.current = opened
    return () => { feed.current = null; opened.release() }
  }, [navigator, kernelId, roomId, live, answered])
  useEffect(() => { if (watched) feed.current?.observe(watched) }, [signature, navigator, kernelId, roomId, live, answered])
}

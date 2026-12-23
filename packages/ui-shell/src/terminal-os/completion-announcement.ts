// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef, useState } from "react"
import type { RoomAgent } from "@chariox/terminal-domain"

/** What a screen reader says when an agent leaves "working": the Room's dots and counts change silently. The first read of a Room says nothing.
 * A new turn clears the message, so the next completion changes the live region again and is announced even when it reads the same. */
export function useCompletionAnnouncement(agents: readonly Pick<RoomAgent, "id" | "name" | "status">[]): string {
  const before = useRef<ReadonlyMap<string, string> | null>(null)
  const [message, setMessage] = useState("")
  useEffect(() => {
    const previous = before.current
    before.current = new Map(agents.map(agent => [agent.id, agent.status]))
    if (!previous) return
    const ended = agents.filter(agent => previous.get(agent.id) === "working" && agent.status !== "working")
    if (ended.length) setMessage(ended.map(agent => `${agent.name} ${agent.status === "error" ? "stopped with an error" : "finished"}`).join(", "))
    else if (agents.some(agent => agent.status === "working" && previous.get(agent.id) !== "working")) setMessage("")
  }, [agents])
  return message
}

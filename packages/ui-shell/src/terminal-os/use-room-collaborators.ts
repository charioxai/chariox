// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useState } from "react"
import { holdRoomAttachment } from "./room-attachment.js"
import { reportBackgroundReadError } from "./ui-error.js"
import { heldViewLink, readRoomCollaborators, type KernelId, type Navigator } from "@chariox/terminal-domain"

type Collaborators = { readonly phase: "loading" } | { readonly phase: "ready"; readonly names: readonly string[] }

export function useRoomCollaborators(navigator: Navigator, kernel: KernelId, room: string, live: boolean): Collaborators {
  const [members, setMembers] = useState<Collaborators>({ phase: "loading" })
  useEffect(() => {
    if (!live) return
    setMembers(before => before.phase === "loading" ? before : { phase: "loading" })
    // A change or a ready link announced while a read is in flight may be missing from its answer: it is read again after.
    let current = true, reading = false, pending = false
    const link = heldViewLink(navigator, kernel)
    const read = () => {
      if (link.status().state !== "ready") return
      if (reading) { pending = true; return }
      reading = true; pending = false
      void readRoomCollaborators(link, room).then(names => { if (current) setMembers({ phase: "ready", names }) }, error => {
        if (current) reportBackgroundReadError("room-collaborators.read", error)
      }).finally(() => { reading = false; if (current && pending) read() })
    }
    // A member joining or leaving changes the session itself, so the kernel announces it as the Room's whole snapshot, to the
    // attachments that subscribed to the Room: the list holds one.
    const attachment = holdRoomAttachment(link, room, { client: "collaborators", watched: read })
    const status = link.onStatus(() => read())
    const events = link.onEvent(event => { if (event.event === "session_snapshot" && (event as { readonly session?: { readonly id?: unknown } }).session?.id === room) read() })
    read()
    return () => { current = false; status(); events(); void attachment.release().finally(() => link.close()) }
  }, [navigator, kernel, room, live])
  return members
}

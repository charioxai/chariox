// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect } from "react"
import { holdRoomAttachment } from "../room-attachment.js"
import { reportBackgroundReadError } from "../ui-error.js"
import { useDataStore } from "./data-context.js"
import { useResource } from "./use-resource.js"
import { heldViewLink, roomCollaboratorsResource, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { readRoomCollaborators } from "@chariox/terminal-domain/settings-actions"

/** The names of the people in a Room: the last known ones at once, null before the first answer. */
export function useRoomCollaborators(navigator: Navigator, kernel: KernelId, room: string, live: boolean): readonly string[] | null {
  const store = useDataStore(), known = useResource(roomCollaboratorsResource, kernel, { roomId: room })
  useEffect(() => {
    if (!live) return
    // A change or a ready link announced while a read is in flight may be missing from its answer: it is read again after.
    let current = true, reading = false, pending = false
    const link = heldViewLink(navigator, kernel)
    const read = () => {
      if (link.status().state !== "ready") return
      if (reading) { pending = true; return }
      reading = true; pending = false
      void readRoomCollaborators(link, room).then(names => { if (current) store.put(roomCollaboratorsResource, kernel, { roomId: room }, names) }, error => {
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
  }, [navigator, store, kernel, room, live])
  return known.state === "data" ? known.data : null
}

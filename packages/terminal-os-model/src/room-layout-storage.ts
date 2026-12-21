// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the person arranged in a Room's Agents view (columns, widths, stacks, order, full screen), kept per person and Room
// in this browser, so a reload or reopening the Room finds it as it was. The kernel keeps no layout: it is a choice of the
// client, like the starred Rooms, and the agents themselves stay the kernel's.
import type { ClientStorage, ClientStorageKey, ClientStorageWrite } from "@chariox/terminal-domain"

import { parseStripLayout, type StripLayout } from "./pane-strip.js"

const roomLayoutKey = (principal: string, kernelId: string, roomId: string): ClientStorageKey<StripLayout> => ({
  name: `chariox.os.v1.room-layout:${encodeURIComponent(principal)}:${encodeURIComponent(kernelId)}:${encodeURIComponent(roomId)}`,
  parse: stored => { try { return parseStripLayout(JSON.parse(stored)) ?? undefined } catch { return undefined } },
  serialize: value => JSON.stringify(value),
})

export function loadRoomLayout(storage: ClientStorage, principal: string, kernelId: string, roomId: string): StripLayout | undefined {
  return storage.read(roomLayoutKey(principal, kernelId, roomId))
}

export function saveRoomLayout(storage: ClientStorage, principal: string, kernelId: string, roomId: string, layout: StripLayout): ClientStorageWrite {
  return storage.write(roomLayoutKey(principal, kernelId, roomId), layout)
}

const roomPaneFocusKey = (principal: string, kernelId: string, roomId: string): ClientStorageKey<string> => ({
  name: `${roomLayoutKey(principal, kernelId, roomId).name}:focus`,
  parse: stored => stored || undefined,
  serialize: agentId => agentId,
})

export function loadRoomPaneFocus(storage: ClientStorage, principal: string, kernelId: string, roomId: string): string | undefined {
  return storage.read(roomPaneFocusKey(principal, kernelId, roomId))
}

export function saveRoomPaneFocus(storage: ClientStorage, principal: string, kernelId: string, roomId: string, agentId: string): ClientStorageWrite {
  const key = roomPaneFocusKey(principal, kernelId, roomId)
  return storage.read(key) === agentId ? { saved: true } : storage.write(key, agentId)
}

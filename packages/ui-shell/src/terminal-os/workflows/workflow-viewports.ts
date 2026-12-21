// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The prototype remembers a canvas viewport per window and workflow. It is kept across reloads, per person: a canvas that knows its
// viewport draws its nodes in place on the first frame, where fitting them needs the canvas measured first (one empty frame). Window ids
// are never reused, so a closed window's viewport is simply never read again; the oldest give way.
import type { ClientStorage, ClientStorageKey } from "@chariox/terminal-domain"
import type { Viewport } from "@xyflow/react"

const kept = 64

export interface WorkflowViewports {
  get(key: string): Viewport | undefined
  set(key: string, viewport: Viewport): void
}

const valid = (value: unknown): value is Viewport => typeof value === "object" && value !== null && ["x", "y", "zoom"].every(field => Number.isFinite((value as Record<string, unknown>)[field]))

const storageKey = (principal: string): ClientStorageKey<ReadonlyMap<string, Viewport>> => ({
  name: `chariox.os.workflow-viewports.v1:${principal}`,
  parse: stored => {
    try {
      const value: unknown = JSON.parse(stored)
      return typeof value === "object" && value !== null ? new Map(Object.entries(value).filter((entry): entry is [string, Viewport] => valid(entry[1]))) : undefined
    } catch { return undefined }
  },
  serialize: viewports => JSON.stringify(Object.fromEntries(viewports)),
})

/** In this page only, when nothing can be stored (no person yet, or no storage). */
const pageOnly = new Map<string, Viewport>()

export function workflowViewports(storage: ClientStorage | null, principal: string | null): WorkflowViewports {
  const key = storage && principal ? storageKey(principal) : null
  const read = () => new Map(key ? storage!.read(key) ?? [] : pageOnly)
  return {
    get: id => read().get(id),
    set: (id, viewport) => {
      const viewports = read()
      viewports.delete(id)
      viewports.set(id, { x: viewport.x, y: viewport.y, zoom: viewport.zoom })
      for (const oldest of viewports.keys()) { if (viewports.size <= kept) break; viewports.delete(oldest) }
      if (key) storage!.write(key, viewports)
      else { pageOnly.clear(); for (const [id, kept] of viewports) pageOnly.set(id, kept) }
    },
  }
}

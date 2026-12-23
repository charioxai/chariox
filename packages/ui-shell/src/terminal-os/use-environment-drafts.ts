// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Drafts belong to an open tab, even when minimizing or selecting another tab removes its view.
import { useEffect, useMemo, useRef, useState } from "react"
import { tabsForFrame, type ShellState } from "@chariox/terminal-os-model"
import type { EditedText } from "./environment-parts.js"
import type { EnvironmentTextDrafts } from "./environment-window.js"

export type EnvironmentDrafts = ((tabId: string) => EnvironmentTextDrafts) & {
  snapshot(tabId: string): readonly (readonly [string, EditedText])[]
  restore(tabId: string, entries: readonly (readonly [string, EditedText])[]): void
  readonly version: ReadonlyMap<string, ReadonlyMap<string, EditedText>>
}

const empty: ReadonlyMap<string, EditedText> = new Map()

function collectOpenEnvironmentTabs(state: ShellState | null, target: Set<string>): void {
  target.clear()
  const desks = state?.desks
  if (!desks) return
  for (let i = 0; i < desks.length; i++) {
    const windows = desks[i]!.windows
    for (let j = 0; j < windows.length; j++) {
      const tabs = tabsForFrame(windows[j]!)
      for (let k = 0; k < tabs.length; k++) {
        const tab = tabs[k]!
        if (tab.kind === "environment") target.add(tab.id)
      }
    }
  }
}

export function useEnvironmentDrafts(state: ShellState | null): EnvironmentDrafts {
  const [drafts, setDrafts] = useState<ReadonlyMap<string, ReadonlyMap<string, EditedText>>>(new Map())
  const open = useRef(new Set<string>())
  collectOpenEnvironmentTabs(state, open.current)
  useEffect(() => {
    setDrafts(held => {
      if (held.size === 0) return held
      let stale = false
      for (const id of held.keys()) {
        if (!open.current.has(id)) { stale = true; break }
      }
      if (!stale) return held
      const next = new Map<string, ReadonlyMap<string, EditedText>>()
      for (const [id, entry] of held) {
        if (open.current.has(id)) next.set(id, entry)
      }
      return next
    })
  }, [state])
  return useMemo(() => {
    const forTab = (tabId: string): EnvironmentTextDrafts => [drafts.get(tabId) ?? empty, update => setDrafts(held => {
      // A late save acknowledgement cannot recreate a closed tab's draft.
      if (!open.current.has(tabId)) return held
      const current = held.get(tabId) ?? empty
      const edited = typeof update === "function" ? update(current) : update
      if (edited === current) return held
      const next = new Map(held)
      if (edited.size === 0) next.delete(tabId); else next.set(tabId, edited)
      return next
    })]
    return Object.assign(forTab, {
      snapshot: (tabId: string) => [...(drafts.get(tabId) ?? empty)],
      restore: (tabId: string, entries: readonly (readonly [string, EditedText])[]) => setDrafts(held => new Map(held).set(tabId, new Map(entries))),
      version: drafts,
    })
  }, [drafts])
}

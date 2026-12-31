// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The `$` picker of the Prompt bar: typing `$` at a word's start lists the skills the focused agent can use, and choosing one binds that exact skill to the
// `$name` in the text (a chip), so the kernel resolves the chosen skill and not a same-named one. Chips live with the draft in memory; a reload keeps the text only.
import { memo, useEffect, useRef, useState } from "react"
import { insertSkillChip, providerLabel, shiftSkillChips, skillTokenAtCursor, type AgentRef, type Navigator, type SkillCatalogView, type SkillChip, type SkillPickerRow, type SkillSelection } from "@chariox/terminal-domain"
import { useDataStore } from "./data/data-context.js"
import type { SkillsRuntime } from "./data/use-skills.js"
import { useProviderRegistry } from "./use-provider-registry.js"
import { SkillPickerMenu as LoadedSkillPickerMenu } from "./lazy-surfaces.js"

type SkillPickerRuntimeModule = typeof import("./data/skills-catalog-watch.js")

let loadedSkillRuntime: SkillPickerRuntimeModule | null = null

const EMPTY_CHIPS: readonly SkillChip[] = []
const EMPTY_ROWS: readonly SkillPickerRow[] = []

export interface SkillPickerInput {
  readonly navigator: Navigator
  readonly agent: AgentRef | null
  /** The agent's own id and provider as the Room lists them; the kernel resolves provider skills from the agent. */
  readonly listed: { readonly id: string; readonly provider: string | null } | null
  readonly projectId: string | null
  readonly draftId: string
  readonly text: string
  readonly cursor: number
  readonly write: (text: string, cursor: number) => void
}

export function useSkillPicker({ navigator, agent, listed, projectId, draftId, text, cursor, write }: SkillPickerInput) {
  useProviderRegistry()
  const store = useDataStore()
  const chipsByDraft = useRef(new Map<string, readonly SkillChip[]>())
  const [dismissed, setDismissed] = useState<{ readonly draftId: string; readonly start: number } | null>(null)
  const [index, setIndex] = useState(0)
  const [runtimeModule, setRuntimeModule] = useState<SkillPickerRuntimeModule | null>(() => loadedSkillRuntime)
  const [catalog, setCatalog] = useState<SkillCatalogView | null>(null)
  const [runtime, setRuntime] = useState<SkillsRuntime>("checking")
  const token = agent && listed && text.includes("$") ? skillTokenAtCursor(text, cursor) : null
  const open = token !== null && !(dismissed?.draftId === draftId && dismissed.start === token.start)
  const kernelId = agent?.kernelId ?? null
  const listedId = listed?.id ?? null

  useEffect(() => {
    setCatalog(null)
    setRuntime("checking")
  }, [kernelId, projectId, listedId])

  useEffect(() => {
    if (!open || !kernelId) return
    let active = true
    let stop: (() => void) | null = null
    const start = (mod: SkillPickerRuntimeModule) => {
      if (!active) return
      stop = mod.watchSkillPickerCatalog({
        navigator,
        store,
        kernelId,
        projectId,
        agentId: listedId,
        onCatalog: next => { if (active) setCatalog(next) },
        onRuntime: next => { if (active) setRuntime(next) },
      })
    }
    if (loadedSkillRuntime) {
      start(loadedSkillRuntime)
    } else {
      void import("./data/skills-catalog-watch.js").then(mod => {
        loadedSkillRuntime = mod
        if (!active) return
        setRuntimeModule(() => mod)
        start(mod)
      }).catch(() => {})
    }
    return () => {
      active = false
      stop?.()
    }
  }, [open, navigator, store, kernelId, projectId, listedId])

  const focus = catalog && runtimeModule ? runtimeModule.skillFocusOf(catalog.native, listed?.provider ?? null) : null
  const matches = (query: string): readonly SkillPickerRow[] =>
    open && catalog && runtimeModule ? runtimeModule.skillPickerRows(catalog.skills, catalog.native, catalog.revision, focus, query) : EMPTY_ROWS
  const rows = matches(token?.query ?? "")
  const dismiss = () => { if (token) setDismissed({ draftId, start: token.start }) }
  const at = Math.min(index, Math.max(rows.length - 1, 0))
  const chips = chipsByDraft.current.get(draftId) ?? EMPTY_CHIPS
  const reconciled = catalog && runtimeModule && chips.length > 0 ? runtimeModule.reconcileSkillChips(chips, text, catalog.native, focus) : chips

  const choose = (row: SkillPickerRow) => {
    if (!token) return
    const inserted = insertSkillChip(text, token, row.selection)
    const shifted = shiftSkillChips(chips, text, inserted.text)
    // The chosen skill replaces whatever was bound to this token, also when the printed name is the same.
    const next: SkillChip[] = []
    let placed = false
    for (let i = 0; i < shifted.length; i++) {
      const chip = shifted[i]!
      if (chip.end > inserted.chip.start && chip.start < inserted.chip.end) continue
      if (!placed && inserted.chip.start < chip.start) {
        next.push(inserted.chip)
        placed = true
      }
      next.push(chip)
    }
    if (!placed) next.push(inserted.chip)
    chipsByDraft.current.set(draftId, next)
    setIndex(0)
    write(inserted.text, inserted.cursor)
  }
  return {
    open, matches, dismiss, query: token?.query ?? "", rows, index: at, runtime: open ? runtime : null, loaded: catalog !== null,
    chips: reconciled,
    /** Keeps the chips true to the text when it changes. */
    edited: (before: string, after: string) => { setIndex(0); if (chips.length) chipsByDraft.current.set(draftId, shiftSkillChips(chips, before, after)) },
    /** The skills this draft sends with, in text order; a chip that no longer fits the focused agent is not sent. */
    selections: (id: string): SkillSelection[] => {
      const list = chipsByDraft.current.get(id)
      if (!list || list.length === 0) return []
      const out: SkillSelection[] = []
      for (let i = 0; i < list.length; i++) {
        const chip = list[i]!
        if (chip.invalid === null) out.push(chip.selection)
      }
      return out
    },
    take: (id: string): readonly SkillChip[] => { const taken = chipsByDraft.current.get(id) ?? EMPTY_CHIPS; chipsByDraft.current.delete(id); return taken },
    restore: (id: string, taken: readonly SkillChip[]) => { if (taken.length) chipsByDraft.current.set(id, taken) },
    /** Returns true when the key belonged to the open picker. */
    key: (event: { readonly key: string; readonly shiftKey: boolean; preventDefault(): void; stopPropagation?(): void }): boolean => {
      if (!open || !token) return false
      if (event.key === "Escape") { event.preventDefault(); event.stopPropagation?.(); dismiss(); return true }
      if (rows.length === 0) return false
      if (event.key === "ArrowDown") { event.preventDefault(); setIndex((at + 1) % rows.length); return true }
      if (event.key === "ArrowUp") { event.preventDefault(); setIndex((at - 1 + rows.length) % rows.length); return true }
      if ((event.key === "Enter" && !event.shiftKey) || event.key === "Tab") { event.preventDefault(); choose(rows[at]!); return true }
      return false
    },
    choose,
  }
}

export type SkillPicker = ReturnType<typeof useSkillPicker>

/** The list under the `$`; the text field keeps focus, and the keys go through the picker's `key`. Its code loads with the first `$`. */
export const SkillPickerMenu = memo(function SkillPickerMenu({ picker, phone = false }: { readonly picker: SkillPicker; readonly phone?: boolean }) {
  return picker.open ? <LoadedSkillPickerMenu picker={picker} phone={phone} /> : null
})

/** What the draft is bound to: the skills chosen from the picker, named by where they come from. */
export const SkillChips = memo(function SkillChips({ chips }: { readonly chips: readonly SkillChip[] }) {
  useProviderRegistry()
  if (chips.length === 0) return null
  return <div className="skill-chips" data-skill-chips>{chips.map(chip => <span key={`${chip.start}:${chip.selection.name}`} className="skill-chip" data-skill-chip={chip.selection.name} data-invalid={chip.invalid !== null} title={chip.invalid ?? undefined}>
    ${chip.selection.name}{chip.selection.source === "native" ? ` · From ${providerLabel(chip.selection.provider)}` : ""}{chip.invalid ? " · reselect" : ""}</span>)}</div>
})

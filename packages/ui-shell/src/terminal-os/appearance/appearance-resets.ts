// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Every reset of the appearance editor (a row, a node, everything, Reset look) and its Undo): a reset
// writes at once with no confirmation and leaves the one last-change row, whose Undo writes back exactly the values from before it.
import type { PersonDocValue, PersonDocWrite, PersonDocRecord, ResolvedPersonDoc } from "@chariox/terminal-domain"
import {
  buildCreateThemeWrites,
  buildDeleteThemeWrites,
  buildDuplicateThemeWrites,
  buildRenameThemeWrites,
  buildRestoreThemeWrites,
  buildSaveBuiltInAsNewThemeWrites,
} from "@chariox/terminal-domain/dist/person-doc/person-doc-themes.js"
import type { PersonDocJson } from "@chariox/kernel-client/person-doc"
import { lookKit } from "@chariox/terminal-os-model"

import type { LookHost } from "@chariox/ui-web-platform/look-host"
import { reportUiError } from "../ui-error.js"
import { activeTheme, activeThemeId, isBuiltInTheme, overrideWrites, overridesOf } from "./appearance-values.js"
import { setLastChange } from "./appearance-last.js"
import { tokenLabel } from "./token-rows.js"

const clock = (at: Date) => `${String(at.getHours()).padStart(2, "0")}:${String(at.getMinutes()).padStart(2, "0")}`

/** "Accent, Text size, Corners and 2 more". */
export function changedList(labels: readonly string[]): string {
  const count = labels.length
  if (count === 0) return ""
  if (count === 1) return labels[0]!
  if (count === 2) return `${labels[0]!}, ${labels[1]!}`
  if (count === 3) return `${labels[0]!}, ${labels[1]!}, ${labels[2]!}`
  return `${labels[0]!}, ${labels[1]!}, ${labels[2]!} and ${count - 3} more`
}

const write = (look: LookHost, values: readonly PersonDocValue[]) => look.document().then(document => document.set(values))
const writeOps = (look: LookHost, writes: readonly PersonDocWrite[]) => look.document().then(document => document.write(writes))

/** Clears the active theme's overrides of these tokens (those it has); nothing happens when it has none of them. */
export function resetTokens(look: LookHost, record: PersonDocRecord, names: readonly string[], title: string): void {
  const own = overridesOf(record)
  const theme = activeThemeId(record)
  const before: Record<string, string> = {}
  const clears: PersonDocValue[] = []
  const labels: string[] = []
  for (let i = 0; i < names.length; i += 1) {
    const name = names[i]!
    const prev = own[name]
    if (prev === undefined || Object.prototype.hasOwnProperty.call(before, name)) continue
    before[name] = prev
    clears.push({ path: `appearance.overrides.${theme}.${name}`, value: null })
    labels.push(tokenLabel(name))
  }
  if (clears.length === 0) return
  const done = write(look, clears)
  done.catch(error => reportUiError("appearance.reset", error))
  setLastChange(look, {
    title, what: changedList(labels), at: clock(new Date()),
    undo: () => write(look, overrideWrites(record, before)),
  })
}

/**
 * Reset look: the built-in default becomes active, its overrides are cleared and so is this device's device-only layer (the look host's
 * own path, as the keys take). Undo makes the earlier theme active again with the cleared overrides, and keeps the same layout fields on
 * this device with the values they showed.
 */
export function resetLook(look: LookHost, record: PersonDocRecord, themeId: string): void {
  const own = record.appearance.overrides[themeId]
  const active = record.appearance.active ?? null
  const kept: Array<{ readonly path: string; readonly value: PersonDocJson }> = []
  for (let i = 0; i < record.deviceOnly.length; i += 1) {
    const path = record.deviceOnly[i]!
    const firstDot = path.indexOf(".")
    const secondDot = firstDot >= 0 ? path.indexOf(".", firstDot + 1) : -1
    const kind = (secondDot >= 0 ? path.slice(firstDot + 1, secondDot) : "") as "desktop" | "phone"
    const field = secondDot >= 0 ? path.slice(secondDot + 1) : ""
    // A dock kept on this device holds its apps, as the device-only layer stores them.
    kept.push({ path, value: (field === "dock" ? record.layout[kind].dock.apps : record.layout[kind][field] ?? null) as PersonDocJson })
  }
  look.reset(themeId)
  const changed: string[] = []
  if (own) {
    for (const token in own) {
      if (Object.prototype.hasOwnProperty.call(own, token)) changed.push(tokenLabel(token))
    }
  }
  setLastChange(look, {
    title: "Reset look",
    what: changed.length > 0 || active === themeId ? changedList(changed) : "Theme",
    at: clock(new Date()),
    undo: async () => {
      const document = await look.document()
      const restore: PersonDocValue[] = [{ path: "appearance.active", value: active }]
      if (own) {
        for (const token in own) {
          if (Object.prototype.hasOwnProperty.call(own, token)) {
            restore.push({ path: `appearance.overrides.${themeId}.${token}`, value: own[token]! })
          }
        }
      }
      await document.set(restore)
      for (let i = 0; i < kept.length; i += 1) {
        const entry = kept[i]!
        await document.deviceOnly(entry.path, true)
        await document.set([entry])
      }
    },
  })
}

/** Undo of the last change: the row goes at once; a failed write is logged and the row does not come back (UI rule 1). */
export function undoLast(look: LookHost, undo: () => Promise<void>): void {
  setLastChange(look, null)
  undo().catch(error => reportUiError("appearance.undo", error))
}

export { isBuiltInTheme }

const EMPTY_WRITES: readonly PersonDocWrite[] = []

function clearOverridesFor(document: ResolvedPersonDoc, id: string): readonly PersonDocWrite[] {
  const own = document.appearance.overrides[id]
  if (!own) return EMPTY_WRITES
  const tokens = Object.keys(own)
  if (tokens.length === 0) return EMPTY_WRITES
  tokens.sort()
  const out: PersonDocWrite[] = new Array(tokens.length)
  for (let i = 0; i < tokens.length; i += 1) {
    out[i] = { path: `appearance.overrides.${id}.${tokens[i]!}`, value: null }
  }
  return out
}

/** Creates a new own theme from the current painted look and makes it active. */
export async function createThemeFromCurrent(look: LookHost, name: string, options: { readonly clearBuiltInOverrides?: boolean } = {}): Promise<string | null> {
  const trimmed = name.trim()
  if (!trimmed) return null
  let createdId = ""
  const document = await look.document()
  await document.write((current, { storedThemeIds }) => {
    const active = activeThemeId(current)
    const builtIn = isBuiltInTheme(active)
    const result = builtIn && options.clearBuiltInOverrides
      ? buildSaveBuiltInAsNewThemeWrites(current, { builtInId: active, name: trimmed, resolvedFrom: activeTheme(current), servicePrefixes: lookKit.services, reservedIds: storedThemeIds })
      : builtIn
        ? buildCreateThemeWrites(current, { name: trimmed, fromId: active, resolvedFrom: activeTheme(current), servicePrefixes: lookKit.services, reservedIds: storedThemeIds })
        : Object.hasOwn(current.themes, active)
          ? buildCreateThemeWrites(current, { name: trimmed, fromId: active, servicePrefixes: lookKit.services, reservedIds: storedThemeIds })
          : buildCreateThemeWrites(current, { name: trimmed, resolvedFrom: activeTheme(current), servicePrefixes: lookKit.services, reservedIds: storedThemeIds })
    if (!result.ok) return []
    createdId = result.id
    return [...result.writes, ...clearOverridesFor(current, result.id)]
  })
  if (createdId) setLastChange(look, null)
  return createdId || null
}

/** Renames an own theme in place without changing its id or token values. */
export async function renameOwnTheme(look: LookHost, id: string, name: string): Promise<boolean> {
  const trimmed = name.trim()
  if (!trimmed) return false
  let renamed = false
  const document = await look.document()
  await document.write(current => {
    const result = buildRenameThemeWrites(current, { id, name: trimmed })
    if (!result.ok) return []
    renamed = true
    return result.writes
  })
  return renamed
}

/** Duplicates an own theme (including its active overrides and assets) and activates the copy. */
export async function duplicateOwnTheme(look: LookHost, sourceId: string): Promise<string | null> {
  let createdId = ""
  const document = await look.document()
  await document.write((current, { storedThemeIds }) => {
    const source = current.themes[sourceId]
    if (!source) return []
    const result = buildDuplicateThemeWrites(current, { fromId: sourceId, name: `${source.name ?? sourceId} copy`, servicePrefixes: lookKit.services, reservedIds: storedThemeIds })
    if (!result.ok) return []
    createdId = result.id
    return [...result.writes, ...clearOverridesFor(current, result.id)]
  })
  if (createdId) setLastChange(look, null)
  return createdId || null
}

/** Deletes an own theme via add-wins CRDT remove and leaves a single-row Undo handle that resurrects it with its assets. */
export function deleteOwnTheme(look: LookHost, record: PersonDocRecord, id: string): void {
  const deleted = buildDeleteThemeWrites(record, { id })
  if (!deleted.ok) return
  writeOps(look, deleted.writes).catch(error => reportUiError("appearance.delete-theme", error))
  setLastChange(look, {
    title: `Deleted ${deleted.snapshot.name}`,
    what: "Own theme",
    at: clock(new Date()),
    undo: () => writeOps(look, buildRestoreThemeWrites(deleted.snapshot)),
  })
}

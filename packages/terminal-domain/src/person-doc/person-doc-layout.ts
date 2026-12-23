// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What a layout choice writes to the person document: the dock and the agents panel of one device kind's
// section. Dock order is one position key per app, so a move writes only the moved app's key and two devices moving different apps both
// keep their moves. A section with no dock app yet shows the default dock at its default keys (person-dock-position.ts); the first change
// adds those apps without writing their keys, then makes the change, so two devices making their first changes at once keep both too.
import { personDocPositionBetween, type PersonDocDevice, type PersonDocJson, type ResolvedPersonDoc } from "@chariox/kernel-client/person-doc"

import type { PersonDocWrite } from "./person-doc-copy.js"

export type { PersonDocDevice }

/**
 * One change of a layout section. `shown` is the dock's kept apps in the order the person saw them when they changed it, and `positions`
 * the key each sat at (its own, or its default key).
 */
export type PersonLayoutChange =
  | { readonly kind: "dock-keep"; readonly device: PersonDocDevice; readonly app: string; readonly index: number; readonly shown: readonly string[]; readonly positions: Readonly<Record<string, string>> }
  | { readonly kind: "dock-remove"; readonly device: PersonDocDevice; readonly app: string; readonly shown: readonly string[] }
  | { readonly kind: "field"; readonly device: PersonDocDevice; readonly field: string; readonly value: PersonDocJson }

const dockApp = (device: PersonDocDevice, app: string) => `layout.${device}.dock.apps.${app}`

function hasAnyOwnKey(record: Readonly<Record<string, unknown>>): boolean {
  for (const key in record) {
    if (Object.prototype.hasOwnProperty.call(record, key)) return true
  }
  return false
}

export function personLayoutWrites(document: ResolvedPersonDoc, change: PersonLayoutChange): readonly PersonDocWrite[] {
  const { device } = change
  if (change.kind === "field") return [{ path: `layout.${device}.${change.field}`, value: change.value }]
  const held = document.layout[device].dock.apps
  const fresh = !hasAnyOwnKey(held)
  const writes: PersonDocWrite[] = []
  if (fresh) {
    for (let i = 0; i < change.shown.length; i += 1) {
      writes.push({ op: "add", path: dockApp(device, change.shown[i]!) })
    }
  }
  if (change.kind === "dock-remove") {
    writes.push({ op: "remove", path: dockApp(device, change.app) })
    return writes
  }
  const rest: string[] = []
  let shownHasApp = false
  for (let i = 0; i < change.shown.length; i += 1) {
    const app = change.shown[i]!
    if (app === change.app) shownHasApp = true
    else rest.push(app)
  }
  const at = Math.max(0, Math.min(change.index, rest.length))
  // The nearest neighbours with a key; an app shown without one (kept elsewhere without a position) is passed over.
  let before: string | undefined
  for (let i = at - 1; i >= 0; i -= 1) {
    const position = change.positions[rest[i]!]
    if (position !== undefined) { before = position; break }
  }
  let after: string | undefined
  for (let i = at; i < rest.length; i += 1) {
    const position = change.positions[rest[i]!]
    if (position !== undefined) { after = position; break }
  }
  // Two devices that moved apps into one gap at once can leave neighbours with equal keys: the shown order is written out again.
  if (before !== undefined && after !== undefined && before >= after) {
    let position: string | undefined
    for (let i = 0; i < at; i += 1) {
      const appPath = dockApp(device, rest[i]!)
      position = personDocPositionBetween(position)
      writes.push({ op: "add", path: appPath }, { path: `${appPath}.position`, value: position })
    }
    const targetPath = dockApp(device, change.app)
    position = personDocPositionBetween(position)
    writes.push({ op: "add", path: targetPath }, { path: `${targetPath}.position`, value: position })
    for (let i = at; i < rest.length; i += 1) {
      const appPath = dockApp(device, rest[i]!)
      position = personDocPositionBetween(position)
      writes.push({ op: "add", path: appPath }, { path: `${appPath}.position`, value: position })
    }
    return writes
  }
  const kept = fresh ? shownHasApp : held[change.app] !== undefined
  const appPath = dockApp(device, change.app)
  if (!kept) writes.push({ op: "add", path: appPath })
  writes.push({ path: `${appPath}.position`, value: personDocPositionBetween(before, after) })
  return writes
}

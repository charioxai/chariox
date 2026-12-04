import { personDocReferencedHash } from "./person-doc-assets.js"
import type { PersonDocEntry } from "./person-doc-entry.js"
import type { PersonDocJson } from "./person-doc-json.js"
import { mergePersonDocEntries } from "./person-doc-merge.js"
import {
  personDocElement,
  personDocTarget,
  type PersonDocDevice,
  type PersonDocTarget,
} from "./person-doc-paths.js"
import { personDocStampKey } from "./person-doc-stamp.js"

export type PersonDocValues = Readonly<Record<string, PersonDocJson>>

export interface ResolvedPersonDocTheme {
  readonly name?: string
  readonly base?: string
  readonly tokens: {
    readonly global: PersonDocValues
    readonly services: Readonly<Record<string, PersonDocValues>>
  }
  // The theme's files by name: fonts `{family, file, weight?}`, cursors `{file, hotspot}`, tiles a reference per app.
  readonly assets: {
    readonly fonts: PersonDocValues
    readonly cursors: PersonDocValues
    readonly tiles: PersonDocValues
  }
}

export interface ResolvedPersonDocDock {
  readonly apps: Readonly<Record<string, { readonly position?: string }>>
}

export interface ResolvedPersonDocLayout {
  readonly [field: string]: PersonDocJson | ResolvedPersonDocDock
  readonly dock: ResolvedPersonDocDock
}

export interface ResolvedPersonDoc {
  readonly themes: Readonly<Record<string, ResolvedPersonDocTheme>>
  readonly appearance: {
    readonly active?: string
    readonly overrides: Readonly<Record<string, PersonDocValues>>
  }
  readonly layout: Readonly<Record<PersonDocDevice, ResolvedPersonDocLayout>>
}

interface Presence {
  // Any target under the element; it names the theme or the dock app.
  readonly target: PersonDocTarget
  readonly adds: Set<string>
  readonly removed: Set<string>
}

// The document every copy shows for these entries. Cleared values and
// removed set elements (with their values) are left out.
export function resolvePersonDoc(entries: readonly PersonDocEntry[]): ResolvedPersonDoc {
  const newest = new Map<string, { readonly target: PersonDocTarget; readonly value: PersonDocJson }>()
  const presence = new Map<string, Presence>()
  const presenceOf = (element: string, target: PersonDocTarget): Presence => {
    let found = presence.get(element)
    if (found === undefined) {
      found = { target, adds: new Set(), removed: new Set() }
      presence.set(element, found)
    }
    return found
  }
  for (const entry of mergePersonDocEntries(entries, [])) {
    const target = personDocTarget(entry.path, entry.op)
    if (target === null) {
      throw new Error(`person document entry "${entry.path}" (${entry.op}) was not validated`)
    }
    const element = personDocElement(target)
    if (entry.op === "set") newest.set(entry.path, { target, value: entry.value })
    if (element === null) continue
    if (entry.op === "remove") {
      for (const seen of entry.seen) presenceOf(element, target).removed.add(personDocStampKey(seen))
    } else {
      presenceOf(element, target).adds.add(personDocStampKey(entry.stamp))
    }
  }
  const existing = [...presence.values()]
    .filter(({ adds, removed }) => [...adds].some(stamp => !removed.has(stamp)))
    .map(({ target }) => target)
  return buildDocument(existing, newest.values())
}

function buildDocument(
  existing: readonly PersonDocTarget[],
  values: Iterable<{ readonly target: PersonDocTarget; readonly value: PersonDocJson }>,
): ResolvedPersonDoc {
  const themes = new Map<string, ThemeDraft>()
  const overrides = new Map<string, Map<string, PersonDocJson>>()
  const layout = { desktop: layoutDraft(), phone: layoutDraft() }
  let active: string | undefined
  for (const target of existing) {
    if ("theme" in target) themes.set(target.theme, themeDraft())
    if ("app" in target) layout[target.device].apps.set(target.app, {})
  }
  for (const { target, value } of values) {
    if (value === null) continue
    switch (target.kind) {
      case "theme-name":
      case "theme-base":
      case "theme-token":
      case "theme-asset": {
        const theme = themes.get(target.theme)
        if (theme === undefined) break
        if (target.kind === "theme-asset") {
          theme.assets[target.asset].set(target.name, value)
        } else if (target.kind === "theme-token") {
          const tokens = target.service === null ? theme.global : mapIn(theme.services, target.service)
          tokens.set(target.token, value)
        } else if (target.kind === "theme-name") {
          theme.name = value as string
        } else {
          theme.base = value as string
        }
        break
      }
      case "active":
        active = value as string
        break
      case "override":
        mapIn(overrides, target.theme).set(target.token, value)
        break
      case "dock-position": {
        const app = layout[target.device].apps.get(target.app)
        if (app !== undefined) app.position = value as string
        break
      }
      case "layout-field":
        layout[target.device].fields.set(target.field, value)
        break
      case "theme":
      case "dock-app":
        break
    }
  }
  return {
    themes: Object.fromEntries([...themes].map(([id, theme]) => [id, finishTheme(theme)])),
    appearance: {
      ...(active === undefined ? {} : { active }),
      overrides: Object.fromEntries([...overrides].map(([theme, tokens]) => [theme, Object.fromEntries(tokens)])),
    },
    layout: { desktop: finishLayout(layout.desktop), phone: finishLayout(layout.phone) },
  }
}

interface ThemeDraft {
  name?: string
  base?: string
  readonly global: Map<string, PersonDocJson>
  readonly services: Map<string, Map<string, PersonDocJson>>
  readonly assets: Readonly<Record<"fonts" | "cursors" | "tiles", Map<string, PersonDocJson>>>
}

interface LayoutDraft {
  readonly fields: Map<string, PersonDocJson>
  readonly apps: Map<string, { position?: string }>
}

function themeDraft(): ThemeDraft {
  return { global: new Map(), services: new Map(), assets: { fonts: new Map(), cursors: new Map(), tiles: new Map() } }
}

function layoutDraft(): LayoutDraft {
  return { fields: new Map(), apps: new Map() }
}

function mapIn<V>(outer: Map<string, Map<string, V>>, key: string): Map<string, V> {
  let inner = outer.get(key)
  if (inner === undefined) {
    inner = new Map()
    outer.set(key, inner)
  }
  return inner
}

// Object.fromEntries defines own properties, so ids like "__proto__" stay data.
function finishTheme(theme: ThemeDraft): ResolvedPersonDocTheme {
  return {
    ...(theme.name === undefined ? {} : { name: theme.name }),
    ...(theme.base === undefined ? {} : { base: theme.base }),
    tokens: {
      global: Object.fromEntries(theme.global),
      services: Object.fromEntries([...theme.services].map(([service, tokens]) => [service, Object.fromEntries(tokens)])),
    },
    assets: {
      fonts: Object.fromEntries(theme.assets.fonts),
      cursors: Object.fromEntries(theme.assets.cursors),
      tiles: Object.fromEntries(theme.assets.tiles),
    },
  }
}

function finishLayout(layout: LayoutDraft): ResolvedPersonDocLayout {
  return {
    ...Object.fromEntries(layout.fields),
    dock: { apps: Object.fromEntries(layout.apps) },
  }
}

// The sha256 of every file this document refers to, sorted: its themes' image tokens and files, and the image
// overrides. A client holds the active theme's; a kernel holds all of them and names the ones it lacks in
// `PersonDocSynced.missing`.
export function personDocAssetHashes(document: ResolvedPersonDoc): string[] {
  const values: PersonDocJson[] = []
  for (const theme of Object.values(document.themes)) {
    values.push(...Object.values(theme.tokens.global))
    for (const tokens of Object.values(theme.tokens.services)) values.push(...Object.values(tokens))
    for (const files of Object.values(theme.assets)) values.push(...Object.values(files))
  }
  for (const tokens of Object.values(document.appearance.overrides)) values.push(...Object.values(tokens))
  const hashes = new Set<string>()
  for (const value of values) {
    const hash = personDocReferencedHash(value)
    if (hash !== null) hashes.add(hash)
  }
  return [...hashes].sort()
}

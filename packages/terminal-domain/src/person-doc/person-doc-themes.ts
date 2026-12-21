// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared own-theme person-document model (PROPOSALS.md B3a rev 4): pure write-spec builders for creating, saving built-ins as new themes,
// renaming, duplicating, deleting (+ Undo resurrection via add-wins set semantics), and importing own themes. Loaded lazily via deep import
// (`@chariox/terminal-domain/dist/person-doc/person-doc-themes.js`) so zero bytes enter the web cold load.
import type { PersonDocJson, ResolvedPersonDoc, ResolvedPersonDocTheme } from "@chariox/kernel-client/person-doc"

import type { PersonDocWrite } from "./person-doc-copy.js"

export const BUILT_IN_THEME_ORDER = [
  "original",
  "neutral",
  "catppuccin-latte",
  "catppuccin-mocha",
  "tokyonight",
  "gruvbox",
  "nord",
  "dracula",
] as const

export type BuiltInThemeId = (typeof BUILT_IN_THEME_ORDER)[number]

/** Reserved read-only built-in theme ids matching `@chariox/terminal-os-model`. */
export const BUILT_IN_THEME_IDS: ReadonlySet<string> = new Set(BUILT_IN_THEME_ORDER)

export function isBuiltInThemeId(id: string): id is BuiltInThemeId {
  return BUILT_IN_THEME_IDS.has(id)
}

export type ThemeBase = "light" | "dark"

export type ThemeTokensInput = {
  readonly global?: Readonly<Record<string, PersonDocJson>>
  readonly services?: Readonly<Record<string, Readonly<Record<string, PersonDocJson>> | undefined>>
}

/**
 * Asset slots on a theme: either direct refs (`background: { sha256, size, type }`) or grouped refs
 * (`fonts`, `cursors`, `tiles`: `{ [name]: { sha256, size, type } }`).
 */
export type ThemeAssetsInput = Readonly<Record<string, PersonDocJson | Readonly<Record<string, PersonDocJson>> | undefined>>

export interface ThemeSource {
  readonly base: ThemeBase
  readonly tokens?: ThemeTokensInput
  readonly assets?: ThemeAssetsInput
}

export interface ImportThemeInput extends ThemeSource {
  readonly id?: string
  readonly name: string
}

export interface DeletedThemeSnapshot {
  readonly id: string
  readonly name: string
  readonly wasActive: boolean
  readonly previousActive: string | undefined
}

export type ThemeWriteErrorCode =
  | "built_in_read_only"
  | "theme_not_found"
  | "not_built_in"
  | "empty_name"
  | "invalid_source"

export type ThemeWriteFailure = {
  readonly ok: false
  readonly code: ThemeWriteErrorCode
  readonly reason: string
}

export type ThemeWriteResult<T> = ({ readonly ok: true } & T) | ThemeWriteFailure

export interface CreatedThemeWrites {
  readonly id: string
  readonly name: string
  readonly writes: readonly PersonDocWrite[]
}

export interface RenamedThemeWrites {
  readonly id: string
  readonly name: string
  readonly writes: readonly PersonDocWrite[]
}

export interface DeletedThemeWrites {
  readonly writes: readonly PersonDocWrite[]
  readonly snapshot: DeletedThemeSnapshot
}

export interface CreateThemeInput {
  readonly name: string
  readonly fromId?: string
  readonly resolvedFrom?: ThemeSource
  readonly servicePrefixes?: Readonly<Record<string, string>>
  readonly reservedIds?: Iterable<string>
}

export interface SaveBuiltInAsNewThemeInput {
  readonly builtInId: string
  readonly name: string
  readonly resolvedFrom: ThemeSource
  readonly servicePrefixes?: Readonly<Record<string, string>>
  readonly reservedIds?: Iterable<string>
}

export interface RenameThemeInput {
  readonly id: string
  readonly name: string
}

export interface DuplicateThemeInput {
  readonly fromId: string
  readonly name: string
  readonly resolvedFrom?: ThemeSource
  readonly servicePrefixes?: Readonly<Record<string, string>>
  readonly reservedIds?: Iterable<string>
}

export interface DeleteThemeInput {
  readonly id: string
  readonly fallbackId?: string
}

const SEGMENT = /^[A-Za-z0-9_-]+$/
const MAX_SLUG_LENGTH = 48
const FALLBACK_SLUG = "theme"
const DEFAULT_SERVICE_PREFIXES: Readonly<Record<string, string>> = {
  panes: "pane-",
  "agent-pane": "ap-",
}

type ThemeWithOptionalAssets = ResolvedPersonDocTheme & { readonly assets?: ThemeAssetsInput }

/** Stable card order for own themes (UI rule 4): deterministic by id, never re-sorted on edit or sync. */
export function ownThemeIds(doc: ResolvedPersonDoc): readonly string[] {
  return Object.keys(doc.themes).filter(id => !isBuiltInThemeId(id)).sort()
}

/** Default built-in fallback for a theme's light or dark base scheme. */
export function defaultBuiltInForBase(base: string | undefined): BuiltInThemeId {
  return base === "dark" ? "catppuccin-mocha" : "original"
}

/**
 * Generates a unique, segment-safe slug id for an own theme: NFKD diacritic strip, lowercase ASCII `[a-z0-9-]`,
 * collapsed/trimmed dashes, 48-char cap, fallback `"theme"`, and `-2`, `-3`, … suffixes on collision with
 * `BUILT_IN_THEME_IDS` or `existingIds`.
 */
function themeSlugIdWithTaken(name: string, taken: ReadonlySet<string>): string {
  const cleaned = name
    .trim()
    .normalize("NFKD")
    .replace(/\p{M}+/gu, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
  const base = cleaned.slice(0, MAX_SLUG_LENGTH).replace(/-+$/g, "") || FALLBACK_SLUG

  if (!taken.has(base)) return base
  for (let suffixNumber = 2; ; suffixNumber += 1) {
    const suffix = `-${suffixNumber}`
    const maxPrefix = Math.max(1, MAX_SLUG_LENGTH - suffix.length)
    const prefix = base.slice(0, maxPrefix).replace(/-+$/g, "") || FALLBACK_SLUG
    const candidate = `${prefix}${suffix}`
    if (!taken.has(candidate)) return candidate
  }
}

export function themeSlugId(name: string, existingIds: Iterable<string> = []): string {
  const taken = new Set<string>(BUILT_IN_THEME_IDS)
  for (const existing of existingIds) taken.add(existing)
  return themeSlugIdWithTaken(name, taken)
}

export function buildCreateThemeWrites(doc: ResolvedPersonDoc, input: CreateThemeInput): ThemeWriteResult<CreatedThemeWrites> {
  const name = input.name.trim()
  if (name.length === 0) return fail("empty_name", "Theme name cannot be empty.")

  const source = resolveThemeSource(doc, input.fromId, input.resolvedFrom)
  if (!source.ok) return source

  const taken = new Set<string>(BUILT_IN_THEME_IDS)
  for (const existing in doc.themes) {
    if (Object.hasOwn(doc.themes, existing)) taken.add(existing)
  }
  if (input.reservedIds) {
    for (const reserved of input.reservedIds) taken.add(reserved)
  }
  const id = themeSlugIdWithTaken(name, taken)
  const overrides = input.fromId !== undefined ? doc.appearance.overrides[input.fromId] : undefined
  const writes = assembleThemeWrites(id, name, source.source, overrides, input.servicePrefixes ?? DEFAULT_SERVICE_PREFIXES)
  if (!writes.ok) return writes
  return { ok: true, id, name, writes: writes.writes }
}

export function buildSaveBuiltInAsNewThemeWrites(
  doc: ResolvedPersonDoc,
  input: SaveBuiltInAsNewThemeInput,
): ThemeWriteResult<CreatedThemeWrites> {
  if (!isBuiltInThemeId(input.builtInId)) {
    return fail("not_built_in", `"${input.builtInId}" is not a built-in theme.`)
  }
  const created = buildCreateThemeWrites(doc, {
    name: input.name,
    fromId: input.builtInId,
    resolvedFrom: input.resolvedFrom,
    ...(input.servicePrefixes === undefined ? {} : { servicePrefixes: input.servicePrefixes }),
    ...(input.reservedIds === undefined ? {} : { reservedIds: input.reservedIds }),
  })
  if (!created.ok) return created

  const overrides = doc.appearance.overrides[input.builtInId]
  if (!overrides) return created
  const clearWrites: PersonDocWrite[] = []
  for (const token of Object.keys(overrides).sort()) {
    if (!SEGMENT.test(token)) continue
    clearWrites.push({ path: `appearance.overrides.${input.builtInId}.${token}`, value: null })
  }
  if (clearWrites.length === 0) return created
  return { ok: true, id: created.id, name: created.name, writes: [...created.writes, ...clearWrites] }
}

export function buildRenameThemeWrites(doc: ResolvedPersonDoc, input: RenameThemeInput): ThemeWriteResult<RenamedThemeWrites> {
  if (isBuiltInThemeId(input.id)) {
    return fail("built_in_read_only", `Built-in theme "${input.id}" is read-only and cannot be renamed.`)
  }
  if (!Object.hasOwn(doc.themes, input.id)) {
    return fail("theme_not_found", `Own theme "${input.id}" does not exist.`)
  }
  const name = input.name.trim()
  if (name.length === 0) return fail("empty_name", "Theme name cannot be empty.")
  return { ok: true, id: input.id, name, writes: [{ path: `themes.${input.id}.name`, value: name }] }
}

export function buildDuplicateThemeWrites(
  doc: ResolvedPersonDoc,
  input: DuplicateThemeInput,
): ThemeWriteResult<CreatedThemeWrites> {
  if (isBuiltInThemeId(input.fromId)) {
    return fail("built_in_read_only", `Built-in theme "${input.fromId}" is read-only; save it as a new theme instead.`)
  }
  if (!Object.hasOwn(doc.themes, input.fromId)) {
    return fail("theme_not_found", `Own theme "${input.fromId}" does not exist.`)
  }
  return buildCreateThemeWrites(doc, {
    name: input.name,
    fromId: input.fromId,
    ...(input.resolvedFrom === undefined ? {} : { resolvedFrom: input.resolvedFrom }),
    ...(input.servicePrefixes === undefined ? {} : { servicePrefixes: input.servicePrefixes }),
    ...(input.reservedIds === undefined ? {} : { reservedIds: input.reservedIds }),
  })
}

export function buildDeleteThemeWrites(doc: ResolvedPersonDoc, input: DeleteThemeInput): ThemeWriteResult<DeletedThemeWrites> {
  if (isBuiltInThemeId(input.id)) {
    return fail("built_in_read_only", `Built-in theme "${input.id}" is read-only and cannot be deleted.`)
  }
  if (!Object.hasOwn(doc.themes, input.id)) {
    return fail("theme_not_found", `Own theme "${input.id}" does not exist.`)
  }
  const theme = doc.themes[input.id]!
  const previousActive = doc.appearance.active
  const wasActive = previousActive === input.id
  const snapshot: DeletedThemeSnapshot = {
    id: input.id,
    name: theme.name ?? input.id,
    wasActive,
    previousActive,
  }
  const writes: PersonDocWrite[] = [{ op: "remove", path: `themes.${input.id}` }]
  if (wasActive) {
    const candidate = input.fallbackId
    const nextActive =
      candidate !== undefined && candidate !== input.id && (isBuiltInThemeId(candidate) || Object.hasOwn(doc.themes, candidate))
        ? candidate
        : defaultBuiltInForBase(theme.base)
    writes.push({ path: "appearance.active", value: nextActive })
  }
  return { ok: true, writes, snapshot }
}

/** Undo for Delete: emits `op: "add"` (fresh HLC stamp beats the delete tombstone under add-wins semantics). */
export function buildRestoreThemeWrites(snapshot: DeletedThemeSnapshot): readonly PersonDocWrite[] {
  const writes: PersonDocWrite[] = [{ op: "add", path: `themes.${snapshot.id}` }]
  if (snapshot.wasActive) writes.push({ path: "appearance.active", value: snapshot.id })
  return writes
}

export function buildImportThemeWrites(doc: ResolvedPersonDoc, themeDoc: ImportThemeInput): ThemeWriteResult<CreatedThemeWrites> {
  const name = themeDoc.name.trim()
  if (name.length === 0) return fail("empty_name", "Imported theme name cannot be empty.")
  if (!isThemeBase(themeDoc.base)) {
    return fail("invalid_source", `Theme base must be "light" or "dark", not ${JSON.stringify(themeDoc.base)}.`)
  }
  const slugSeed = themeDoc.id !== undefined && themeDoc.id.trim().length > 0 ? themeDoc.id : name
  const id = themeSlugId(slugSeed, Object.keys(doc.themes))
  const writes = assembleThemeWrites(id, name, themeDoc, undefined, DEFAULT_SERVICE_PREFIXES)
  if (!writes.ok) return writes
  return { ok: true, id, name, writes: writes.writes }
}

function fail(code: ThemeWriteErrorCode, reason: string): ThemeWriteFailure {
  return { ok: false, code, reason }
}

function isThemeBase(value: unknown): value is ThemeBase {
  return value === "light" || value === "dark"
}

function resolveThemeSource(
  doc: ResolvedPersonDoc,
  fromId: string | undefined,
  resolvedFrom: ThemeSource | undefined,
): ThemeWriteResult<{ readonly source: ThemeSource }> {
  if (resolvedFrom !== undefined) {
    if (!isThemeBase(resolvedFrom.base)) {
      return fail("invalid_source", `Source theme base must be "light" or "dark", not ${JSON.stringify(resolvedFrom.base)}.`)
    }
    return { ok: true, source: resolvedFrom }
  }
  if (fromId === undefined) return fail("invalid_source", "Provide either an own theme id or resolved source theme.")
  if (isBuiltInThemeId(fromId)) {
    return fail("invalid_source", `Built-in theme "${fromId}" requires resolvedFrom definitions when creating a new theme.`)
  }
  if (!Object.hasOwn(doc.themes, fromId)) {
    return fail("theme_not_found", `Own theme "${fromId}" does not exist.`)
  }
  const own = doc.themes[fromId] as ThemeWithOptionalAssets
  if (!isThemeBase(own.base)) {
    return fail("invalid_source", `Own theme "${fromId}" has an invalid base ${JSON.stringify(own.base)}.`)
  }
  return {
    ok: true,
    source: {
      base: own.base,
      tokens: own.tokens,
      ...(own.assets === undefined ? {} : { assets: own.assets }),
    },
  }
}

function assembleThemeWrites(
  id: string,
  name: string,
  source: ThemeSource,
  overrides: Readonly<Record<string, PersonDocJson>> | undefined,
  servicePrefixes: Readonly<Record<string, string>>,
): ThemeWriteResult<{ readonly writes: readonly PersonDocWrite[] }> {
  const globalTokens: Record<string, PersonDocJson> = {}
  const serviceTokens: Record<string, Record<string, PersonDocJson>> = {}

  const sourceGlobal = source.tokens?.global
  if (sourceGlobal) {
    for (const token in sourceGlobal) {
      if (!Object.hasOwn(sourceGlobal, token)) continue
      const value = sourceGlobal[token]
      if (value === null || value === undefined) continue
      globalTokens[token] = cloneJson(value)
    }
  }
  const sourceServices = source.tokens?.services
  if (sourceServices) {
    for (const service in sourceServices) {
      if (!Object.hasOwn(sourceServices, service)) continue
      const values = sourceServices[service]
      if (!values) continue
      let target = serviceTokens[service]
      for (const token in values) {
        if (!Object.hasOwn(values, token)) continue
        const value = values[token]
        if (value === null || value === undefined) continue
        if (!target) {
          target = {}
          serviceTokens[service] = target
        }
        target[token] = cloneJson(value)
      }
    }
  }

  if (overrides) {
    const prefixServices: string[] = []
    const prefixStrings: string[] = []
    for (const service in servicePrefixes) {
      if (!Object.hasOwn(servicePrefixes, service)) continue
      prefixServices.push(service)
      prefixStrings.push(servicePrefixes[service]!)
    }
    for (const overrideKey in overrides) {
      if (!Object.hasOwn(overrides, overrideKey)) continue
      const overrideValue = overrides[overrideKey]
      if (overrideValue === null || overrideValue === undefined) continue
      let matchedService: string | undefined
      let matchedPrefixLength = 0
      for (let i = 0; i < prefixStrings.length; i += 1) {
        const prefix = prefixStrings[i]!
        if (overrideKey.length > prefix.length && overrideKey.startsWith(prefix)) {
          matchedService = prefixServices[i]!
          matchedPrefixLength = prefix.length
          break
        }
      }
      if (matchedService !== undefined) {
        ;(serviceTokens[matchedService] ??= {})[overrideKey.slice(matchedPrefixLength)] = cloneJson(overrideValue)
      } else {
        globalTokens[overrideKey] = cloneJson(overrideValue)
      }
    }
  }

  const writes: PersonDocWrite[] = [
    { op: "add", path: `themes.${id}` },
    { path: `themes.${id}.name`, value: name },
    { path: `themes.${id}.base`, value: source.base },
  ]

  for (const token of Object.keys(globalTokens).sort()) {
    if (!SEGMENT.test(token)) return fail("invalid_source", `Invalid global token segment "${token}".`)
    writes.push({ path: `themes.${id}.tokens.global.${token}`, value: globalTokens[token]! })
  }

  for (const service of Object.keys(serviceTokens).sort()) {
    if (!SEGMENT.test(service)) return fail("invalid_source", `Invalid service segment "${service}".`)
    const tokens = serviceTokens[service]!
    for (const token of Object.keys(tokens).sort()) {
      if (!SEGMENT.test(token)) return fail("invalid_source", `Invalid token segment "${token}" in service "${service}".`)
      writes.push({ path: `themes.${id}.tokens.services.${service}.${token}`, value: tokens[token]! })
    }
  }

  if (source.assets) {
    for (const kind of Object.keys(source.assets).sort()) {
      const slot = source.assets[kind]
      if (slot === undefined || slot === null) continue
      if (!SEGMENT.test(kind)) return fail("invalid_source", `Invalid asset group segment "${kind}".`)
      if (isAssetRef(slot)) {
        writes.push({ path: `themes.${id}.assets.${kind}`, value: cloneJson(slot) })
      } else if (isPlainObject(slot)) {
        for (const assetName of Object.keys(slot).sort()) {
          const assetValue = slot[assetName]
          if (assetValue === undefined || assetValue === null) continue
          if (!SEGMENT.test(assetName)) return fail("invalid_source", `Invalid asset segment "${assetName}" in "${kind}".`)
          writes.push({ path: `themes.${id}.assets.${kind}.${assetName}`, value: cloneJson(assetValue) })
        }
      } else {
        writes.push({ path: `themes.${id}.assets.${kind}`, value: cloneJson(slot) })
      }
    }
  }

  writes.push({ path: "appearance.active", value: id })
  return { ok: true, writes }
}

function isPlainObject(value: unknown): value is Readonly<Record<string, PersonDocJson>> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function isAssetRef(value: unknown): value is Readonly<Record<string, PersonDocJson>> {
  return isPlainObject(value) && typeof value.sha256 === "string"
}

function cloneJson(value: PersonDocJson): PersonDocJson {
  if (value === null || typeof value !== "object") return value
  if (Array.isArray(value)) return value.map(cloneJson)
  const record = value as Readonly<Record<string, PersonDocJson>>
  const copy: Record<string, PersonDocJson> = {}
  for (const key in record) {
    if (Object.hasOwn(record, key)) copy[key] = cloneJson(record[key]!)
  }
  return copy
}

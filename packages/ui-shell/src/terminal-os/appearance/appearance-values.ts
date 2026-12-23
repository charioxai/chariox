// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The active theme of a person document as the appearance editor reads it: the theme (built-in, or one of the person's own) with the
// person's overrides over it, and what each token's row shows. Loaded with Customize, Export and Import, never on the first load.
import type { PersonDocValue, ResolvedPersonDoc } from "@chariox/terminal-domain"
import { lookKit, type ServiceId, type ThemeDocument, type Token } from "@chariox/terminal-os-model"
import { ownTheme } from "@chariox/terminal-os-model/dist/person-look-document.js"
import { tokenValueFits } from "@chariox/terminal-os-model/dist/tokens/token-value.js"

const builtInThemesById = new Map<string, ThemeDocument>(lookKit.themes.map(theme => [theme.id, theme]))
const defaultBuiltInTheme = builtInThemesById.get(lookKit.defaultThemeId)!
const EMPTY_FOLLOWS: readonly string[] = []

function cloneServices(
  services: Partial<Record<ServiceId, Readonly<Record<string, string>>>> | undefined,
): Partial<Record<ServiceId, Record<string, string>>> {
  const out: Partial<Record<ServiceId, Record<string, string>>> = {}
  if (!services) return out
  for (const id in services) {
    if (!Object.prototype.hasOwnProperty.call(services, id)) continue
    const values = services[id as ServiceId]
    if (values) out[id as ServiceId] = { ...values }
  }
  return out
}

export const activeThemeId = (document: ResolvedPersonDoc): string => document.appearance.active ?? lookKit.defaultThemeId

/** The active theme without the person's overrides; the default theme when the active one is gone from the document. */
export function activeTheme(document: ResolvedPersonDoc): ThemeDocument {
  const id = activeThemeId(document)
  return builtInThemesById.get(id) ?? ownTheme(id, document.themes[id], lookKit) ?? defaultBuiltInTheme
}

/** The person's overrides of the active theme that name a token and fit its type: what Customize counts and Reset clears. */
export function overridesOf(document: ResolvedPersonDoc): Readonly<Record<string, string>> {
  const own = document.appearance.overrides[activeThemeId(document)]
  const out: Record<string, string> = {}
  if (!own) return out
  for (const name in own) {
    if (!Object.prototype.hasOwnProperty.call(own, name)) continue
    const value = own[name]
    const token = lookKit.tokenByName(name)
    if (token !== undefined && tokenValueFits(token, value)) out[name] = value as string
  }
  return out
}

/** A token's value in a theme document, as the theme itself gives it (without the registry's default). */
function themeValue(theme: ThemeDocument, token: Token): string | undefined {
  return token.service === null ? theme.tokens.global?.[token.name] : theme.tokens.services?.[token.service]?.[token.name.slice(lookKit.services[token.service].length)]
}

/** The active theme with the person's overrides: what the shell paints, and what Export writes. */
export function paintedTheme(document: ResolvedPersonDoc): ThemeDocument {
  const theme = activeTheme(document)
  const global: Record<string, string> = { ...theme.tokens.global }
  const byService = cloneServices(theme.tokens.services)
  const own = document.appearance.overrides[activeThemeId(document)]
  if (own) {
    for (const name in own) {
      if (!Object.prototype.hasOwnProperty.call(own, name)) continue
      const value = own[name]
      const token = lookKit.tokenByName(name)
      if (token === undefined || !tokenValueFits(token, value)) continue
      if (token.service === null) global[name] = value as string
      else (byService[token.service] ??= {})[name.slice(lookKit.services[token.service].length)] = value as string
    }
  }
  return { ...theme, tokens: { global, services: byService } }
}

export interface TokenShown {
  /** The token's own value: the override, else the theme's, else the registry's default. */
  readonly value: string
  /** The tokens it follows when its value only reads others (`var(--panel)`, a mix of two): shown muted instead of the value. */
  readonly follows: readonly string[]
  /** The value with every token it reads resolved: the colour a swatch paints. */
  readonly resolved: string
  readonly overridden: boolean
}

const VAR_REF_RE = /var\(--([\w-]+)\)/g

export function tokenShown(document: ResolvedPersonDoc, painted: ThemeDocument, token: Token): TokenShown {
  const rawOverride = document.appearance.overrides[activeThemeId(document)]?.[token.name]
  const override = rawOverride !== undefined && tokenValueFits(token, rawOverride) ? (rawOverride as string) : undefined
  const value = override ?? themeValue(painted, token) ?? token.default
  let follows: readonly string[] = EMPTY_FOLLOWS
  if (value.includes("var(--")) {
    const reads: string[] = []
    VAR_REF_RE.lastIndex = 0
    let match: RegExpExecArray | null
    while ((match = VAR_REF_RE.exec(value)) !== null) reads.push(match[1]!)
    if (reads.length > 0 && value.replace(/var\(--[\w-]+\)/g, "").replace(/color-mix\(in srgb,|\d+%|[\s,()]/g, "") === "") {
      follows = reads
    }
  }
  return { value, follows, resolved: lookKit.resolvedTokenValue(painted, token.name), overridden: override !== undefined }
}

const overridePath = (theme: string, token: string) => `appearance.overrides.${theme}.${token}`

/** Writes a token's override of the active theme; null clears it (Reset). */
export function overrideWrites(document: ResolvedPersonDoc, values: Readonly<Record<string, string | null>>): readonly PersonDocValue[] {
  const theme = activeThemeId(document)
  const out: PersonDocValue[] = []
  for (const token in values) {
    if (!Object.prototype.hasOwnProperty.call(values, token)) continue
    out.push({ path: overridePath(theme, token), value: values[token]! })
  }
  return out
}

export const isBuiltInTheme = (id: string): boolean => builtInThemesById.has(id)

/** Resolves a specific own theme id with its overrides merged into a single ThemeDocument. */
export function ownThemeDocument(document: ResolvedPersonDoc, id: string): ThemeDocument | null {
  const base = ownTheme(id, document.themes[id], lookKit)
  if (!base) return null
  const global: Record<string, string> = { ...base.tokens.global }
  const byService = cloneServices(base.tokens.services)
  const own = document.appearance.overrides[id]
  if (own) {
    for (const name in own) {
      if (!Object.prototype.hasOwnProperty.call(own, name)) continue
      const value = own[name]
      const token = lookKit.tokenByName(name)
      if (!token || !tokenValueFits(token, value)) continue
      if (token.service === null) global[name] = value as string
      else (byService[token.service] ??= {})[name.slice(lookKit.services[token.service].length)] = value as string
    }
  }
  return { ...base, tokens: { global, services: byService } }
}

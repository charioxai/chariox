// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The look of a resolved person document: its active theme (built-in, or one of the person's own themes in the document) with that theme's
// overrides. Every value is checked against its token's type before it is painted: the document is merged from many copies, and a value
// that is not of its type (raw CSS, a `url()`) is left out, so the token keeps the theme's value.
//
// The person-doc client runs this after the first render. What it needs of the token registry and the built-in themes is on the first load
// already, so it is handed in (`lookKit`) rather than imported: the client's chunk then shares no module with the first load.
import type { ResolvedPersonDoc } from "@chariox/terminal-domain"

import type { PersonLook, PersonLookBackground } from "./person-look.js"
import type { ServiceId, Token } from "./tokens/registry.js"
import type { ThemeDocument } from "./tokens/theme-document.js"
import { tokenValueFits } from "./tokens/token-value.js"

const bgSha256 = /^[0-9a-f]{64}$/
const bgImageType = /^image\/[a-z0-9][a-z0-9.+-]*$/

function readLookBackground(value: unknown): PersonLookBackground | undefined {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined
  const record = value as Record<string, unknown>
  if (Object.keys(record).length !== 3) return undefined
  if (typeof record.sha256 !== "string" || !bgSha256.test(record.sha256)) return undefined
  if (typeof record.size !== "number" || !Number.isSafeInteger(record.size) || record.size <= 0) return undefined
  if (typeof record.type !== "string" || !bgImageType.test(record.type)) return undefined
  return { sha256: record.sha256, size: record.size, type: record.type }
}

export interface LookKit {
  readonly themes: readonly ThemeDocument[]
  readonly defaultThemeId: string
  readonly services: Readonly<Record<ServiceId, string>>
  tokenByName(name: string): Token | undefined
  builtInLook(id: string): PersonLook
  themeDeclarations(document: ThemeDocument): readonly (readonly [string, string])[]
  resolvedTokenValue(document: ThemeDocument, name: string): string
}

type Values = Readonly<Record<string, unknown>>

function findBuiltInTheme(themes: readonly ThemeDocument[], id: string): ThemeDocument | undefined {
  for (let i = 0; i < themes.length; i += 1) {
    const candidate = themes[i]!
    if (candidate.id === id) return candidate
  }
  return undefined
}

function hasOwnKeys(record: Values | undefined): boolean {
  if (!record) return false
  for (const key in record) {
    if (Object.hasOwn(record, key)) return true
  }
  return false
}

export function lookOfDocument(document: ResolvedPersonDoc, kit: LookKit): PersonLook {
  const active = document.appearance.active ?? kit.defaultThemeId
  const builtIn = findBuiltInTheme(kit.themes, active)
  const theme = builtIn ?? ownTheme(active, document.themes[active], kit)
  if (!theme) return kit.builtInLook(kit.defaultThemeId)
  const rawOverrides = document.appearance.overrides[active]
  const rawBackground = rawOverrides && Object.hasOwn(rawOverrides, "background-image")
    ? rawOverrides["background-image"]
    : document.themes[active]?.tokens.global?.["background-image"]
  const background = readLookBackground(rawBackground)
  if (builtIn && !hasOwnKeys(rawOverrides) && !background) return kit.builtInLook(theme.id)
  const global: Record<string, string> = { ...theme.tokens.global }
  const byService: Partial<Record<ServiceId, Record<string, string>>> = {}
  const themeServices = theme.tokens.services
  if (themeServices) {
    for (const id in themeServices) {
      if (!Object.hasOwn(themeServices, id)) continue
      const values = themeServices[id as ServiceId]
      if (values) byService[id as ServiceId] = { ...values }
    }
  }
  // An override names the token as the shell does (`accent`, `pane-keyword`).
  if (rawOverrides) {
    for (const name in rawOverrides) {
      if (!Object.hasOwn(rawOverrides, name)) continue
      const value = rawOverrides[name]
      const token = kit.tokenByName(name)
      if (!token || !tokenValueFits(token, value)) continue
      if (token.service === null) global[name] = value
      else (byService[token.service] ??= {})[name.slice(kit.services[token.service].length)] = value
    }
  }
  const painted: ThemeDocument = { ...theme, tokens: { global, services: byService } }
  const resolved = (name: string) => kit.resolvedTokenValue(painted, name)
  return {
    theme: theme.id,
    base: theme.base,
    declarations: kit.themeDeclarations(painted),
    skin: [resolved("desktop"), resolved("ink"), resolved("muted"), resolved("line")],
    ...(background ? { background } : {}),
  }
}

/**
 * The look of a document with an agent's preview over it (`chariox.appearance_preview`): its token values as overrides of the active theme,
 * checked as overrides are. Painted only; the document does not change.
 */
export function lookWithPreview(document: ResolvedPersonDoc, tokens: Readonly<Record<string, string>>, kit: LookKit): PersonLook {
  const active = document.appearance.active ?? kit.defaultThemeId
  const overrides = { ...document.appearance.overrides, [active]: { ...document.appearance.overrides[active], ...tokens } }
  return lookOfDocument({ ...document, appearance: { ...document.appearance, overrides } }, kit)
}

/** One of the person's own themes as a theme document; null when it is not in the document or has no light or dark base. */
export function ownTheme(id: string, own: ResolvedPersonDoc["themes"][string] | undefined, kit: LookKit): ThemeDocument | null {
  if (!own || (own.base !== "light" && own.base !== "dark")) return null
  const fitting = (values: Values, prefix: string, service: ServiceId | null): Record<string, string> => {
    const out: Record<string, string> = {}
    for (const key in values) {
      if (!Object.hasOwn(values, key)) continue
      const value = values[key]
      const token = kit.tokenByName(`${prefix}${key}`)
      if (token !== undefined && token.service === service && tokenValueFits(token, value)) out[key] = value
    }
    return out
  }
  const byService: Partial<Record<ServiceId, Record<string, string>>> = {}
  const ownServices = own.tokens.services
  for (const service in ownServices) {
    if (!Object.hasOwn(ownServices, service) || !(service in kit.services)) continue
    const serviceId = service as ServiceId
    byService[serviceId] = fitting(ownServices[service]!, kit.services[serviceId], serviceId)
  }
  return { schema: 1, id, name: own.name ?? id, base: own.base, tokens: { global: fitting(own.tokens.global, "", null), services: byService } }
}

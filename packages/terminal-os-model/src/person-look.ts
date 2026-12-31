// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The look this browser paints: the resolved tokens of the person document's active theme with its overrides.
// A small copy of it is kept in client storage so the boot script and the shell paint it before anything is requested or read from the
// person document's store; the person-doc client rewrites it whenever the merged document changes.
import type { ClientStorageKey } from "@chariox/terminal-domain"

import type { LookKit } from "./person-look-document.js"
import { defaultThemeId, normalizeThemeId, themeById, themeColour, themes } from "./themes.js"
import { services, tokenByName } from "./tokens/registry.js"
import { resolvedTokenValue, themeDeclarations } from "./tokens/theme-document.js"

export interface PersonLookBackground {
  readonly sha256: string
  readonly size: number
  readonly type: string
}

const bgSha256 = /^[0-9a-f]{64}$/
const bgImageType = /^image\/[a-z0-9][a-z0-9.+-]*$/

export function isPersonLookBackground(value: unknown): value is PersonLookBackground {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false
  const record = value as Record<string, unknown>
  const keys = Object.keys(record)
  return keys.length === 3
    && typeof record.sha256 === "string" && bgSha256.test(record.sha256)
    && typeof record.size === "number" && Number.isSafeInteger(record.size) && record.size > 0
    && typeof record.type === "string" && bgImageType.test(record.type)
}

export interface PersonLook {
  /** The active theme's id: a built-in theme or one of the person's own. */
  readonly theme: string
  readonly base: "light" | "dark"
  /** The custom properties (name without `--`, value) the theme and its overrides set; every other token keeps its default. */
  readonly declarations: readonly (readonly [string, string])[]
  /** Resolved desktop, ink, muted and line colours: what the first frame paints before the shell. */
  readonly skin: readonly [string, string, string, string]
  /** Optional content-addressed background image file of the person (`background-image` override or theme token). */
  readonly background?: PersonLookBackground
}

/** Where the copy is kept, its owner principal, and the key the boot script writes when Reset look is pressed before the shell could take it. */
export const lookStorageName = "chariox.os.v1.look"
export const lookOwnerStorageName = "chariox.os.v1.look-owner"
export const lookResetStorageName = "chariox.os.v1.look-reset"

/** The built-in theme Reset look and a person without a choice fall back to, for the device's light or dark mode: the first of that base. */
export function defaultThemeFor(mode: "light" | "dark"): string {
  return themes.find(theme => theme.base === mode)!.id
}

const builtInLookCache = new Map<string, PersonLook>()

export function builtInLook(id: string): PersonLook {
  const theme = themeById(id)
  const cached = builtInLookCache.get(theme.id)
  if (cached) return cached
  const look: PersonLook = {
    theme: theme.id,
    base: theme.base,
    declarations: themeDeclarations(theme),
    skin: [themeColour(theme.id, "desktop"), themeColour(theme.id, "ink"), themeColour(theme.id, "muted"), themeColour(theme.id, "line")],
  }
  builtInLookCache.set(theme.id, look)
  return look
}

export const defaultLook = (): PersonLook => builtInLook(defaultThemeId)

const isText = (value: unknown): value is string => typeof value === "string" && value !== ""

/**
 * The stored copy. A copy with only a built-in theme's id (what the boot script writes on Reset look) reads as that theme; anything else
 * must name registry tokens only, so a damaged copy reads as absent and never paints arbitrary properties.
 */
export const lookStorageKey: ClientStorageKey<PersonLook> = {
  name: lookStorageName,
  parse(stored) {
    let value: unknown
    try { value = JSON.parse(stored) } catch { return undefined }
    if (typeof value !== "object" || value === null) return undefined
    const look = value as Partial<Record<keyof PersonLook, unknown>>
    if (!isText(look.theme)) return undefined
    if (look.declarations === undefined) return normalizeThemeId(look.theme) === look.theme ? builtInLook(look.theme) : undefined
    if (look.base !== "light" && look.base !== "dark") return undefined
    if (!Array.isArray(look.skin) || look.skin.length !== 4 || !look.skin.every(isText)) return undefined
    if (!Array.isArray(look.declarations) || !look.declarations.every(item => Array.isArray(item) && item.length === 2 && tokenByName(item[0]) !== undefined && isText(item[1]))) return undefined
    if (look.background !== undefined && !isPersonLookBackground(look.background)) return undefined
    return {
      theme: look.theme,
      base: look.base,
      declarations: look.declarations as PersonLook["declarations"],
      skin: look.skin as unknown as PersonLook["skin"],
      ...(look.background ? { background: look.background } : {}),
    }
  },
  serialize: look => JSON.stringify(look),
}

/** What the look of a person document needs from the first load (person-look-document.ts). */
export const lookKit: LookKit = { themes, defaultThemeId, services, tokenByName, builtInLook, themeDeclarations, resolvedTokenValue }

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The theme-document check: what an import, the editor and an agent's appearance tool run before a theme is
// taken. A value must be of its token's type; there is no raw CSS and no `url()`. Kept apart from theme-document.ts so the shell's first
// load does not carry it.
import { services, tokenByName, type ServiceId, type Token, type TokenType } from "./registry.js"
import type { ThemeDocument } from "./theme-document.js"
import { tokenValueFits } from "./token-value.js"

export type ThemeCheck = { readonly ok: true; readonly document: ThemeDocument } | { readonly ok: false; readonly problems: readonly string[] }

const typeNames: Readonly<Record<TokenType, string>> = { colour: "a colour", length: "a length", percentage: "a percentage", duration: "a duration", font: "a font list", shadow: "a shadow", border: "a border" }

export type ThemeCheckKit = {
  readonly services: Readonly<Record<ServiceId, string>>
  tokenByName(name: string): Token | undefined
}

const themeIdPattern = /^[a-z0-9][a-z0-9-]*$/
const defaultThemeCheckKit: ThemeCheckKit = { services, tokenByName }

/** Checks a theme document using a provided token registry kit, so lazy chunks can pass `lookKit` without adding exports to the first load. */
export function checkThemeDocumentWith(value: unknown, kit: ThemeCheckKit): ThemeCheck {
  const problems: string[] = []
  const record = (item: unknown): item is Record<string, unknown> => typeof item === "object" && item !== null && !Array.isArray(item)
  if (!record(value)) return { ok: false, problems: ["The theme is not a JSON object."] }
  if (value.schema !== 1) problems.push(`The theme's schema is ${JSON.stringify(value.schema)}; this version reads schema 1.`)
  if (typeof value.id !== "string" || !themeIdPattern.test(value.id)) problems.push("The theme's id must be lowercase letters, digits and dashes.")
  if (typeof value.name !== "string" || !value.name.trim()) problems.push("The theme has no name.")
  if (value.base !== "light" && value.base !== "dark") problems.push(`The theme's base is ${JSON.stringify(value.base)}; it must be "light" or "dark".`)
  const given = record(value.tokens) ? value.tokens : null
  if (!given) problems.push("The theme has no tokens object.")
  const checkValues = (values: unknown, where: string, tokenOf: (key: string) => Token | undefined) => {
    if (values === undefined) return
    if (!record(values)) { problems.push(`${where} must be an object of token values.`); return }
    for (const key in values) {
      if (!Object.hasOwn(values, key)) continue
      const item = values[key]
      const token = tokenOf(key)
      if (!token) { problems.push(`${where}: "${key}" is not a token.`); continue }
      if (!tokenValueFits(token, item)) problems.push(`${where}: "${key}" must be ${typeNames[token.type]}; ${JSON.stringify(item)} is not.`)
    }
  }
  if (given) {
    for (const key in given) {
      if (Object.hasOwn(given, key) && key !== "global" && key !== "services") problems.push(`tokens: "${key}" is not a token layer.`)
    }
    checkValues(given.global, "tokens.global", key => { const token = kit.tokenByName(key); return token?.layer === "global" ? token : undefined })
    if (given.services !== undefined) {
      if (!record(given.services)) problems.push("tokens.services must be an object of services.")
      else {
        const givenServices = given.services
        for (const id in givenServices) {
          if (!Object.hasOwn(givenServices, id)) continue
          if (!(id in kit.services)) { problems.push(`tokens.services: "${id}" is not a service.`); continue }
          const prefix = kit.services[id as ServiceId]
          checkValues(givenServices[id], `tokens.services.${id}`, key => { const token = kit.tokenByName(`${prefix}${key}`); return token?.service === id ? token : undefined })
        }
      }
    }
  }
  return problems.length ? { ok: false, problems } : { ok: true, document: value as unknown as ThemeDocument }
}

/** Checks a theme document as an import does: every problem is named, and a document with any problem is not taken. */
export function checkThemeDocument(value: unknown): ThemeCheck {
  return checkThemeDocumentWith(value, defaultThemeCheckKit)
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A theme document: the values a theme gives tokens, by layer. Global tokens by their name, a service's
// tokens by their name without the service's prefix. A value is checked against its token's type; there is no raw CSS and no `url()`.
import { services, tokenByName, tokens, type ServiceId, type Token } from "./registry.js"

export type ThemeDocument = {
  readonly schema: 1
  readonly id: string
  readonly name: string
  readonly base: "light" | "dark"
  readonly tokens: {
    readonly global?: Readonly<Record<string, string>>
    readonly services?: Readonly<Partial<Record<ServiceId, Readonly<Record<string, string>>>>>
  }
}

function ownTokenValue(document: ThemeDocument, token: Token): string | undefined {
  if (token.service !== null) {
    const serviceValues = document.tokens.services?.[token.service]
    if (serviceValues) {
      const localName = token.name.slice(services[token.service].length)
      if (Object.hasOwn(serviceValues, localName)) return serviceValues[localName]
    }
  }
  const globalValues = document.tokens.global
  if (globalValues && Object.hasOwn(globalValues, token.name)) return globalValues[token.name]
  return undefined
}

/** The theme's own values as custom properties (name without `--`, value), in registry order. */
export function themeDeclarations(document: ThemeDocument): readonly (readonly [string, string])[] {
  const declarations: (readonly [string, string])[] = []
  for (let i = 0; i < tokens.length; i += 1) {
    const token = tokens[i]!
    const value = ownTokenValue(document, token)
    if (value !== undefined) declarations.push([token.name, value] as const)
  }
  return declarations
}

const varRefPattern = /var\(--([\w-]+)\)/g

/** A token's value in a theme with every `var(--token)` it reads replaced by that token's value: what the shell paints. */
export function resolvedTokenValue(document: ThemeDocument, name: string): string {
  const resolve = (tokenName: string, seen: Set<string> | null): string => {
    if (seen?.has(tokenName)) throw new Error(`The token --${tokenName} reads itself through ${[...seen].join(", ")}`)
    const meta = tokenByName(tokenName)
    if (!meta) throw new Error(`--${tokenName} is not a registry token`)
    const value = ownTokenValue(document, meta) ?? meta.default
    if (!value.includes("var(--")) return value
    const nextSeen = seen ?? new Set<string>()
    nextSeen.add(tokenName)
    try {
      return value.replace(varRefPattern, (_, read: string) => resolve(read, nextSeen))
    } finally {
      nextSeen.delete(tokenName)
    }
  }
  return resolve(name, null)
}

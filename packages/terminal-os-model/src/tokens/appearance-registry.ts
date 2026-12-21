// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The registry's copy for the kernel and iOS: one JSON document, committed in the OSS repo as
// fixtures/appearance/registry.json, from which the kernel's appearance tools describe and check tokens. `value_checks` are values with
// this module's verdict on them, so the kernel's port of the type check is proved against this one value for value.
// Written by scripts/generate-appearance-registry.mjs; appearance-registry.test.ts fails while the OSS copy differs.
// Not on the web's first load: only the script and the test import it.
import { defaultThemeFor } from "../person-look.js"
import { defaultThemeId } from "../themes.js"
import { builtInThemes } from "../themes/built-in.js"
import { tokenDescriptions } from "./descriptions.js"
import { layers, services, tokens, type TokenType } from "./registry.js"
import { tokenValueFits } from "./token-value.js"

/** The repository path of the copy, from the OSS checkout's root. */
export const appearanceRegistryPath = "fixtures/appearance/registry.json"

/** Values of every type, the ones a type takes and the ones it refuses, for the kernel's check to agree with. */
const sampleValues: Readonly<Record<TokenType, readonly string[]>> = {
  colour: ["#fff", "#FFFF", "#7aa2f7", "#7aa2f7cc", "#12345", "rgb(0 0 0 / 40%)", "rgba(1, 2, 3, 0.5)", "hsl(120deg 50% 50%)", "oklch(0.7 0.1 250)", "transparent", "currentColor", "red", "url(https://example.com/x.png)", "var(--accent)", "12px", "", " #fff "],
  length: ["0", "13px", "-2.5rem", ".5em", "100%", "10vh", "2pt", "12", "12 px", "calc(1px + 2px)", "auto", "1e3px"],
  percentage: ["32%", "-5%", "0.5%", "32", "32 %", "50px"],
  duration: ["260ms", "4s", "0.2s", ".5s", "260", "2min", "1h"],
  font: ["\"Instrument Sans\", \"Avenir Next\", sans-serif", "Inter", "'JetBrains Mono', monospace", "system-ui", "\"Inter\", system-ui", "url(x.woff2)", "\"Bad\\\"Quote\"", "", "1Font"],
  shadow: ["none", "0 8px 20px rgba(37, 33, 31, 0.11)", "0 8px 20px rgb(0 0 0 / 40%), inset 0 0 0 1px #fff", "inset 0 0 0 1px var(--line)", "0 0 0 1px url(x)", ""],
  border: ["1px solid var(--line)", "1px solid #d5d0c9", "2px dashed #123", "none", "0", "1px wavy #000", ""],
}

export interface AppearanceRegistry {
  readonly schema: 1
  readonly tokens: readonly {
    readonly name: string
    readonly layer: "global" | "service" | "component"
    readonly service: string | null
    readonly type: TokenType
    readonly default: string
    readonly description: string
  }[]
  readonly layers: Readonly<Record<string, number>>
  readonly services: Readonly<Record<string, string>>
  readonly themes: typeof builtInThemes
  /** The theme a person who never chose one sees. */
  readonly default_theme: string
  /** The built-in theme Reset look makes active for a light or a dark device. */
  readonly reset: { readonly light: string; readonly dark: string }
  readonly value_checks: readonly { readonly type: TokenType; readonly value: string; readonly fits: boolean }[]
}

function describe(name: string): string {
  const description = tokenDescriptions[name]
  if (description === undefined) throw new Error(`--${name} has no line in tokens/descriptions.ts`)
  return description
}

export function appearanceRegistry(): AppearanceRegistry {
  return {
    schema: 1,
    tokens: tokens.map(token => ({ name: token.name, layer: token.layer, service: token.service, type: token.type, default: token.default, description: describe(token.name) })),
    layers,
    services,
    themes: builtInThemes,
    default_theme: defaultThemeId,
    reset: { light: defaultThemeFor("light"), dark: defaultThemeFor("dark") },
    value_checks: (Object.entries(sampleValues) as [TokenType, readonly string[]][]).flatMap(([type, values]) =>
      values.map(value => ({ type, value, fits: tokenValueFits({ name: "sample", layer: "global", service: null, type, default: "" }, value) }))),
  }
}

/** The file's text: two-space JSON with a final newline, as the OSS repo keeps its fixtures. */
export function appearanceRegistryText(): string {
  return `${JSON.stringify(appearanceRegistry(), null, 2)}\n`
}

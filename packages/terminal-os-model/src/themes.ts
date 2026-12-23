// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The shell's themes: the built-in theme documents (themes/built-in.ts); which one is active is the person document's choice
// (person-look.ts). What a theme paints is
// its own token values over the registry's defaults (tokens/registry.ts); applying them to the page is the presentation layer's job.
import { builtInThemes } from "./themes/built-in.js"
import { resolvedTokenValue, type ThemeDocument } from "./tokens/theme-document.js"

export type ThemeMode = ThemeDocument["base"]

export const themes = builtInThemes
export const defaultThemeId = "original"

const themesById = new Map<string, ThemeDocument>(builtInThemes.map(theme => [theme.id, theme]))

export function normalizeThemeId(id: unknown): string {
  return typeof id === "string" && themesById.has(id) ? id : defaultThemeId
}

export function themeById(id: unknown): ThemeDocument {
  const found = (typeof id === "string" ? themesById.get(id) : undefined) ?? themesById.get(defaultThemeId)
  if (!found) throw new Error("The Original theme is missing from the theme list")
  return found
}

/** A token's value in a theme, every token it reads resolved: what the shell paints (theme cards, the first-paint script). */
export function themeColour(id: unknown, token: string): string {
  return resolvedTokenValue(themeById(id), token)
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Export: one click writes the active theme with the person's changes as one theme
// document, `<theme id>.chariox-theme`, the file Import reads back. Loaded on the first click of Export.
import type { ResolvedPersonDoc } from "@chariox/terminal-domain"

import { saveBlob } from "../programs/files/save-blob.js"
import { ownThemeDocument, paintedTheme } from "./appearance-values.js"

/** Hands the file to the browser and names it. */
export function exportTheme(document: ResolvedPersonDoc): string {
  const theme = paintedTheme(document)
  const name = `${theme.id}.chariox-theme`
  saveBlob(new Blob([`${JSON.stringify(theme, null, 2)}\n`], { type: "application/json" }), name)
  return name
}

/** Exports a specific own theme (with its overrides baked in) as `<id>.chariox-theme`. */
export function exportOwnTheme(document: ResolvedPersonDoc, id: string): string | null {
  const theme = ownThemeDocument(document, id)
  if (!theme) return null
  const file = `${theme.id}.chariox-theme`
  saveBlob(new Blob([`${JSON.stringify(theme, null, 2)}\n`], { type: "application/json" }), file)
  return file
}

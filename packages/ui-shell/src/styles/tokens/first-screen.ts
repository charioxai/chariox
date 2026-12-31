// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// first-screen subset of the shared token palette and type scale.
import { layerDeclarations, neutralPagePalette, structureDeclarations, tokenByName } from "@chariox/terminal-os-model"

const firstScreenTokenNames = [
  "ui-text",
  "ui-text-small",
  "ap-text",
  "ap-meta",
  "ap-gap",
  "ap-gap-small",
  "density-gap",
  "density-pad-block",
  "rule",
  "ap-shimmer-duration",
] as const

const firstScreenRegistryDefaults = firstScreenTokenNames
  .map((name) => `--${name}:${tokenByName(name)!.default};`)
  .join("")

const compactDecls = (s: string) => s.replaceAll(": ", ":").replaceAll("; ", ";")

export const firstScreenTokens = `
:root{${firstScreenRegistryDefaults}${compactDecls(layerDeclarations())}${compactDecls(structureDeclarations())}--page:${neutralPagePalette.dark.page};--text:${neutralPagePalette.dark.text};--muted:${neutralPagePalette.dark.muted};--line:${neutralPagePalette.dark.line};--background:var(--page);}
:root[data-theme="light"]{--page:${neutralPagePalette.light.page};--text:${neutralPagePalette.light.text};--muted:${neutralPagePalette.light.muted};--line:${neutralPagePalette.light.line}}
:root[data-route-shell="terminal"]{--page:var(--skin-page,${tokenByName("desktop")!.default});--text:var(--skin-ink,${tokenByName("ink")!.default});--muted:var(--skin-muted,${tokenByName("muted")!.default});--line:var(--skin-line,${tokenByName("line")!.default});color-scheme:var(--skin-scheme,light)}
`

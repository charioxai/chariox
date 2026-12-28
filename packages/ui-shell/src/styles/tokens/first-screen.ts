// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// first-screen subset of the shared token palette and type scale.
import { layerDeclarations, structureDeclarations, tokenByName } from "@chariox/terminal-os-model"

const firstScreenTokenNames = [
  "ui-font",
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
:root{${firstScreenRegistryDefaults}${compactDecls(layerDeclarations())}${compactDecls(structureDeclarations())}--page:#080808;--text:#f2f2f2;--muted:#a6a6a6;--line:#292929;--background:var(--page);--font-body:"Helvetica Neue",system-ui,sans-serif;}
:root[data-theme="light"]{--page:#f7f7f7;--text:#111111;--muted:#5f5f5f;--line:#dedede}
:root[data-route-shell="terminal"]{--page:var(--skin-page,#ffffeb);--text:var(--skin-ink,#25211f);--muted:var(--skin-muted,#685f58);--line:var(--skin-line,#ccc5bc);color-scheme:var(--skin-scheme,light)}
`

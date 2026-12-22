// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The appearance editor's own line icons (the shell's icon set is on the first load, so these stay with Settings): drawn as the shell's.
import { memo } from "react"
const shapes = {
  sliders: { __html: `<path d="M4 6h9M17 6h3M4 12h3M11 12h9M4 18h11M19 18h1"/><circle cx="15" cy="6" r="2"/><circle cx="9" cy="12" r="2"/><circle cx="17" cy="18" r="2"/>` },
  reset: { __html: `<path d="M4 5v5h5"/><path d="M5.6 15a7 7 0 1 0 1.3-7.6L4 10"/>` },
  layers: { __html: `<path d="m12 3.5 8.5 4.5-8.5 4.5L3.5 8z"/><path d="m3.5 12.5 8.5 4.5 8.5-4.5"/><path d="m3.5 16.5 8.5 4.5 8.5-4.5"/>` },
  back: { __html: `<path d="m15 6-6 6 6 6"/>` },
} as const

export type AppearanceIconName = keyof typeof shapes

export const AppearanceIcon = memo(function AppearanceIcon({ name }: { readonly name: AppearanceIconName }) {
  return <svg className={`icon icon-${name}`} viewBox="0 0 24 24" aria-hidden="true" dangerouslySetInnerHTML={shapes[name]} />
})

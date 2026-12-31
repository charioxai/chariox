// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Contrast and polarity proof for the Mermaid diagram palette (both light and dark themes), right beside the palette definition.
import assert from "node:assert/strict"
import test from "node:test"
import { diagramTheme } from "./diagram-palette.js"

const channel = (value: number) => {
  const unit = value / 255
  return unit <= 0.03928 ? unit / 12.92 : ((unit + 0.055) / 1.055) ** 2.4
}
const luminance = (hex: string) => {
  const rgb = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(hex)
  assert.ok(rgb, `${hex} is a six digit colour`)
  return 0.2126 * channel(parseInt(rgb[1]!, 16)) + 0.7152 * channel(parseInt(rgb[2]!, 16)) + 0.0722 * channel(parseInt(rgb[3]!, 16))
}
const contrast = (a: string, b: string) => {
  const [high, low] = [luminance(a), luminance(b)].sort((x, y) => y - x)
  return (high! + 0.05) / (low! + 0.05)
}

// The light and dark pane surfaces a diagram can sit on across built-in themes.
const surfaces = { light: ["#fbf9f0", "#eff1f5", "#ffffff"], dark: ["#1a1b26", "#24273a", "#1f2335"] } as const

for (const dark of [false, true]) {
  test(`diagram palette (${dark ? "dark" : "light"}) keeps every slice, line and label readable across panes`, () => {
    const theme = diagramTheme(dark)
    const slices = Array.from({ length: 12 }, (_, index) => theme[`pie${index + 1}` as keyof typeof theme] as string)
    assert.equal(new Set(slices).size, 12, "twelve distinct slices")
    assert.equal(theme.darkMode, dark)
    assert.equal(theme.background, surfaces[dark ? "dark" : "light"][dark ? 2 : 0])
    for (const surface of surfaces[dark ? "dark" : "light"]) {
      for (const slice of slices) assert.ok(contrast(slice, surface) >= 3, `slice ${slice} on ${surface} is ${contrast(slice, surface).toFixed(2)}:1`)
      for (const key of ["textColor", "primaryTextColor", "pieTitleTextColor", "pieLegendTextColor"] as const) {
        assert.ok(contrast(theme[key], surface) >= 4.5, `${key} ${theme[key]} on ${surface}`)
      }
      assert.ok(contrast(theme.lineColor, surface) >= 3, `lineColor on ${surface}`)
    }
  })
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { themeColour, themes } from "./themes.js"

const luminance = (hex: string) => {
  const rgb = [1, 3, 5].map(offset => {
    const value = parseInt(hex.slice(offset, offset + 2), 16) / 255
    return value <= .04045 ? value / 12.92 : ((value + .055) / 1.055) ** 2.4
  })
  return rgb[0]! * .2126 + rgb[1]! * .7152 + rgb[2]! * .0722
}
const contrast = (a: string, b: string) => (Math.max(luminance(a), luminance(b)) + .05) / (Math.min(luminance(a), luminance(b)) + .05)
const mix = (a: string, b: string, weight: number) => "#" + [1, 3, 5].map(offset => Math.round(parseInt(a.slice(offset, offset + 2), 16) * weight + parseInt(b.slice(offset, offset + 2), 16) * (1 - weight)).toString(16).padStart(2, "0")).join("")

test("MP-08 filled actions use each skin's palette with readable labels and boundaries in every enabled state", () => {
  for (const theme of themes) {
    const colour = (role: string) => themeColour(theme.id, role)
    const fill = colour("action-fill"), label = colour("action-label"), panel = colour("panel")
    assert.match(fill, /^#[0-9a-f]{6}$/i, `${theme.id} defines its action fill`)
    assert.equal(label, theme.base === "dark" ? colour("paper") : panel, `${theme.id} uses its base for the label`)
    if (theme.base === "light") assert.equal(fill, colour("ink"), `${theme.id} keeps the inverted fill`)
    else assert.notEqual(fill, colour("ink"), `${theme.id} uses colour instead of bright ink`)
    for (const [state, weight] of [["normal", 1], ["hover", .92], ["pressed", .84]] as const) {
      const background = mix(fill, label, weight)
      assert.ok(contrast(background, label) >= 4.5, `${theme.id} ${state}: label meets 4.5:1`)
      assert.ok(contrast(background, panel) >= 3, `${theme.id} ${state}: fill meets 3:1 against window`)
    }
  }
})

test("every skin's warning text colour is readable on its paper and panel", () => {
  for (const theme of themes) {
    const warning = themeColour(theme.id, "warning")
    assert.match(warning, /^#[0-9a-f]{6}$/i, `${theme.id} defines its warning colour`)
    assert.ok(contrast(warning, themeColour(theme.id, "paper")) >= 4.5, `${theme.id}: warning meets 4.5:1 on paper`)
    assert.ok(contrast(warning, themeColour(theme.id, "panel")) >= 4.5, `${theme.id}: warning meets 4.5:1 on panel`)
  }
})

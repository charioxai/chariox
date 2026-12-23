// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { defaultThemeId, normalizeThemeId, themeColour, themes } from "./themes.js"

test("the two Opal themes follow the original eight in the picker", () => {
  assert.deepEqual(themes.map(theme => theme.name), ["Original", "Neutral", "Catppuccin Latte", "Catppuccin Mocha", "Tokyo Night", "Gruvbox", "Nord", "Dracula", "Opal Light", "Opal Dark"])
  assert.deepEqual(themes.map(theme => theme.base), ["light", "light", "light", "dark", "dark", "dark", "dark", "dark", "light", "dark"])
})

test("every theme supplies the shell's semantic colour roles", () => {
  const required = ["ink", "muted", "paper", "panel", "desktop", "line", "accent", "surface-selected", "pane-prompt-surface", "status-idle", "status-unread", "danger", "terminal-prompt"]
  for (const { id } of themes) for (const role of required) assert.ok(themeColour(id, role), `${id} is missing ${role}`)
})

test("an unknown theme is Original", () => {
  assert.equal(normalizeThemeId("custom-not-installed"), defaultThemeId)
  assert.equal(themeColour("custom-not-installed", "paper"), "#f8f7ef")
})

test("MP-08 every pane skin supplies readable syntax, diff and ANSI colours", () => {
  const luminance = (hex: string) => {
    const rgb = hex.slice(1).match(/../g)!.map(value => parseInt(value, 16) / 255).map(value => value <= .04045 ? value / 12.92 : ((value + .055) / 1.055) ** 2.4)
    return rgb[0]! * .2126 + rgb[1]! * .7152 + rgb[2]! * .0722
  }
  const ratio = (a: string, b: string) => (Math.max(luminance(a), luminance(b)) + .05) / (Math.min(luminance(a), luminance(b)) + .05)
  const roles = ["keyword", "string", "number", "type", "comment", "link", "added", "removed", "ansi-black", "ansi-red", "ansi-green", "ansi-yellow", "ansi-blue", "ansi-magenta", "ansi-cyan", "ansi-white"]
  for (const theme of themes) {
    const vars = (role: string) => themeColour(theme.id, role)
    const panel = vars("panel"), desktop = vars("desktop")
    const tint = (foreground: string, background: string, alpha: number) => "#" + foreground.slice(1).match(/../g)!.map((part, i) => Math.round(parseInt(part, 16) * alpha + parseInt(background.slice(1 + i * 2, 3 + i * 2), 16) * (1 - alpha)).toString(16).padStart(2, "0")).join("")
    for (const [role, alpha] of [["added", .13], ["removed", .11]] as const) assert.ok(ratio(vars(`pane-${role}`), tint(vars(`pane-${role}`), desktop, alpha)) >= 4.5, `${theme.id}: ${role} on diff tint must meet AA`)
    assert.ok(ratio(vars("ink"), panel) >= 4.5, `${theme.id}: body text must meet AA`)
    for (const role of roles) {
      const color = vars(`pane-${role}`)
      assert.match(color, /^#[0-9a-f]{6}$/i, `${theme.id}: ${role}`)
      for (const background of [panel, desktop]) assert.ok(ratio(color, background) >= 4.5, `${theme.id}: ${role} on ${background} must meet AA`)
    }
  }
})


test("K-03 primary labels meet AA in every skin at rest and on hover", () => {
  const luminance = (hex: string) => {
    const rgb = [1, 3, 5].map(offset => { const c = parseInt(hex.slice(offset, offset + 2), 16) / 255; return c <= .04045 ? c / 12.92 : ((c + .055) / 1.055) ** 2.4 })
    return rgb[0]! * .2126 + rgb[1]! * .7152 + rgb[2]! * .0722
  }
  for (const theme of themes) {
    const vars = (role: string) => themeColour(theme.id, role)
    assert.ok(vars("on-accent"), `${theme.id} defines the primary label`)
    for (const background of [vars("pink"), vars("pink-strong")]) {
      const a = luminance(vars("on-accent")), b = luminance(background)
      assert.ok((Math.max(a, b) + .05) / (Math.min(a, b) + .05) >= 4.5, `${theme.id} primary label meets AA`)
    }
  }
})

test("row 926 all built-in themes meet AA contrast for muted and danger, Neutral CTA is dark, and Gruvbox online status is green", () => {
  const luminance = (hex: string) => {
    const rgb = [1, 3, 5].map(offset => { const c = parseInt(hex.slice(offset, offset + 2), 16) / 255; return c <= .04045 ? c / 12.92 : ((c + .055) / 1.055) ** 2.4 })
    return rgb[0]! * .2126 + rgb[1]! * .7152 + rgb[2]! * .0722
  }
  const ratio = (a: string, b: string) => (Math.max(luminance(a), luminance(b)) + .05) / (Math.min(luminance(a), luminance(b)) + .05)
  for (const theme of themes) {
    const vars = (role: string) => themeColour(theme.id, role)
    for (const role of ["call-accept-fill", "call-decline-fill"]) {
      assert.ok(ratio(vars("call-action-label"), vars(role)) >= 4.5, `${theme.id} ${role} text meets AA`)
    }
    for (const bg of [vars("panel"), vars("paper")]) {
      assert.ok(ratio(vars("muted"), bg) >= 4.5, `${theme.id} muted on ${bg} meets AA`)
      assert.ok(ratio(vars("danger"), bg) >= 4.5, `${theme.id} danger on ${bg} meets AA`)
    }
  }
  assert.ok(ratio(themeColour("neutral", "pink"), themeColour("neutral", "on-accent")) >= 12, "Neutral CTA is dark and high contrast")
  const gruvboxIdle = themeColour("gruvbox", "status-idle")
  const [r, g] = [1, 3].map(offset => parseInt(gruvboxIdle.slice(offset, offset + 2), 16))
  assert.ok(g! > r!, `Gruvbox status-idle ${gruvboxIdle} reads as green, not warning yellow`)
})

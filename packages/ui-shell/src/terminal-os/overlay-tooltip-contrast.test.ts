// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1670: materialSurfaces replaces overlay grounds with --lens; every overlay in that list
// must pair --lens with --ink so inverted surfaces like tooltips stay readable (>= 4.5:1) in every theme.
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { materialThemes, themes } from "@chariox/terminal-os-model"
import { materialSurfaces } from "./material-surface-styles.js"
import { prototypeStyles } from "./prototype-styles.js"

function parseHex(hex: string): readonly [number, number, number] {
  const raw = hex.trim().replace(/^#/, "")
  const full = raw.length === 3 ? raw.split("").map(ch => ch + ch).join("") : raw
  return [
    Number.parseInt(full.slice(0, 2), 16),
    Number.parseInt(full.slice(2, 4), 16),
    Number.parseInt(full.slice(4, 6), 16),
  ]
}

function luminance([r, g, b]: readonly [number, number, number]): number {
  const channel = (v: number) => {
    const s = v / 255
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4
  }
  return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
}

function contrastRatio(fg: readonly [number, number, number], bg: readonly [number, number, number]): number {
  const l1 = luminance(fg)
  const l2 = luminance(bg)
  return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05)
}

function blendOver(
  fg: readonly [number, number, number],
  alpha: number,
  backdrop: readonly [number, number, number],
): readonly [number, number, number] {
  return [
    fg[0] * alpha + backdrop[0] * (1 - alpha),
    fg[1] * alpha + backdrop[1] * (1 - alpha),
    fg[2] * alpha + backdrop[2] * (1 - alpha),
  ]
}

function themeTint(themeId: string): string | null {
  const match = materialThemes.match(new RegExp(`\\.terminal-os\\[data-look="${themeId}"\\]\\s*\\{[^}]*--tint:\\s*([^;]+);`))
  return match?.[1]?.trim() ?? null
}

function cssRulesOf(css: string, document: Document): readonly CSSStyleRule[] {
  const style = document.createElement("style")
  style.textContent = css
  document.head.append(style)
  const sheet = style.sheet!
  return [...sheet.cssRules].filter((rule): rule is CSSStyleRule => "selectorText" in rule && "style" in rule)
}

test("Row 1670: every lens overlay (including tooltips and toasts) pairs --lens ground with --ink text", () => {
  const { document } = new JSDOM(`<!doctype html><html><head></head><body>
    <div class="terminal-os" data-look="opal-light">
      <div class="shell">
        <div id="app-tip" class="app-tooltip visible" role="tooltip">Room settings</div>
        <span id="pick-tip" class="app-tooltip visible appearance-pick-tooltip" role="tooltip">Panel</span>
        <span id="ds-tip" class="ds-tooltip" role="tooltip">Undo</span>
        <div id="toast" class="toast" role="status">Saved</div>
        <div id="menu" class="provider-menu" role="menu">Menu</div>
        <div id="listbox" role="listbox">Option</div>
        <div id="dialog" class="app-popup" role="dialog">Dialog</div>
        <div id="sub-agents" class="sub-agents-popup">Sub-agents</div>
        <div id="desk-pop" class="desk-arrangement-popover">Desk</div>
        <div id="phone-sheet" class="phone-model-sheet">Sheet</div>
        <div id="phone-menu" class="phone-room-menu">Menu</div>
        <div id="notif" class="notification-banner">Notice</div>
        <div id="carry" class="carry-panel">Carry</div>
      </div>
    </div>
  </body></html>`).window

  const protoRules = cssRulesOf(prototypeStyles, document)
  const surfaceRules = cssRulesOf(materialSurfaces, document)

  // Every materialSurfaces rule that switches an overlay surface to var(--lens) must also set color: var(--ink).
  const lensRules = surfaceRules.filter(rule => rule.style.getPropertyValue("background").trim() === "var(--lens)")
  assert.ok(lensRules.length >= 2, "expected lens overlay rules in materialSurfaces")
  for (const rule of lensRules) {
    assert.equal(
      rule.style.getPropertyValue("color").trim(),
      "var(--ink)",
      `lens surface rule must pair background: var(--lens) with color: var(--ink): ${rule.selectorText}`,
    )
  }

  // Cascade check: across prototypeStyles + materialSurfaces, tooltips and every lens overlay end up with var(--ink) on var(--lens).
  const allRules = [...protoRules, ...surfaceRules]
  const ids = ["app-tip", "pick-tip", "ds-tip", "toast", "menu", "listbox", "dialog", "sub-agents", "desk-pop", "phone-sheet", "phone-menu", "notif", "carry"]
  const solidIds = new Set(["dialog", "menu", "listbox", "sub-agents", "desk-pop", "phone-sheet", "phone-menu"])
  for (const id of ids) {
    const el = document.getElementById(id)!
    let bg = ""
    let fg = ""
    for (const rule of allRules) {
      let matched = false
      try { matched = el.matches(rule.selectorText) } catch { matched = false }
      if (!matched) continue
      const ruleBg = rule.style.getPropertyValue("background").trim() || rule.style.getPropertyValue("background-color").trim()
      const ruleFg = rule.style.getPropertyValue("color").trim()
      if (ruleBg) bg = ruleBg
      if (ruleFg) fg = ruleFg
    }
    const expectedBg = solidIds.has(id) ? "var(--tint, var(--panel))" : "var(--lens)"
    assert.equal(bg, expectedBg, `${id} should resolve to ${expectedBg} background`)
    assert.equal(fg, "var(--ink)", `${id} must resolve to var(--ink) text, not ${fg || "inherited"}`)
  }
})

test("Row 1670: ink on lens ground meets WCAG AA (>= 4.5:1) for all built-in themes on desktop and phone", () => {
  assert.ok(themes.length >= 10, "expected all built-in themes")
  for (const theme of themes) {
    const global = theme.tokens.global
    assert.ok(global, `${theme.id} must define global tokens`)
    const ink = parseHex(global.ink!)
    const panel = parseHex(global.panel!)
    const paper = parseHex(global.paper!)
    const desktop = parseHex(global.desktop!)
    const tintRaw = themeTint(theme.id)
    const tint = tintRaw === "var(--paper)" ? paper : tintRaw?.startsWith("#") ? parseHex(tintRaw) : panel
    const isOpal = theme.id === "opal-light" || theme.id === "opal-dark"
    const lensBase = isOpal ? panel : tint

    // Phone flat surface (100% opaque --lens)
    const phoneRatio = contrastRatio(ink, lensBase)
    assert.ok(phoneRatio >= 4.5, `${theme.id} phone lens contrast ${phoneRatio.toFixed(2)}:1 < 4.5:1`)

    // Desktop frosted glass (94% --lens over desktop, panel, paper, and extreme black/white backdrops)
    for (const [label, backdrop] of [
      ["desktop", desktop],
      ["panel", panel],
      ["paper", paper],
      ["black", [0, 0, 0] as const],
      ["white", [255, 255, 255] as const],
    ] as const) {
      const desktopRatio = contrastRatio(ink, blendOver(lensBase, 0.94, backdrop))
      assert.ok(desktopRatio >= 4.5, `${theme.id} desktop lens over ${label} contrast ${desktopRatio.toFixed(2)}:1 < 4.5:1`)
    }
  }
})

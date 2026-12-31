// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2989 / 3089: shared dialogs, menus, lists, and sheets must be 100% opaque at rest across desktop and phone widths in every theme.
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { themes } from "@chariox/terminal-os-model"
import { materialStyles } from "./material-styles.js"
import { phoneMaterial } from "./phone-material.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { simUnlockStyles } from "./sim-unlock-sheet.js"

interface ParsedRule {
  readonly selectorText: string
  readonly style: CSSStyleDeclaration
}

function activeRulesForWidth(css: string, document: Document, width: number): ParsedRule[] {
  const style = document.createElement("style")
  style.textContent = css
  document.head.append(style)
  const out: ParsedRule[] = []
  const collect = (rules: CSSRuleList) => {
    for (const rule of [...rules]) {
      if ("media" in rule && "cssRules" in rule) {
        const media = (rule as CSSMediaRule).media.mediaText.trim()
        if (media.includes("prefers-reduced-transparency") || media.includes("prefers-reduced-motion")) continue
        const maxMatch = media.match(/max-width:\s*(\d+)px/)
        const minMatch = media.match(/min-width:\s*(\d+)px/)
        if (maxMatch && width > Number(maxMatch[1])) continue
        if (minMatch && width < Number(minMatch[1])) continue
        collect((rule as CSSMediaRule).cssRules)
      } else if ("selectorText" in rule && "style" in rule) {
        const styleRule = rule as CSSStyleRule
        out.push({ selectorText: styleRule.selectorText, style: styleRule.style })
      }
    }
  }
  collect(style.sheet!.cssRules)
  return out
}

function resolveVar(value: string, vars: ReadonlyMap<string, string>, depth = 0): string {
  if (depth > 8) return value.trim()
  let input = value.trim()
  let idx = input.indexOf("var(")
  while (idx >= 0) {
    let paren = 0
    let end = -1
    let comma = -1
    for (let i = idx + 3; i < input.length; i++) {
      const ch = input[i]
      if (ch === "(") paren++
      else if (ch === ")") {
        paren--
        if (paren === 0) { end = i; break }
      } else if (ch === "," && paren === 1 && comma < 0) {
        comma = i
      }
    }
    if (end < 0) break
    const name = (comma >= 0 ? input.slice(idx + 4, comma) : input.slice(idx + 4, end)).trim()
    const fallback = comma >= 0 ? input.slice(comma + 1, end).trim() : undefined
    const resolved = vars.get(name)
    const replacement = resolved !== undefined && resolved.trim().length > 0
      ? resolveVar(resolved.trim(), vars, depth + 1)
      : fallback !== undefined
        ? resolveVar(fallback, vars, depth + 1)
        : `var(${name})`
    input = `${input.slice(0, idx)}${replacement}${input.slice(end + 1)}`
    idx = input.indexOf("var(", idx + replacement.length)
  }
  return input.trim()
}

function assertOpaqueColor(resolved: string, context: string): void {
  assert.ok(resolved.length > 0, `${context}: background must be set`)
  assert.equal(/transparent/i.test(resolved), false, `${context}: background must not be translucent (${resolved})`)
  const rgba = resolved.match(/rgba?\(\s*[\d.]+\s*,\s*[\d.]+\s*,\s*[\d.]+\s*,\s*([\d.]+)\s*\)/i)
  if (rgba) {
    assert.equal(Number(rgba[1]), 1, `${context}: background alpha must be 1 (${resolved})`)
  }
  assert.match(resolved, /^#[0-9a-f]{6}$/i, `${context}: background must resolve to an opaque theme hex colour, got ${resolved}`)
}

test("row 2989 / 3089: shared dialogs, menus, lists and sheets have 100% opaque theme background and opacity 1 at rest at 1440, 390 and 320 in every light and dark theme", () => {
  assert.ok(themes.length >= 10, "expected all built-in themes")
  const viewports = [1440, 390, 320] as const

  for (const theme of themes) {
    const global = theme.tokens.global
    assert.ok(global?.panel && global?.paper && global?.ink, `${theme.id}: missing base tokens`)

    for (const width of viewports) {
      const phone = width <= 700
      const { document } = new JSDOM(`<!doctype html><html data-theme="${theme.base}"><head></head><body>
        <div class="terminal-os" data-look="${theme.id}">
          <div class="shell variant-a">
            <div class="shell-overlay app-popup-layer"${phone ? ' data-has-phone-sheet="true"' : ""}>
              <div id="signin-dialog" class="app-popup work-editor-popup" role="dialog" aria-modal="true"${phone ? " data-phone-sheet" : ""}>Sign in</div>
              <div id="sim-unlock-sheet" class="sim-unlock-popup"${phone ? " data-phone-sheet" : ""}>SIM PIN</div>
              <div id="generic-sheet" data-phone-sheet>Sheet</div>
            </div>
            <section id="inline-dialog" class="workspace-file-viewer" role="dialog" aria-modal="true">Viewer</section>
            <dialog id="shell-modal" class="ds-modal" open${phone ? ' data-has-phone-sheet="true"' : ""}>Modal</dialog>
            <div id="provider-menu" class="provider-menu" role="menu">Menu</div>
            <div id="flyout-menu" class="session-flyout-panel" role="menu">Flyout</div>
            <div id="listbox" role="listbox">Option</div>
            <div id="sub-agents" class="sub-agents-popup">Sub-agents</div>
            <div id="desk-popover" class="desk-arrangement-popover">Desk</div>
            <div id="phone-model-sheet" class="phone-model-sheet"${phone ? " data-phone-sheet" : ""}>Models</div>
            <div id="phone-room-menu" class="phone-room-menu"${phone ? " data-phone-sheet" : ""}>Room menu</div>
          </div>
          <dialog id="root-modal" class="ds-modal" open${phone ? ' data-has-phone-sheet="true"' : ""}>Root Modal</dialog>
        </div>
      </body></html>`).window

      const cssChunks = phone
        ? [prototypeStyles, materialStyles, simUnlockStyles, phoneMaterial, phoneWorkSheetStyles]
        : [prototypeStyles, materialStyles, simUnlockStyles]
      const rules = cssChunks.flatMap(chunk => activeRulesForWidth(chunk, document, width))

      // Collect theme CSS custom properties declared on .terminal-os[data-look]
      const host = document.querySelector(".terminal-os")!
      const vars: Map<string, string> = new Map([
        ["--panel", global.panel],
        ["--paper", global.paper],
        ["--desktop", global.desktop ?? global.paper],
        ["--ink", global.ink],
      ])
      for (const rule of rules) {
        let matched = false
        try { matched = host.matches(rule.selectorText) } catch { matched = false }
        if (!matched) continue
        for (let i = 0; i < rule.style.length; i++) {
          const prop = rule.style[i]
          if (prop.startsWith("--")) {
            vars.set(prop, rule.style.getPropertyValue(prop).trim())
          }
        }
      }

      const ids = [
        "signin-dialog",
        "inline-dialog",
        "shell-modal",
        "root-modal",
        "provider-menu",
        "flyout-menu",
        "listbox",
        "sub-agents",
        "desk-popover",
        "phone-model-sheet",
        "phone-room-menu",
        "sim-unlock-sheet",
        "generic-sheet",
      ] as const
      for (const id of ids) {
        const el = document.getElementById(id)!
        let bg = ""
        let opacity = "1"
        let backdrop = "none"
        for (const rule of rules) {
          let matched = false
          try { matched = el.matches(rule.selectorText) } catch { matched = false }
          if (!matched) continue
          const ruleBg = rule.style.getPropertyValue("background").trim() || rule.style.getPropertyValue("background-color").trim()
          const ruleOp = rule.style.getPropertyValue("opacity").trim()
          const ruleBf = rule.style.getPropertyValue("backdrop-filter").trim()
          if (ruleBg) bg = ruleBg
          if (ruleOp) opacity = ruleOp
          if (ruleBf) backdrop = ruleBf
        }
        const resolvedBg = resolveVar(bg, vars)
        const ctx = `${theme.id} (${theme.base}) @ ${width}px #${id}`
        assertOpaqueColor(resolvedBg, ctx)
        assert.equal(Number(opacity), 1, `${ctx}: opacity at rest must be 1`)
        assert.equal(resolveVar(backdrop, vars), "none", `${ctx}: solid surface must not rely on backdrop-filter`)
      }
    }
  }
})

// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { readdirSync, readFileSync } from "node:fs"
import { join, relative } from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"
import { act } from "react"
import { createRoot } from "react-dom/client"

import { stylesheet } from "../styles.js"
import { designSystemStyles } from "../styles/design-system.js"
import { batteryMode, batteryModeStyles, setBatteryMode } from "./battery-mode.js"
import { KernelStatus } from "./kernel-status.js"
import { lockScreenStyles } from "./lock-screen-styles.js"
import { paneStyles } from "./pane-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { terminalOsStyles } from "./styles.js"

function selectorSpecificity(selector: string): [number, number, number] {
  const withoutPseudoElements = selector.replace(/::[a-zA-Z-]+/g, "")
  const pseudoElements = (selector.match(/::[a-zA-Z-]+/g) ?? []).length
  const ids = (withoutPseudoElements.match(/#[a-zA-Z0-9_-]+/g) ?? []).length
  const attrs = (withoutPseudoElements.match(/\[[^\]]+\]/g) ?? []).length
  const classes = (withoutPseudoElements.match(/\.[a-zA-Z0-9_-]+/g) ?? []).length
  const pseudoClasses = (withoutPseudoElements.match(/:(?!:)[a-zA-Z0-9_-]+/g) ?? []).length
  const cleaned = withoutPseudoElements
    .replace(/\[[^\]]+\]/g, "")
    .replace(/[#.][a-zA-Z0-9_-]+/g, "")
    .replace(/:[a-zA-Z0-9_-]+(?:\([^)]*\))?/g, "")
  const tags = (cleaned.match(/(?:^|[\s>+~])([a-zA-Z][a-zA-Z0-9-]*)/g) ?? []).length
  return [ids, classes + attrs + pseudoClasses, tags + pseudoElements]
}

function compareSpecificity(a: [number, number, number], b: [number, number, number]): number {
  return a[0] - b[0] || a[1] - b[1] || a[2] - b[2]
}

test("row 1433: KernelStatus SVG and empty connecting/reconnecting dots turn as one compositor rotation", async () => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  try {
    await act(async () => {
      root.render(<KernelStatus connectivity={{ state: "reconnecting", reason: "relay disconnected" }} name="mobian" />)
    })
    const svg = host.querySelector(".kernel-status-dot.reconnecting svg")
    assert.ok(svg, "reconnecting KernelStatus renders the 8-ray SVG")
    const lines = [...svg.querySelectorAll("line")]
    assert.equal(lines.length, 8, "keeps all 8 rays")
    for (const line of lines) {
      assert.equal(line.style.animationDelay, "", "individual SVG lines must not carry per-line animationDelay")
    }
    assert.match(
      terminalOsStyles,
      /\.terminal-os \.kernel-status-dot svg\s*\{[^}]*will-change:\s*transform[^}]*animation:\s*kernel-dot-spin[^}]*linear infinite/,
      "the whole SVG rotates on its own layer",
    )
    assert.doesNotMatch(
      terminalOsStyles,
      /kernel-status-ray/,
      "removes uncompositable 8-line opacity animation",
    )
    assert.match(
      terminalOsStyles,
      /\.terminal-os \.kernel-status-dot:is\(\.connecting,\s*\.reconnecting\):empty\s*\{[^}]*will-change:\s*transform[^}]*animation:\s*kernel-dot-spin[^}]*linear infinite/,
      "empty route status dots rotate on their own layer",
    )
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("row 1433: ap-shimmer and freeform-title-shimmer use compositor-only opacity pulse without background-clip text repaints", () => {
  assert.doesNotMatch(
    paneStyles,
    /\.ap-step\.live\s*>\s*\.ap-step-row\s+\.ap-what\s*\{[^}]*background-clip:\s*text/,
    "live step shimmer must not animate background-position with background-clip: text",
  )
  assert.match(
    paneStyles,
    /\.ap-step\.live\s*>\s*\.ap-step-row\s+\.ap-what\s*\{[^}]*display:\s*inline-block[^}]*will-change:\s*opacity/,
    "live step shimmer promotes cleanly with display: inline-block and will-change: opacity",
  )
  assert.match(
    paneStyles,
    /@keyframes ap-shimmer\s*\{[^}]*opacity:/,
    "ap-shimmer animates compositor-only opacity",
  )
  assert.doesNotMatch(
    stylesheet,
    /\.freeform-blob-title\[data-running="true"\]\s*\{[^}]*background-clip:\s*text/,
    "freeform-blob-title must not animate background-position with background-clip: text (60fps main-thread repaint)",
  )
  assert.match(
    stylesheet,
    /@keyframes freeform-title-shimmer\s*\{[^}]*opacity:/,
    "freeform-title-shimmer animates compositor-only opacity",
  )
})

test("row 1433: hidden phone dock, hidden retained AppViews, inert surfaces, and locked shell all pause descendant animations", () => {
  const pauseRule = /\.terminal-os\s+:is\(([^)]*(?:\([^)]*\)[^)]*)*)\)\s*\*,\s*[\s\S]*?animation-play-state:\s*paused\s*!important;/.exec(terminalOsStyles)
  assert.ok(pauseRule, "terminalOsStyles has a paused-animation rule")
  const selectors = pauseRule[1]
  for (const required of [
    '.desktop[data-desk-active="false"]',
    ".desktop-home[inert]",
    '.shell[data-shell-locked="true"]',
    "[hidden]",
    "[inert]:not([data-leaving])",
    '.shell[data-phone-window="true"] > .dock',
    '.shell[data-phone-switcher="true"] > .desktop',
    '.shell[data-phone-switcher="true"] :is(.prompt-bar, .dock)',
  ]) {
    assert.ok(
      selectors.includes(required),
      `paused-animation selector must cover ${required} so hidden/off-screen animations cannot burn CPU`,
    )
  }
})

test("row 1394: no movement is stepped or cut short outside the battery saving mode", () => {
  const src = fileURLToPath(new URL("../../src", import.meta.url)), found: string[] = []
  for (const entry of readdirSync(src, { recursive: true, withFileTypes: true })) {
    if (!entry.isFile() || !/\.tsx?$/.test(entry.name) || /\.test\.|test-support/.test(entry.name) || entry.name === "battery-mode.ts") continue
    const file = join(entry.parentPath, entry.name)
    readFileSync(file, "utf8").split("\n").forEach((line, at) => {
      if (/\bsteps\(\s*\d|\bstep-(start|end)\b/.test(line) || [...line.matchAll(/-(?:slide|move)-duration\)\s*\*\s*(0?\.\d+)/g)].some(([, part]) => Number(part) < 0.5)) found.push(`${relative(src, file)}:${at + 1}`)
    })
  }
  assert.deepEqual(found, [], "a coarser or shorter movement belongs into battery-mode.ts, which alone holds the saving mode")
  for (const [, selector] of batteryModeStyles.matchAll(/([^{}]+)\{[^{}]*(?:steps\(|\* 0\.|transition: none)[^{}]*\}/g)) {
    for (const one of selector!.replace(/:is\((?:[^()]|\([^()]*\))*\)/g, "").split(",")) assert.match(one, /:root\[data-battery-mode="saving"\] \.terminal-os/, `${one.trim()} also changes the normal mode`)
  }
  assert.equal(batteryMode(document), "normal")
  setBatteryMode(document, "saving"); assert.equal(document.documentElement.dataset.batteryMode, "saving"); assert.equal(batteryMode(document), "saving")
  setBatteryMode(document, "normal"); assert.equal(batteryMode(document), "normal")
})

test("row 1394: endless phone indicators never jump and animate only what the compositor draws alone", () => {
  const css = [stylesheet, designSystemStyles, terminalOsStyles, phoneShellStyles].join("\n")
  for (const name of ["kernel-browser-tab-loading-bar", "kernel-browser-tab-loading-spin", "room-card-spin", "kernel-dot-spin", "app-view-progress-slide", "store-progress-spin", "freeform-spin", "freeformWorkingSweep", "freeformBadgeWorkingSweep", "loading-mark-shine", "ap-breathe"]) {
    const at = css.indexOf(`@keyframes ${name}`); if (at < 0) continue
    let depth = 0, end = css.indexOf("{", at); do { depth += css[end] === "{" ? 1 : css[end] === "}" ? -1 : 0; end++ } while (depth)
    for (const [, property] of css.slice(css.indexOf("{", at) + 1, end - 1).matchAll(/[{;]\s*([a-z-]+)\s*:/g)) assert.match(property!, /^(transform|opacity)$/, `${name} animates ${property}`)
  }
})

test("row 1433: the phone lock screen has no blur", () => {
  assert.match(
    lockScreenStyles,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.terminal-os \.device-lock-screen,\s*\.terminal-os \.phone-status-bar\[data-locked="true"\]\s*\{\s*--frost:\s*none;\s*\}/,
    "phone lock screen sets --frost: none for all lock surfaces and pseudo-elements",
  )
  const mediaMatch = /@media \(max-width: 700px\)\s*\{([\s\S]*)\}\s*$/.exec(lockScreenStyles)
  assert.ok(mediaMatch, "lockScreenStyles ends with @media (max-width: 700px) phone block")
  const baseCss = lockScreenStyles.slice(0, mediaMatch.index)
  const phoneCss = mediaMatch[1]

  const phoneNoBlurSelectors: string[] = []
  for (const m of phoneCss.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    const body = m[2]
    if (/backdrop-filter:\s*none;/.test(body) && /-webkit-backdrop-filter:\s*none;/.test(body)) {
      phoneNoBlurSelectors.push(...m[1].split(",").map(s => s.trim()).filter(Boolean))
    }
  }
  assert.ok(phoneNoBlurSelectors.length > 0, "phone media query includes explicit backdrop-filter: none rules")

  let checkedBaseSelectors = 0
  for (const m of baseCss.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    const declarations = m[2].split(";").map(d => d.trim())
    const setsBlur = declarations.some(d => {
      const propMatch = /^(?:-webkit-)?backdrop-filter\s*:\s*(.+)$/.exec(d)
      return propMatch !== null && propMatch[1].trim() !== "none"
    })
    if (!setsBlur) continue
    const selectors = m[1].split(",").map(s => s.trim()).filter(Boolean)
    for (const sel of selectors) {
      checkedBaseSelectors++
      const baseSpec = selectorSpecificity(sel)
      const matched = phoneNoBlurSelectors.some(override => {
        const overrideSpec = selectorSpecificity(override)
        if (compareSpecificity(overrideSpec, baseSpec) < 0) return false
        if (override === sel) return true
        return override === ".terminal-os .device-lock-screen *"
          && !sel.includes("::")
          && !sel.includes(".phone-status-bar")
      })
      assert.ok(
        matched,
        `phone @media block must override "${sel}" (specificity ${baseSpec.join(",")}) with equal-or-higher specificity backdrop-filter: none`,
      )
    }
  }
  assert.ok(checkedBaseSelectors >= 7, `expected to verify all lock-screen backdrop-filter selectors (checked ${checkedBaseSelectors})`)
})

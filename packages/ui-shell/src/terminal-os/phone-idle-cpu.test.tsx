// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"

import { stylesheet } from "../styles.js"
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

test("row 1433: KernelStatus SVG and empty connecting/reconnecting dots both use discrete 8-step rotation", async () => {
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
      /\.terminal-os \.kernel-status-dot svg\s*\{[^}]*animation:\s*kernel-dot-spin[^}]*steps\(8,\s*end\)/,
      "single SVG rotates in 8 discrete steps",
    )
    assert.doesNotMatch(
      terminalOsStyles,
      /kernel-status-ray/,
      "removes uncompositable 8-line opacity animation",
    )
    assert.match(
      terminalOsStyles,
      /\.terminal-os \.kernel-status-dot:is\(\.connecting,\s*\.reconnecting\):empty\s*\{[^}]*animation:\s*kernel-dot-spin[^}]*steps\(8,\s*end\)/,
      "empty route status dots must also rotate in 8 discrete steps instead of 60fps linear",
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

test("row 1433: hidden phone dock, hidden retained AppViews and inert surfaces pause descendant animations, and the locked shell is skipped whole", () => {
  const pauseRule = /\.terminal-os\s+:is\(([^)]*(?:\([^)]*\)[^)]*)*)\)\s*\*,\s*[\s\S]*?animation-play-state:\s*paused\s*!important;/.exec(terminalOsStyles)
  assert.ok(pauseRule, "terminalOsStyles has a paused-animation rule")
  const selectors = pauseRule[1]
  for (const required of [
    '.desktop[data-desk-active="false"]',
    ".desktop-home[inert]",
    "[hidden]",
    "[inert]",
    '.shell[data-phone-window="true"] > .dock',
    '.shell[data-phone-switcher="true"] > .desktop',
    '.shell[data-phone-switcher="true"] :is(.prompt-bar, .dock)',
  ]) {
    assert.ok(
      selectors.includes(required),
      `paused-animation selector must cover ${required} so hidden/off-screen animations cannot burn CPU`,
    )
  }
  // Row 2335: a rule for everything inside the shell would work out every window anew at each lock and unlock.
  assert.match(terminalOsStyles, /\.shell\[data-shell-locked="true"\] \{ content-visibility: hidden; \}/)
  assert.doesNotMatch(selectors, /data-shell-locked/)
})

test("row 1433: phone stylesheet steps live shimmer, spinners, and pulses at low discrete cadence and disables lock-screen blur", () => {
  assert.match(
    phoneShellStyles,
    /\.room-card-state\.working[^}]*steps\(8,\s*end\)/,
    "phone working spinner uses stepped transform animation",
  )
  assert.match(
    phoneShellStyles,
    /\.ap-step\.live\s*>\s*\.ap-step-row\s+\.ap-what[\s\S]*?\.freeform-blob-title\[data-running="true"\][^{]*\{[^}]*animation-timing-function:\s*steps\(4,\s*end\)/,
    "phone steps ap-shimmer and freeform-title-shimmer to discrete low-cadence opacity steps",
  )
  assert.match(
    phoneShellStyles,
    /\.carry-token\.working::before[\s\S]*?\.files-transfer-spinner[\s\S]*?\.store-progress-ring\[data-indeterminate="true"\][^{]*\{[^}]*animation-timing-function:\s*steps\(8,\s*end\)/,
    "phone steps secondary spinners (carry token, files transfer, store ring) at 8-step cadence",
  )
  assert.match(
    phoneShellStyles,
    /\.ap-skeleton[\s\S]*?\.app-view-progress\.is-indeterminate\s+\.app-view-progress-bar[\s\S]*?\.session-working-meter::before[^{]*\{[^}]*animation-timing-function:\s*steps\(4,\s*end\)/,
    "phone steps skeleton, progress bar, and working-meter pulses at discrete low cadence",
  )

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

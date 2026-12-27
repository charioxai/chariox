// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { freeformMarkdownStyles } from "../styles/freeform/markdown.js"
import { paneStyles } from "./pane-styles.js"

// MP-08 dataplane W2 hosted: a reopened transcript drew its first turns at the 140 px estimate of content-visibility, then at their
// size a frame later, which moved the latest answer (CLS 0.06). The browser lays out the turns near the viewport before the first frame
// (scripts/agent-pane-long-transcript-browser-regression.mjs), so only the latest and the live turn are kept laid out wherever they are.
test("MP-08 the latest and the live turn stay laid out; older turns keep the offscreen estimate", () => {
  const rule = /\n(\.ap-turn\.live[^{}\n]*)\{ content-visibility: visible; \}/.exec(paneStyles)
  assert.ok(rule, "a rule keeps turns laid out")
  assert.deepEqual(rule[1].split(",").map(selector => selector.trim()), [".ap-turn.live", ".ap-turn.latest"])
  assert.match(paneStyles, /\.ap-turn \{[^}]*content-visibility: auto;/, "older turns keep the offscreen estimate, so a long history stays cheap")
})

// Row 1368: once a newer turn arrives, earlier `.ap-turn` rows settle to `content-visibility: auto`, which implies
// `contain: paint`. A 1.5em left padding lets 2- and 3-digit ordered-list markers ("16.", "20.", "25.", "100.")
// paint left of `.ap-turn`'s border box in Bitstream Vera Sans and get clipped (".6.", "!0.", "!5.").
test("MP-08 settled turns with content-visibility: auto leave room for multi-digit ordered list markers", () => {
  const apOl = /\.ap-md\s+ol\s*\{([^}]*)\}/.exec(paneStyles)
  assert.ok(apOl, ".ap-md ol sets its own padding-left")
  const apOlEm = /padding-left:\s*([\d.]+)em/.exec(apOl[1]!)
  assert.ok(apOlEm && Number(apOlEm[1]) >= 2.6, `.ap-md ol needs >= 2.6em padding-left so 2- and 3-digit markers never clip inside content-visibility: auto, got ${apOl[1]}`)
  assert.match(paneStyles, /\.ap-md\s+ul\s*\{[^}]*padding-left:\s*1\.5em;/, ".ap-md ul keeps 1.5em so task checkboxes (.ap-task) stay aligned")

  const ffOl = /\.freeform-markdown\s+ol\s*\{([^}]*)\}/.exec(freeformMarkdownStyles)
  assert.ok(ffOl, ".freeform-markdown ol sets its own padding-left")
  const ffOlEm = /padding-left:\s*([\d.]+)em/.exec(ffOl[1]!)
  assert.ok(ffOlEm && Number(ffOlEm[1]) >= 2.6, `.freeform-markdown ol needs >= 2.6em padding-left, got ${ffOl[1]}`)
  assert.match(freeformMarkdownStyles, /\.freeform-markdown\s+ul\s*\{[^}]*padding-left:\s*1\.5em;/, ".freeform-markdown ul keeps 1.5em")
})

// Row 1722: at 390 px "sent at 7:14 AM · cancelled after 12s" was cut in both parts at once, because the hidden Edit button kept its
// own place at the end of the line. On a phone the words get the whole width and wrap when they need more; nothing of them is cut.
test("row 1722: on a phone the line under a prompt wraps instead of cutting its words, and Edit takes no width of its own", () => {
  const phone = /@media \(max-width: 700px\) \{\n(\.ap-info > \.ap-meta [\s\S]*?)\n\}\n/.exec(paneStyles)?.[1]
  assert.ok(phone, "the phone has its own rules for the line")
  assert.match(phone, /\.ap-info > \.ap-meta \{ flex-wrap: wrap;/)
  // 4 px padding on both sides of the icon, 7 px gap to the clock, 4 px pulled out to the left: together no width.
  assert.match(phone, /\.ap-edit \{ order: -1; margin-left: -4px; margin-right: calc\(-11px - var\(--ap-icon\)\); \}/)
  assert.match(paneStyles, /\.ap-info \.ap-edit \{[^}]*padding: var\(--size-4\);/)
  assert.match(paneStyles, /\.ap-meta \{[^}]*gap: var\(--size-7\);/)
  assert.match(phone, /:has\(> \.ap-edit\) > svg \{ visibility: hidden; \}/, "the clock gives its place while Edit shows")
})

test("choosing a pane in a Room sets its colour only where it shows, never on the conversation, whose every element would inherit it", () => {
  const rules = [...paneStyles.replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/([^{}]+)\{([^{}]*--ap-surface: var\(--pane-active-surface\)[^{}]*)\}/g)].flatMap(rule => rule[1]!.split(/,(?![^(]*\))/).map(selector => selector.trim()))
  const inRoom = rules.filter(selector => selector.includes(".strip-pane >"))
  assert.deepEqual(rules.filter(selector => !inRoom.includes(selector)), [".terminal-os :not(.strip-pane) > .agent-pane.pane-active .agent-terminal.ap"])
  // What reads the colour: a box of its own, or a fade drawn by ::before and ::after.
  assert.ok(inRoom.length > 0 && inRoom.every(selector => /(::before|::after|:is\(\.ap-clock, \.pane-transcript-prompt\))$/.test(selector)), inRoom.join("\n"))
})

test("row 2696: phone AgentPane transcript controls meet 44px touch targets without overlap", () => {
  const blocks = [...paneStyles.matchAll(/@media \(max-width: 700px\) \{([\s\S]*?)\n\}/g)].map(m => m[1]!)
  const phoneTouch = blocks.find(block => block.includes(".ap-btn"))
  assert.ok(phoneTouch, "paneStyles defines a @media (max-width: 700px) touch-target block for AgentPane controls")
  assert.match(phoneTouch, /\.ap-btn/, "phone touch block covers .ap-btn")
  assert.match(phoneTouch, /\.ap-jump/, "phone touch block covers .ap-jump")
  assert.match(phoneTouch, /\.ap-code-head\s+\.work-icon-action/, "phone touch block covers .ap-code-head copy button")
  assert.match(phoneTouch, /\.ap-code-more/, "phone touch block covers .ap-code-more")
  assert.match(phoneTouch, /button\.ap-step-row/, "phone touch block covers button.ap-step-row")
  assert.match(phoneTouch, /\.ap-wait-pinned\s+\.ap-wait-stop/, "phone touch block covers .ap-wait-pinned .ap-wait-stop")
  assert.doesNotMatch(phoneTouch, /:has\(/, "phone touch block uses no :has() selectors")
})

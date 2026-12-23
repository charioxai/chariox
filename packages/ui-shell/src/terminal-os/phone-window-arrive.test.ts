// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { arriveWindow, readyWindow } from "./phone-window-arrive.js"
import { phoneShellStyles } from "./phone-shell-styles.js"

function desk() {
  const page = document.createElement("div")
  page.innerHTML = `<div class="shell"><main class="desktop" data-desk-active="false"><div class="window-layer"><section class="window-frame" hidden data-window-id="a"></section></div></main>
    <main class="desktop" data-desk-active="true"><div class="window-layer"><section class="window-frame" hidden data-window-id="a"></section><section class="window-frame" hidden data-window-id="app" data-has-app-view></section></div></main>
    <div class="prompt-bar"></div><div class="list"></div></div>`
  document.body.append(page)
  const [other, chosen, app] = [...page.querySelectorAll<HTMLElement>(".window-frame")]
  return { page, other: other!, chosen: chosen!, app: app!, prompt: page.querySelector<HTMLElement>(".prompt-bar")!, list: page.querySelector(".list")! }
}

test("row 1394: the window of the middle card is drawn unseen while the list is at rest, and only that one", () => {
  const { page, other, chosen, app, list } = desk()
  try {
    const rest = readyWindow(list, "a")
    assert.equal(chosen.dataset.phonePrewarm, "true")
    assert.equal(other.dataset.phonePrewarm, undefined, "the window of another desk stays put away")
    rest?.()
    assert.equal(chosen.dataset.phonePrewarm, undefined)
    assert.equal(readyWindow(list, "app"), undefined, "an app draws its own window")
    assert.equal(app.dataset.phonePrewarm, undefined)
  } finally { page.remove() }
})

test("row 1394: a chosen window and the input bar move in with the tap, not when the page has shown the window", async () => {
  const { page, chosen, prompt, list } = desk()
  try {
    arriveWindow(list, "a")
    assert.equal(chosen.hidden, true, "the page has not shown the window yet")
    assert.equal(chosen.dataset.phoneArriving, "true")
    assert.equal(prompt.style.transform, "var(--prompt-window-place)")
    chosen.hidden = false
    await new Promise(resolve => setTimeout(resolve, 0))
    assert.equal(chosen.dataset.phoneArriving, undefined)
    assert.equal(prompt.style.transform, "")
  } finally { page.remove() }
})

test("row 1394: a list closed on the way in puts the window away again", () => {
  const { page, chosen, prompt, list } = desk()
  try {
    arriveWindow(list, "a")?.()
    assert.equal(chosen.dataset.phoneArriving, undefined)
    assert.equal(prompt.style.transform, "")
  } finally { page.remove() }
})

test("row 1394: the movement of a chosen window goes on when the page shows it", () => {
  const movement = (rule: RegExp) => rule.exec(phoneShellStyles)?.[1]
  const tapped = movement(/\.window-frame\[hidden\]\[data-phone-arriving="true"\][^{]*\{[^}]*?animation: ([^;]+);/)
  const shown = movement(/> \.window-layer > \.window-frame:not\(\[hidden\]\) \{\s*animation: (phone-window-enter[^;]+);/)
  assert.ok(tapped)
  assert.equal(tapped, shown, "another name or time would start the movement again")
})

test("row 1394: a chosen window comes in over the open one and stays when the page is slow to show it", () => {
  const rule = (mark: string) => new RegExp(`(\\.terminal-os \\.shell \\.window-frame\\[hidden\\]\\[data-phone-${mark}="true"\\][^{]*)\\{([^}]*)\\}`).exec(phoneShellStyles)!
  const unseen = rule("prewarm"), arriving = rule("arriving")
  assert.match(unseen[2]!, /opacity: 0\.001/)
  assert.match(arriving[2]!, /[^-]opacity: 1;/, "both marks stand on the window until the list is gone")
  assert.ok(arriving.index > unseen.index && arriving[1]!.replace("arriving", "prewarm") === unseen[1], "of two rules as strong, the later one holds")
  assert.match(arriving[2]!, /z-index: 2 !important/, "a put-away window has z-index -1 on itself")
})

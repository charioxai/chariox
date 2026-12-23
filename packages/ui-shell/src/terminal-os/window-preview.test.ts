// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { windowPreview } from "./window-preview.js"

/** A Room's window as a phone shows it: one agent in view, one beside it, a closed dialog and a hidden part. */
function open(t: TestContext) {
  const source = document.body.appendChild(document.createElement("div")), surface = document.body.appendChild(document.createElement("div"))
  source.innerHTML = `<header>Room</header><div class="strip"><div class="strip-pane" data-strip-pane="one"><div class="talk"><p>first</p></div></div><div class="strip-pane" data-strip-pane="two" data-out-of-view="true"><div class="talk"><p>second</p><input value="b"></div></div></div><p hidden>away</p><dialog><p>asks</p></dialog><footer><input value="a"></footer>`
  const preview = windowPreview(source, surface)
  t.after(() => { preview.close(); source.remove(); surface.remove() })
  const settled = () => new Promise(resolve => setTimeout(resolve, 20))
  return { source, pane: (id: string) => source.querySelector<HTMLElement>(`[data-strip-pane="${id}"]`)!, shows: () => surface.textContent, inputs: () => [...surface.querySelectorAll("input")].map(input => input.value), settled }
}

test("a window's small picture holds what the window shows, and no agent's pane beside the ones in view", t => {
  const window = open(t)
  assert.equal(window.shows(), "Roomfirst")
  assert.deepEqual(window.inputs(), ["a"])
})

test("the picture follows when another agent comes into view", async t => {
  const window = open(t)
  window.pane("one").setAttribute("data-out-of-view", "true"); window.pane("two").removeAttribute("data-out-of-view")
  await window.settled()
  assert.equal(window.shows(), "Roomsecond")
  assert.deepEqual(window.inputs(), ["b", "a"])
})

test("each part of the picture stays joined to its own part of the window past what is left out", async t => {
  const window = open(t)
  window.source.querySelector("footer input")!.setAttribute("data-mark", "last"); window.pane("one").querySelector("p")!.firstChild!.nodeValue = "changed"
  await window.settled()
  assert.equal(window.shows(), "Roomchanged")
  const field = window.source.querySelector<HTMLInputElement>("footer input")!
  field.value = "typed"; field.dispatchEvent(new (document.defaultView!.Event)("input", { bubbles: true }))
  assert.deepEqual(window.inputs(), ["typed"])
})

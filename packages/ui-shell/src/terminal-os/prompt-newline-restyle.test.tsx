// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { dockStyles } from "./dock-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { mount } from "./shell-test-support.js"

// jsdom gives a field no line height, so the Prompt bar uses its own 18px.
const lineHeight = 18
const css = prototypeStyles + dockStyles

test("row 2991: a new line in the wide Prompt field does not restyle the whole page", async t => {
  const shell = await mount(t, { compact: false })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  const view = shell.doc.defaultView!
  const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const root = field.closest<HTMLElement>(".shell")!
  // jsdom lays nothing out: a window with room above the Prompt box, and one line for each line of text.
  const rect = (element: Element, bottom: number, height: number) => Object.defineProperty(element, "getBoundingClientRect", { configurable: true, value: () => ({ top: bottom - height, bottom, height, left: 0, right: 600, width: 600, x: 0, y: bottom - height }) })
  rect(field.closest(".prompt-box")!, 700, 80)
  rect(field, 650, lineHeight)
  rect(shell.doc.querySelector(".system-bar")!, 40, 40)
  Object.defineProperty(field, "scrollHeight", { configurable: true, get: () => field.value.split("\n").length * lineHeight })
  const variables = () => new Map(Array.from(root.style).filter(name => name.startsWith("--")).map(name => [name, root.style.getPropertyValue(name)]))
  const write = async (text: string) => {
    await act(async () => {
      Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!.set!.call(field, text)
      field.dispatchEvent(new view.Event("input", { bubbles: true }))
    })
  }
  await act(async () => { field.focus() })
  await write("a")
  const before = variables()
  await write("a\nb\nc")
  assert.equal(field.style.height, `${3 * lineHeight}px`)
  const changed = [...variables()].filter(([name, value]) => before.get(name) !== value)
  assert.deepEqual(changed.map(([, value]) => value), [`${2 * lineHeight}px`], "the shell is told how much the box grew")
  const name = changed[0]![0]

  // A variable every element inherits makes the browser style the whole page again, long conversations included.
  assert.match(css, new RegExp(`@property ${name} \\{[^}]*inherits: false;`), `${name} is inherited by the whole page`)
  // What reads it stays where it was: the grid's prompt row in each of its forms, and the docked agents panel's foot.
  const grids = css.split("\n").filter(line => line.includes("grid-template:") && line.includes('"dock prompt"'))
  assert.equal(grids.length, 3)
  for (const rule of grids) assert.ok(rule.includes(`calc(var(--prompt-h) + var(${name}, var(--prompt-overlay-extra)))`), rule)
  assert.ok(css.includes(`bottom: calc(var(--prompt-h) + var(${name}, var(--prompt-overlay-extra)) + var(--density-gap) * 2);`))
  // The panel is two steps below the shell, and each step has to take the value over.
  assert.ok(css.includes(`.terminal-os .agents-panel-host, .terminal-os .agents-panel { ${name}: inherit; }`))
  for (const panel of shell.doc.querySelectorAll("[data-agents-panel]")) {
    assert.equal(panel.parentElement?.className, "agents-panel-host")
    assert.ok(panel.parentElement?.parentElement === root)
  }
})

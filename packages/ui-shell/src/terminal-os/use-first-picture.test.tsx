// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { useFirstPicture } from "./use-first-picture.js"

const settle = () => act(() => new Promise<void>(done => setTimeout(done, 5)))

function define(t: TestContext, target: object, name: string, value: unknown) {
  const before = Object.getOwnPropertyDescriptor(target, name)
  Object.defineProperty(target, name, { configurable: true, writable: true, value })
  t.after(() => { if (before) Object.defineProperty(target, name, before); else Reflect.deleteProperty(target, name) })
}

async function draw(t: TestContext, wait: boolean, visibility: string) {
  const frames: (() => void)[] = []
  define(t, document, "visibilityState", visibility)
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  define(t, globalThis, "requestAnimationFrame", (run: () => void) => frames.push(run))
  define(t, globalThis, "cancelAnimationFrame", () => {})
  const Part = () => <p>{useFirstPicture(wait) ? "whole" : "frame"}</p>
  await act(async () => root.render(<Part />))
  return { frames, text: () => host.textContent }
}

test("a part waits for the picture of what is around it", async t => {
  const { frames, text } = await draw(t, true, "visible")
  await settle()
  assert.equal(text(), "frame", "no picture yet")
  frames.forEach(run => run())
  assert.equal(text(), "frame", "not in the frame itself, which would hold that picture back")
  await settle()
  assert.equal(text(), "whole")
})

for (const [where, wait, visibility] of [["where it need not wait", false, "visible"], ["on a page nobody sees, which gets no pictures", true, "hidden"]] as const) {
  test(`it is whole at once ${where}`, async t => {
    const { frames, text } = await draw(t, wait, visibility)
    assert.deepEqual([frames.length, text()], [0, "whole"])
  })
}

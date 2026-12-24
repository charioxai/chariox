// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore } from "@chariox/terminal-domain"
import { DataProvider } from "./data/data-context.js"
import { useInboxCardState, type InboxEntry } from "./data/use-person-inbox.js"
import { arrangement, mount } from "./shell-test-support.js"

const refusal = "local transport `durable_state.fenced` failed: This machine can no longer save. Its notice in the Notification center says what to do now. (code=saving_stopped retryable=false)"

test("row 2135 a Room that cannot be opened because the machine can no longer save says so, instead of loading for ever", async t => {
  const shell = await mount(t, { shell: arrangement([]), beforeStart: ({ kernel }) => { kernel.attachRefusal = refusal } })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  const lines = shell.doc.querySelectorAll("[data-saving-stopped]")
  assert.equal(lines.length, 1)
  assert.equal(lines[0]!.textContent, "This machine can no longer save, so this Room cannot be opened.Its notice in the Notification center says what to do now.")
  assert.equal(shell.doc.querySelector(".agent-pane .ap-skeleton"), null, "nothing is loading any more")
})

test("row 2135 looking at the notices of a machine that can no longer save raises no second message; a refused press still does", async t => {
  const said: string[] = []
  let change!: ReturnType<typeof useInboxCardState>["change"]
  const navigator = { requestKernel: async () => { throw new Error(refusal) } }
  const Probe = () => { change = useInboxCardState(navigator as never, message => { said.push(message) }).change; return null }
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<DataProvider store={createDataStore({ principal: "person-1", persistence: null })}><Probe /></DataProvider>))
  const entry = { kernel: { id: "k1" }, card: { cardId: "n1" } } as unknown as InboxEntry
  await act(async () => { await change.run([entry], { seen: true }) })
  assert.deepEqual(said, [])
  await act(async () => { await change.run([entry], { dismiss: true }) })
  assert.equal(said.length, 1)
  assert.match(said[0]!, /^Couldn’t dismiss notification: This machine can no longer save\./)
  assert.doesNotMatch(said[0]!, /durable|code=/)
})

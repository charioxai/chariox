// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, createElement } from "react"
import { createRoot } from "react-dom/client"
import { FilesIcons, FilesList } from "./files-list.js"

const nothing = () => {}
const context = { selected: new Set(), cut: new Set(), pick: nothing, open: nothing, menu: nothing, drag: { dragging: new Set(), over: null, hint: null, start: nothing, end: nothing, target: () => ({}) } } as never
const files = Array.from({ length: 300 }, (_, index) => ({ path: `/a/${index}`, name: `file ${index}`, kind: "file", size: index, modifiedMs: null }))

for (const [name, View, row] of [["list", FilesList, "tbody tr"], ["icons", FilesIcons, ".files-tile"]] as const) test(`the first file of a long folder goes, every other row stays on the screen (${name})`, async t => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const show = (entries: readonly object[]) => act(async () => { root.render(createElement(View, { current: { listing: { path: "/a", entries }, refusal: null } as never, context })) })
  await show(files)
  assert.equal(host.querySelectorAll(row).length, 300)
  let gone = 0
  const watch = new window.MutationObserver(records => { for (const record of records) gone += record.removedNodes.length })
  watch.observe(host, { childList: true, subtree: true })
  await show(files.slice(1))
  for (const record of watch.takeRecords()) gone += record.removedNodes.length
  watch.disconnect()
  assert.equal(host.querySelectorAll(row).length, 299)
  assert.equal(gone, 1, "only the row of the file that went")
})

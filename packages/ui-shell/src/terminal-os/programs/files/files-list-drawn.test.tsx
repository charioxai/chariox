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

test("row 2120: FilesList preserves kernel natural order by default and when sorting by Name", async t => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const numbered = [
    { path: "/a/dir-1", name: "dir-1", kind: "directory", size: 0, modifiedMs: null },
    { path: "/a/dir-2", name: "dir-2", kind: "directory", size: 0, modifiedMs: null },
    { path: "/a/dir-10", name: "dir-10", kind: "directory", size: 0, modifiedMs: null },
    { path: "/a/file-1", name: "file-1", kind: "file", size: 1, modifiedMs: null },
    { path: "/a/file-2", name: "file-2", kind: "file", size: 2, modifiedMs: null },
    { path: "/a/file-10", name: "file-10", kind: "file", size: 10, modifiedMs: null },
    { path: "/a/file-100", name: "file-100", kind: "file", size: 100, modifiedMs: null },
  ]
  const names = () => [...host.querySelectorAll("tbody tr .files-name")].map(el => el.textContent)
  await act(async () => { root.render(createElement(FilesList, { current: { listing: { path: "/a", entries: numbered }, refusal: null } as never, context })) })
  assert.deepEqual(names(), ["dir-1", "dir-2", "dir-10", "file-1", "file-2", "file-10", "file-100"])
  const nameSort = host.querySelector<HTMLButtonElement>("thead th:first-child button")!
  await act(async () => { nameSort.click() })
  assert.deepEqual(names(), ["dir-1", "dir-2", "dir-10", "file-1", "file-2", "file-10", "file-100"])
  await act(async () => { nameSort.click() })
  assert.deepEqual(names(), ["dir-10", "dir-2", "dir-1", "file-100", "file-10", "file-2", "file-1"])
})

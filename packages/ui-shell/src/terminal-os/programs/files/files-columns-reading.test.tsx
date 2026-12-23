// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A folder's column comes with its files. While it is read, the columns before stay; only a slow folder shows a column with the waiting mark.
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { createRoot } from "react-dom/client"

test("no empty column stands while a folder is read", async t => {
  const dom = new JSDOM('<!doctype html><div id="root"></div>', { pretendToBeVisual: true })
  const names = ["window", "document", "Node", "HTMLElement", "Element", "IS_REACT_ACT_ENVIRONMENT"] as const
  const scope = globalThis as unknown as Record<string, unknown>, before = names.map(name => scope[name])
  for (const name of names) scope[name] = name === "IS_REACT_ACT_ENVIRONMENT" ? true : name === "window" ? dom.window : (dom.window as unknown as Record<string, unknown>)[name]
  const { FilesColumns } = await import("./files-columns.js")
  const root = createRoot(dom.window.document.getElementById("root")!)
  t.after(async () => { await act(async () => root.unmount()); names.forEach((name, index) => { scope[name] = before[index] }); dom.window.close() })
  const none = { listing: null, refusal: null }, folder = (path: string, name: string) => ({ listing: { entries: [{ path: `${path}/${name}`, name, kind: "directory" }] }, refusal: null })
  const context = { selected: new Set(), cut: new Set(), pick() {}, open() {}, menu() {}, drag: { dragging: new Set(), over: null, hint: null, start() {}, end() {}, target: () => ({}) } } as never
  const show = (chain: string[], reads: Record<string, unknown>) => act(async () => root.render(<FilesColumns chain={chain} reads={new Map(Object.entries(reads)) as never} active={null} context={context} viewer={null} />))
  const columns = () => [...dom.window.document.querySelectorAll("[data-files-column]")].map(column => `${column.getAttribute("data-files-column")}:${column.querySelectorAll(".files-row").length}${column.querySelector(".trail") ? "*" : ""}`)
  const a = folder("/a", "b"), b = folder("/a/b", "c")
  await show(["/a"], { "/a": a }); assert.deepEqual(columns(), ["/a:1"])
  await show(["/a", "/a/b"], { "/a": a, "/a/b": none }); assert.deepEqual(columns(), ["/a:1*"], "the pressed folder is marked at once, no empty column")
  await show(["/a", "/a/b"], { "/a": a, "/a/b": b }); assert.deepEqual(columns(), ["/a:1*", "/a/b:1"])
  await show(["/a", "/a/b", "/a/b/c"], { "/a": a, "/a/b": b, "/a/b/c": none })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 350)) })
  assert.deepEqual(columns(), ["/a:1*", "/a/b:1*", "/a/b/c:0"], "a slow folder gets its column with the mark")
  assert.ok(dom.window.document.querySelector('[data-files-column="/a/b/c"]')!.childElementCount > 0)
})

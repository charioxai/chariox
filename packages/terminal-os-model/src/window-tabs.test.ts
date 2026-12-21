// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { detachTab, mergeFrames, moveTab, tabsForFrame, type WindowFrame, type WindowTab } from "./window-tabs.js"

const tab = (id: string, kind = "room"): WindowTab => ({ id, kind, title: id })
const group = (id: string, ids: string[]): WindowFrame => ({ id, tabs: ids.map(item => tab(item)), activeTabId: ids[0], x: 10, y: 20, w: 600, h: 400 })

test("dropping a standalone window on another header merges and closes the source frame", () => {
  const target = group("group", ["one", "two"])
  const source: WindowFrame = { ...tab("three", "workflow"), x: 80, y: 90, w: 470, h: 340 }
  const result = mergeFrames([target, source], source.id, target.id)
  assert.ok(result)

  assert.deepEqual(result.windows.map(frame => frame.id), ["group"])
  assert.deepEqual(tabsForFrame(target).map(item => item.id), ["one", "two", "three"])
  assert.equal(target.activeTabId, "three")
})

test("merging into a standalone frame creates a tab group without a circular tab", () => {
  const target: WindowFrame = { ...tab("one"), x: 10, y: 20, w: 500, h: 360 }
  const source = group("source", ["two", "three"])
  const result = mergeFrames([target, source], source.id, target.id)
  assert.ok(result)

  assert.deepEqual(tabsForFrame(result.target).map(item => item.id), ["one", "two", "three"])
  assert.notEqual(tabsForFrame(result.target)[0], result.target)
  assert.equal(result.target.x, 10)
})

test("a tab can be reordered inside its header", () => {
  const frame = group("group", ["one", "two", "three"])
  moveTab([frame], frame.id, "three", frame.id, "one")

  assert.deepEqual(tabsForFrame(frame).map(item => item.id), ["three", "one", "two"])
  assert.equal(frame.activeTabId, "three")
})

test("a tab can move to another frame and the source selects its neighbor", () => {
  const source = group("source", ["one", "two"])
  const target = group("target", ["three"])
  source.activeTabId = "one"
  const result = moveTab([source, target], source.id, "one", target.id, "three")
  assert.ok(result)

  assert.deepEqual(tabsForFrame(source).map(item => item.id), ["two"])
  assert.equal(source.activeTabId, "two")
  assert.deepEqual(tabsForFrame(target).map(item => item.id), ["one", "three"])
  assert.equal(result.target.activeTabId, "one")
})

test("detaching a tab creates a standalone frame and removes it from the group", () => {
  const source = group("source", ["one", "two"])
  const geometry = { x: 180, y: 120, w: 600, h: 400, z: 9, minimized: false, maximized: false }
  const result = detachTab([source], source.id, "one", geometry)
  assert.ok(result)

  assert.deepEqual(tabsForFrame(source).map(item => item.id), ["two"])
  assert.equal(source.activeTabId, "two")
  assert.equal(result.detached.id, "one")
  assert.equal(result.detached.tabs, undefined)
  assert.deepEqual(result.windows.map(frame => frame.id), ["source", "one"])
  assert.equal(result.detached.x, 180)
})

test("bundling then detaching the original tab keeps both frames addressable and re-bundleable", () => {
  const dense: WindowFrame = { ...tab("dense"), x: 10, y: 20, w: 600, h: 400 }
  const redesign: WindowFrame = { ...tab("redesign"), x: 80, y: 90, w: 600, h: 400 }
  const bundled = mergeFrames([dense, redesign], "redesign", "dense")
  assert.ok(bundled)
  const detached = detachTab(bundled.windows, "dense", "dense", { x: 120, y: 100, w: 600, h: 400 })
  assert.ok(detached)
  assert.equal(new Set(detached.windows.map(frame => frame.id)).size, 2, "original tab must not duplicate its old frame ID")
  assert.equal(tabsForFrame(detached.detached)[0]?.id, "dense", "agent/tab identity must survive detachment")
  const remaining = detached.windows.find(frame => frame !== detached.detached)
  assert.ok(remaining)
  const rebound = moveTab(detached.windows, remaining.id, "redesign", detached.detached.id)
  assert.ok(rebound)
  assert.equal(rebound.windows.length, 1)
  assert.deepEqual(tabsForFrame(rebound.target).map(item => item.id), ["dense", "redesign"])
})

test("repeated original and incoming tab detachments preserve unique windows and tab state", () => {
  const original: WindowFrame = { ...tab("original"), agents: ["Mara"], kernel: "A" }
  const incoming: WindowFrame = { ...tab("incoming"), agents: ["Scout"], kernel: "B" }
  let windows = mergeFrames([original, incoming], "incoming", "original")?.windows ?? []
  for (const id of ["original", "incoming", "original", "incoming"]) {
    const source = windows[0]
    assert.ok(source)
    const result = detachTab(windows, source.id, id, { x: 100, y: 120 })
    assert.ok(result)
  assert.ok(result)
    windows = result.windows
    assert.equal(new Set(windows.map(frame => frame.id)).size, windows.length)
    assert.deepEqual(windows.flatMap(tabsForFrame).map(item => item.id).sort(), ["incoming", "original"])
    const other = windows.find(frame => frame !== result.detached)
    assert.ok(other)
    windows = mergeFrames(windows, result.detached.id, other.id)?.windows ?? []
  }
  const tabs = windows.flatMap(tabsForFrame)
  assert.deepEqual(tabs.find(item => item.id === "original")?.agents, ["Mara"])
  assert.equal(tabs.find(item => item.id === "incoming")?.kernel, "B")
})

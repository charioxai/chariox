// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { FileEntry } from "@chariox/terminal-domain"

import { firstEntries, useDrawnEntries } from "./use-drawn-entries.js"

const files = (name: string, count: number) => Array.from({ length: count }, (_, index) => ({ path: `/${name}/${index}`, name: String(index), kind: "file" })) as unknown as readonly FileEntry[]

async function shower(t: TestContext) {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  const seen: number[] = []
  const View = ({ folder, entries, chosen }: { readonly folder: string | null; readonly entries: readonly FileEntry[]; readonly chosen?: string }) => { seen.push(useDrawnEntries(folder, entries, entry => entry.path === chosen).length); return null }
  const root = createRoot(document.body.appendChild(document.createElement("div")))
  t.after(async () => { await act(async () => root.unmount()) })
  return async (folder: string | null, entries: readonly FileEntry[], chosen?: string) => {
    seen.length = 0
    await act(async () => { root.render(<View folder={folder} entries={entries} {...(chosen ? { chosen } : {})} />) })
    return [Math.min(...seen), seen.at(-1)]
  }
}

test("a very large folder shows its first screen, then all of it, and a chosen row further down from the start", async t => {
  const show = await shower(t)
  assert.deepEqual(await show(null, []), [0, 0], "not read yet")
  assert.deepEqual(await show("/bin", files("bin", 3000)), [firstEntries, 3000])
  assert.deepEqual(await show("/lib", files("lib", 3000), "/lib/2000"), [3000, 3000])
  assert.deepEqual(await show("/home", files("home", 8)), [8, 8])
})

test("a very large folder on screen keeps its rows when its files or their order change", async t => {
  const show = await shower(t), bin = files("bin", 3000)
  await show("/bin", bin)
  assert.deepEqual(await show("/bin", files("bin", 3001)), [3001, 3001], "a file more at the end")
  assert.deepEqual(await show("/bin", bin.slice(1)), [2999, 2999], "its first file moved to Trash")
  assert.deepEqual(await show("/bin", [...files("new", 1), ...bin]), [3001, 3001], "a new file in the first place")
  assert.deepEqual(await show("/bin", [...bin].reverse()), [3000, 3000], "sorted the other way")
})

test("a very large folder opened again after another one shows its first screen first", async t => {
  const show = await shower(t), bin = files("bin", 3000)
  await show("/bin", bin)
  await show("/home", files("home", 8))
  assert.deepEqual(await show("/bin", bin), [firstEntries, 3000], "after a small folder")
  await show("/empty", [])
  assert.deepEqual(await show("/bin", bin), [firstEntries, 3000], "after an empty one")
})

test("a small folder that grows past the first screen keeps all its rows", async t => {
  const show = await shower(t)
  await show("/bin", files("bin", firstEntries))
  assert.deepEqual(await show("/bin", files("bin", firstEntries + 5)), [firstEntries + 5, firstEntries + 5])
})

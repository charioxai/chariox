// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { FileEntry } from "@chariox/terminal-domain"

import { firstEntries, useDrawnEntries } from "./use-drawn-entries.js"

const folder = (name: string, count: number) => Array.from({ length: count }, (_, index) => ({ path: `/${name}/${index}`, name: String(index), kind: "file" })) as unknown as readonly FileEntry[]

test("a very large folder shows its first screen, then all of it, and never fewer rows again", async t => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  const seen: number[] = []
  const View = ({ entries, chosen }: { readonly entries: readonly FileEntry[]; readonly chosen?: string }) => { seen.push(useDrawnEntries(entries, entry => entry.path === chosen).length); return null }
  const root = createRoot(document.body.appendChild(document.createElement("div")))
  t.after(async () => { await act(async () => root.unmount()) })
  const show = async (entries: readonly FileEntry[], chosen?: string) => { seen.length = 0; await act(async () => { root.render(<View entries={entries} {...(chosen ? { chosen } : {})} />) }); return [seen[0], seen.at(-1)] }
  assert.deepEqual(await show(folder("bin", 3000)), [firstEntries, 3000])
  assert.deepEqual(await show(folder("bin", 3001)), [3001, 3001], "read again, it keeps its rows")
  assert.deepEqual(await show(folder("lib", 3000), "/lib/2000"), [3000, 3000], "a chosen row further down is there from the start")
  assert.deepEqual(await show(folder("home", 8)), [8, 8])
})

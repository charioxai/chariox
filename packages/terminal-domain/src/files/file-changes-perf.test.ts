// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelLink } from "../platform/kernel-link.js"
import { FileChanges } from "./file-changes.js"

test("FileChanges skips duplicate watchResources RPCs when adding another listener to an already-watched path", async () => {
  const registeredSets: string[][] = []
  const link = {
    status: () => ({ state: "ready" }),
    onEvent: () => () => {},
    send: async () => ({}),
    watchResources: async (items: Array<{ params?: { paths?: string[] } }>) => {
      registeredSets.push([...(items[0]?.params?.paths ?? [])])
      return []
    },
    close: async () => {},
  } as unknown as KernelLink

  const changes = new FileChanges(() => link)
  try {
    const off1 = changes.watch("/repo/src", () => {})
    await new Promise((resolve) => setTimeout(resolve, 10))
    assert.deepEqual(registeredSets, [["/repo/src"]])

    const off2 = changes.watch("/repo/src", () => {})
    const off3 = changes.watch("/repo/src", () => {})
    await new Promise((resolve) => setTimeout(resolve, 10))
    assert.equal(
      registeredSets.length,
      1,
      "adding extra listeners on an already-watched path must not re-send watchResources",
    )

    // Removing one listener while others remain must also not re-send watchResources.
    off2()
    await new Promise((resolve) => setTimeout(resolve, 10))
    assert.equal(registeredSets.length, 1)

    // Removing the final listener unregisters the path.
    off1()
    off3()
    await new Promise((resolve) => setTimeout(resolve, 10))
    assert.equal(registeredSets.length, 2)
    assert.deepEqual(registeredSets[1], [])
  } finally {
    changes.close()
  }
})

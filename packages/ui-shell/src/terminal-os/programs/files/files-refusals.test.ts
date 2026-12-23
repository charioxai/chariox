// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"

test("row 1888: when only some items move, a protected folder is named with the plain reason", async () => {
  const { refusalsOf } = await import("./use-files-actions.js")
  assert.equal(refusalsOf([
    { path: "/home/me/data/", message: "`/home/me/data` holds this kernel's own state or Vault, which Files never replaces or deletes" },
    { path: "/home/me/a.txt", message: "`/home/me/a.txt` no longer exists" },
  ], "\n"), "data: Files does not replace or delete this folder: Chariox keeps its own data and the Vault in it.\n`/home/me/a.txt` no longer exists")
})

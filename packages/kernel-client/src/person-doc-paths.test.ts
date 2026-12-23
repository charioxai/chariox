// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import { type PersonDocOp, personDocTarget } from "./person-doc-paths.js"

test("personDocTarget rejects unknown operations and non-string paths while preserving valid targets", () => {
  assert.deepEqual(personDocTarget("themes.dark", "add"), { kind: "theme", theme: "dark" })
  assert.deepEqual(personDocTarget("themes.dark", "remove"), { kind: "theme", theme: "dark" })
  assert.equal(personDocTarget("themes.dark", "set"), null)
  assert.deepEqual(personDocTarget("themes.dark.name", "set"), { kind: "theme-name", theme: "dark" })
  assert.equal(personDocTarget("themes.dark.name", "add"), null)

  for (const badOp of ["", "delete", "upsert", "ADD", undefined]) {
    assert.equal(personDocTarget("themes.dark", badOp as PersonDocOp), null, String(badOp))
    assert.equal(personDocTarget("layout.desktop.dock.apps.term", badOp as PersonDocOp), null, String(badOp))
    assert.equal(personDocTarget("themes.dark.name", badOp as PersonDocOp), null, String(badOp))
  }

  assert.equal(personDocTarget(null as unknown as string, "add"), null)
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { dockOf, type LayoutSection } from "./dock.js"

test("dockOf filters known app ids in O(D + K) via Set instead of O(D * K) includes", () => {
  const count = 80
  const rawKnown = Array.from({ length: count }, (_, i) => `app-${i}`)
  let knownReads = 0
  const proxiedKnown = new Proxy(rawKnown, {
    get(target, prop, receiver) {
      if (typeof prop === "string" && /^\d+$/.test(prop)) knownReads += 1
      return Reflect.get(target, prop, receiver)
    },
  })
  const apps: Record<string, { position: string }> = {}
  for (let i = 0; i < count; i += 1) {
    apps[`app-${count - 1 - i}`] = { position: String(i).padStart(4, "0") }
  }
  const section = { dock: { apps }, dockHidden: false } as unknown as LayoutSection

  const result = dockOf(section, proxiedKnown, { kept: [], hidden: false })
  assert.equal(result.kept.length, count)
  assert.ok(knownReads <= count * 2, `expected <= ${count * 2} known array reads (O(D + K)), got ${knownReads}`)
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { selectArrangement, type Arrangement } from "./desk-arrangement.js"

test("selectArrangement retains and fills slots in O(S + W) via Set instead of O(S * W)", () => {
  const count = 80
  const rawWindows = Array.from({ length: count }, (_, i) => `w-${i}`)
  const draft: Arrangement = {
    preset: "custom",
    left: 20,
    right: 20,
    slots: Array.from({ length: 40 }, (_, i) => `w-${count - 1 - i}`),
  }

  let windowReads = 0
  const proxiedWindows = new Proxy(rawWindows, {
    get(target, prop, receiver) {
      if (typeof prop === "string" && /^\d+$/.test(prop)) windowReads += 1
      return Reflect.get(target, prop, receiver)
    },
  })

  const next = selectArrangement(draft, "custom", proxiedWindows)
  assert.equal(next.slots.length, 40)
  assert.equal(next.slots[0], `w-${count - 1}`)
  assert.ok(windowReads <= count * 3, `expected <= ${count * 3} windowIds reads (O(S + W)), got ${windowReads}`)
})

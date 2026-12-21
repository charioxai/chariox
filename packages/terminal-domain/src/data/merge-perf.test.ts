// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { keepIdentity, mergeById } from "./merge.js"

test("mergeById invokes identity at most once per previous and incoming item and preserves order/identity", () => {
  type Row = { readonly id: string; readonly value: number; readonly meta: { readonly label: string } }
  const previous: readonly Row[] = Array.from({ length: 50 }, (_, index) => ({
    id: `row-${index}`,
    value: index,
    meta: { label: `Row ${index}` },
  }))
  const incomingSame: readonly Row[] = previous.map(row => ({ id: row.id, value: row.value, meta: { label: row.meta.label } }))

  let idCalls = 0
  const merge = mergeById<Row>(row => {
    idCalls += 1
    return row.id
  })

  const unchanged = merge(previous, incomingSame)
  assert.equal(unchanged === previous, true, "identical incoming items must keep the previous array reference")
  assert.ok(idCalls <= previous.length + incomingSame.length, `expected <= ${previous.length + incomingSame.length} identity calls, got ${idCalls}`)

  // Mutating one item, removing one, and adding one keeps unchanged item identities and order.
  idCalls = 0
  const incomingMixed: readonly Row[] = [
    ...previous.slice(1).map(row => row.id === "row-10"
      ? { id: row.id, value: 999, meta: { label: row.meta.label } }
      : { id: row.id, value: row.value, meta: { label: row.meta.label } }),
    { id: "row-new", value: 50, meta: { label: "New" } },
  ]
  const updated = merge(previous, incomingMixed)
  assert.equal(updated.length, 50)
  assert.equal(updated[0] === previous[1], true, "unchanged item keeps exact object identity")
  assert.equal(updated[9]?.value, 999)
  assert.equal(updated[9]?.meta === previous[10]?.meta, true, "unchanged nested property keeps exact object identity")
  assert.equal(updated[49]?.id, "row-new")
  assert.ok(idCalls <= previous.length + incomingMixed.length, `expected <= ${previous.length + incomingMixed.length} identity calls on mixed merge, got ${idCalls}`)
})

test("keepIdentity preserves unchanged objects/arrays and detects removed keys and length changes", () => {
  const prev = { a: [1, { x: 2, y: 3 }], b: { k: "v" } }
  const same = { a: [1, { x: 2, y: 3 }], b: { k: "v" } }
  assert.equal(keepIdentity(prev, same) === prev, true)

  const shorter = { a: [1], b: { k: "v" } }
  const keptShorter = keepIdentity(prev, shorter)
  assert.notEqual(keptShorter, prev)
  assert.equal(keptShorter.b === prev.b, true)
  assert.deepEqual(keptShorter.a, [1])

  const fewerKeys = { a: [1, { x: 2, y: 3 }] } as unknown as typeof prev
  const keptFewer = keepIdentity(prev, fewerKeys)
  assert.notEqual(keptFewer, prev)
  assert.equal(keptFewer.a === prev.a, true)
})

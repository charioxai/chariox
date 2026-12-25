// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { readAppConfirmation } from "./app-confirmation.js"

test("readAppConfirmation validates frames and preview rows without Object.keys/map/every allocations", () => {
  const payload = {
    installation_id: "campaign",
    app_id: "com.chariox.campaign",
    app_name: "Campaign",
    publisher_id: "com.chariox",
    publisher_name: "Chariox",
    action_name: "pay",
    group_name: "Pay for campaigns",
    input: "{\"amount\":1200}",
    preview: [
      { label: "Repository", value: "o/r" },
      { label: "Method", value: "squash" },
    ],
  }
  const badExtra = { ...payload, extra: 1 }

  const origKeys = Object.keys
  const origMap = Array.prototype.map
  const origEvery = Array.prototype.every
  let allocCalls = 0
  Object.keys = function (this: unknown, ...args: unknown[]) {
    allocCalls++
    return (origKeys as (...a: unknown[]) => string[]).apply(this, args)
  } as typeof Object.keys
  Array.prototype.map = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origMap as (...a: unknown[]) => unknown[]).apply(this, args)
  } as typeof Array.prototype.map
  Array.prototype.every = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origEvery as (...a: unknown[]) => boolean).apply(this, args)
  } as typeof Array.prototype.every
  let parsed: ReturnType<typeof readAppConfirmation>
  let rejected: ReturnType<typeof readAppConfirmation>
  try {
    parsed = readAppConfirmation(payload)
    rejected = readAppConfirmation(badExtra)
  } finally {
    Object.keys = origKeys
    Array.prototype.map = origMap
    Array.prototype.every = origEvery
  }
  assert.equal(parsed?.installationId, "campaign")
  assert.equal(parsed?.preview?.length, 2)
  assert.equal(rejected, undefined)
  assert.equal(allocCalls, 0)
})

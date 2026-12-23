// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { ClientStorage, ClientStorageKey } from "@chariox/terminal-domain"

import { loadTopBarAutoHide, saveTopBarAutoHide, topBarStorageKey } from "./top-bar-preference.js"

const memory = (): ClientStorage & { values: Map<string, string> } => {
  const values = new Map<string, string>()
  return {
    values,
    read: <T,>(key: ClientStorageKey<T>) => (values.has(key.name) ? key.parse(values.get(key.name)!) : undefined),
    write: (key, value) => { values.set(key.name, key.serialize(value)); return { saved: true } },
  }
}

test("the top bar is fixed until the person lets it collapse, and the choice is kept", () => {
  const storage = memory()
  assert.equal(loadTopBarAutoHide(storage), false)
  assert.deepEqual(saveTopBarAutoHide(storage, true), { saved: true })
  assert.equal(loadTopBarAutoHide(storage), true)
  saveTopBarAutoHide(storage, false)
  assert.equal(loadTopBarAutoHide(storage), false)
})

test("damaged storage keeps the bar fixed", () => {
  const storage = memory()
  storage.values.set(topBarStorageKey.name, "sometimes")
  assert.equal(loadTopBarAutoHide(storage), false)
})

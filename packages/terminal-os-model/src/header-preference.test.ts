// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { ClientStorage, ClientStorageKey } from "@chariox/terminal-domain"

import { headersHiddenStorageKey, loadHeadersHidden, saveHeadersHidden } from "./header-preference.js"

const memory = (): ClientStorage & { values: Map<string, string> } => {
  const values = new Map<string, string>()
  return {
    values,
    read: <T,>(key: ClientStorageKey<T>) => (values.has(key.name) ? key.parse(values.get(key.name)!) : undefined),
    write: (key, value) => { values.set(key.name, key.serialize(value)); return { saved: true } },
  }
}

test("headers show until the person hides them, and the choice is kept", () => {
  const storage = memory()
  assert.equal(loadHeadersHidden(storage), false)
  assert.deepEqual(saveHeadersHidden(storage, true), { saved: true })
  assert.equal(loadHeadersHidden(storage), true)
  saveHeadersHidden(storage, false)
  assert.equal(loadHeadersHidden(storage), false)
})

test("damaged storage shows the headers", () => {
  const storage = memory()
  storage.values.set(headersHiddenStorageKey.name, "maybe")
  assert.equal(loadHeadersHidden(storage), false)
})

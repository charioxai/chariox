// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { ClientStorage, ClientStorageKey, ClientStorageWrite } from "@chariox/terminal-domain"
import { decodeShellState, saveShellState } from "./shell-state-storage.js"
import type { DeskId, ShellState } from "./shell-state.js"

function memoryStorage(): ClientStorage & { readonly map: Map<string, string> } {
  const map = new Map<string, string>()
  return {
    map,
    read<T>(key: ClientStorageKey<T>): T | undefined {
      const raw = map.get(key.name)
      return raw === undefined ? undefined : key.parse(raw)
    },
    write<T>(key: ClientStorageKey<T>, value: T): ClientStorageWrite {
      map.set(key.name, key.serialize(value))
      return { saved: true }
    },
  }
}

test("saveShellState scans without flatMap allocations when no revealHit.line exists and strips it when present", () => {
  const storage = memoryStorage()
  const state: ShellState = {
    version: 1,
    activeDeskId: "desk-1" as DeskId,
    desks: [
      {
        id: "desk-1" as DeskId,
        focusedWindowId: "w1",
        tiling: { id: "w1" },
        windows: [
          {
            id: "w1",
            kind: "room",
            float: { x: 0.1, y: 0.1, w: 0.5, h: 0.5 },
            popout: { requests: [{ action: { tab: { id: "q1", revealHit: { sequence: 5, query: "abc" } } } }] },
          },
          { id: "w2", kind: "settings" },
        ],
      },
    ],
  }

  const origFlatMap = Array.prototype.flatMap
  let flatMapCalls = 0
  Array.prototype.flatMap = function flatMapWrap<T, U>(this: T[], cb: (v: T, i: number, a: T[]) => U | readonly U[], thisArg?: unknown): U[] {
    flatMapCalls += 1
    return origFlatMap.call(this, cb, thisArg) as U[]
  } as typeof Array.prototype.flatMap

  try {
    for (let i = 0; i < 5; i += 1) {
      const write = saveShellState(storage, "person-1", state)
      assert.equal(write.saved, true)
    }
    assert.equal(flatMapCalls, 0, "saveShellState must scan for revealHit.line without flatMap allocations")
  } finally {
    Array.prototype.flatMap = origFlatMap
  }

  // Verify revealHit.line is still stripped with 0 structuredClone calls and without mutating in-memory state.
  const withLine: ShellState = {
    ...state,
    desks: [
      {
        ...state.desks[0]!,
        windows: [
          {
            id: "w1",
            kind: "room",
            revealHit: { sequence: 5, query: "abc", line: "secret conversation text" },
            popout: { requests: [{ action: { tab: { id: "q1", revealHit: { sequence: 6, query: "xyz", line: "secret popout text" } } } }] },
          },
          { id: "w2", kind: "settings" },
        ],
      },
    ],
  }
  const realClone = globalThis.structuredClone
  let clones = 0
  globalThis.structuredClone = ((value: unknown, options?: Parameters<typeof structuredClone>[1]) => {
    clones += 1
    return realClone(value, options)
  }) as typeof structuredClone
  try {
    saveShellState(storage, "person-1", withLine)
    assert.equal(clones, 0, `saveShellState must strip revealHit.line without structuredClone, got ${clones}`)
  } finally {
    globalThis.structuredClone = realClone
  }
  const raw = [...storage.map.values()][0]!
  assert.equal(raw.includes("secret conversation text"), false)
  assert.equal(raw.includes("secret popout text"), false)
  assert.equal((withLine.desks[0]!.windows[0]!.revealHit as { line?: string }).line, "secret conversation text", "live state revealHit.line must stay intact")
  const restored = decodeShellState(raw, "person-1")
  assert.equal(restored.kind, "restored")
})

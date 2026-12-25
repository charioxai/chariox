// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { deferredChunk, loadDeferredChunkWithRetry } from "./deferred-chunk.js"

test("loadDeferredChunkWithRetry recovers from transient Chrome fetch failure using a cache-busting retry URL", async () => {
  const waits: number[] = []
  const fetchedUrls: string[] = []
  let primaryCalls = 0
  let token = 1
  const mod = await loadDeferredChunkWithRetry<{ ok: true }>(
    async () => {
      primaryCalls++
      throw new TypeError("Failed to fetch dynamically imported module: https://chariox.test/assets/part.ROOM1234.js")
    },
    {
      origin: "https://chariox.test",
      wait: async ms => { waits.push(ms) },
      nextToken: () => token++,
      importUrl: async url => {
        fetchedUrls.push(url)
        if (fetchedUrls.length === 1) {
          throw new TypeError(`Failed to fetch dynamically imported module: ${url}`)
        }
        return { ok: true }
      },
    },
  )
  assert.deepEqual(mod, { ok: true })
  assert.equal(primaryCalls, 1)
  assert.deepEqual(waits, [300, 700])
  assert.deepEqual(fetchedUrls, [
    "https://chariox.test/assets/part.ROOM1234.js?load_retry=1",
    "https://chariox.test/assets/part.ROOM1234.js?load_retry=2",
  ])
})

test("loadDeferredChunkWithRetry advances load_retry monotonically across separate load() calls", async () => {
  const fetchedUrls: string[] = []
  const fail = async () => {
    throw new TypeError("Failed to fetch dynamically imported module: https://chariox.test/assets/part.NEXT.js")
  }
  await assert.rejects(
    loadDeferredChunkWithRetry(fail, {
      origin: "https://chariox.test",
      wait: async () => {},
      importUrl: async url => {
        fetchedUrls.push(url)
        throw new TypeError(`Failed to fetch dynamically imported module: ${url}`)
      },
    }),
  )
  const recovered = await loadDeferredChunkWithRetry<{ ok: true }>(fail, {
    origin: "https://chariox.test",
    wait: async () => {},
    importUrl: async url => {
      fetchedUrls.push(url)
      return { ok: true }
    },
  })
  assert.deepEqual(recovered, { ok: true })
  assert.equal(fetchedUrls.length, 3)
  assert.equal(new Set(fetchedUrls).size, 3, "later load() calls must use fresh load_retry tokens instead of reusing poisoned Chrome URLs")
})

test("loadDeferredChunkWithRetry retries importChunk directly when no URL is in the error message", async () => {
  const waits: number[] = []
  let calls = 0
  const mod = await loadDeferredChunkWithRetry<{ value: number }>(
    async () => {
      calls++
      if (calls === 1) throw new TypeError("Importing a module script failed.")
      return { value: 42 }
    },
    {
      origin: "https://chariox.test",
      wait: async ms => { waits.push(ms) },
    },
  )
  assert.deepEqual(mod, { value: 42 })
  assert.equal(calls, 2)
  assert.deepEqual(waits, [300])
})

test("loadDeferredChunkWithRetry never imports a cross-origin URL from an error message", async () => {
  const fetchedUrls: string[] = []
  let calls = 0
  const mod = await loadDeferredChunkWithRetry<{ ok: boolean }>(
    async () => {
      calls++
      if (calls === 1) throw new TypeError("Failed to fetch dynamically imported module: https://evil.example/assets/part.js")
      return { ok: true }
    },
    {
      origin: "https://chariox.test",
      wait: async () => {},
      importUrl: async url => { fetchedUrls.push(url); return { ok: false } },
    },
  )
  assert.deepEqual(mod, { ok: true })
  assert.deepEqual(fetchedUrls, [])
  assert.equal(calls, 2)
})

test("loadDeferredChunkWithRetry does not retry non-fetch module evaluation errors", async () => {
  const waits: number[] = []
  let calls = 0
  await assert.rejects(
    loadDeferredChunkWithRetry(
      async () => {
        calls++
        throw new SyntaxError("Unexpected token")
      },
      { wait: async ms => { waits.push(ms) } },
    ),
    /Unexpected token/,
  )
  assert.equal(calls, 1)
  assert.deepEqual(waits, [])
})

test("deferredChunk stays loading during retries and only settles failed after retries are exhausted", async () => {
  let calls = 0
  const seenStates: string[] = []
  const chunk = deferredChunk<{ ok: true }>("room-window.load", async () => {
    calls++
    throw new TypeError("Importing a module script failed.")
  })
  chunk.subscribe(() => {
    const s = chunk.state()
    seenStates.push(typeof s === "string" ? s : "loaded")
  })
  await assert.rejects(chunk.load(), /Importing a module script failed/)
  assert.equal(calls, 3, "initial try plus 2 quiet retries")
  assert.deepEqual(seenStates, ["failed"])
  assert.equal(chunk.state(), "failed")
})

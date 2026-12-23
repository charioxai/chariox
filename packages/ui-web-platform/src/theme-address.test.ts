// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { readThemeAddress, themeFileLimit } from "./theme-address.js"

test("readThemeAddress rejects invalid URLs and non-http(s) schemes", async () => {
  await assert.rejects(() => readThemeAddress("not a url"), /not a web address/)
  await assert.rejects(() => readThemeAddress("file:///etc/passwd"), /only http and https/)
})

test("readThemeAddress rejects oversized Content-Length before reading body", async () => {
  let cancelled = false
  let readCalled = false
  const fakeFetch = (async () => ({
    ok: true,
    status: 200,
    headers: new Headers({ "content-length": String(themeFileLimit + 1) }),
    body: {
      cancel: async () => { cancelled = true },
      getReader: () => {
        readCalled = true
        throw new Error("should not read oversized body")
      },
    },
    text: async () => { throw new Error("should not read text") },
  })) as unknown as typeof fetch

  await assert.rejects(() => readThemeAddress("https://themes.example/big.json", fakeFetch), /256 KB/)
  assert.equal(cancelled, true)
  assert.equal(readCalled, false)
})

test("readThemeAddress enforces themeFileLimit while streaming chunks without Content-Length and cancels reader", async () => {
  let cancelled = false
  const chunkA = new Uint8Array(200 * 1024).fill(65)
  const chunkB = new Uint8Array(100 * 1024).fill(66)
  let step = 0
  const fakeFetch = (async () => ({
    ok: true,
    status: 200,
    headers: new Headers(),
    body: {
      getReader: () => ({
        async read() {
          if (step === 0) { step += 1; return { done: false, value: chunkA } }
          if (step === 1) { step += 1; return { done: false, value: chunkB } }
          return { done: true, value: undefined }
        },
        async cancel() { cancelled = true },
        releaseLock() {},
      }),
    },
  })) as unknown as typeof fetch

  await assert.rejects(() => readThemeAddress("https://themes.example/stream.json", fakeFetch), /256 KB/)
  assert.equal(cancelled, true)
})

test("readThemeAddress decodes valid theme payloads up to themeFileLimit", async () => {
  const payload = JSON.stringify({ name: "Solar", bg: "#101820" })
  const bytes = new TextEncoder().encode(payload)
  const fakeFetch = (async () => new Response(bytes, { status: 200 })) as unknown as typeof fetch
  const result = await readThemeAddress("https://themes.example/solar.json", fakeFetch)
  assert.equal(result, payload)
})

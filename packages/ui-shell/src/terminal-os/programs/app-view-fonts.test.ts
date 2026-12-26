// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { builtInLook } from "@chariox/terminal-os-model"

import { appViewThemeOf } from "../theme-paint.js"
import {
  createBuiltInAppThemeDeliverer,
  getCachedBuiltInAppFontFaces,
  loadBuiltInAppFontFaces,
  resetBuiltInAppFontCacheForTest,
} from "./app-view-fonts.js"
import type { AppViewTheme } from "@chariox/app-view-host/client.mjs"

test("row 2550: appViewThemeOf exposes ui-font for built-in Apps only, and loadBuiltInAppFontFaces caches bundled Instrument Sans", async t => {
  resetBuiltInAppFontCacheForTest()
  t.after(() => resetBuiltInAppFontCacheForTest())

  const opalLight = builtInLook("opal-light")
  const builtIn = appViewThemeOf(opalLight, null, { builtIn: true })
  const thirdParty = appViewThemeOf(opalLight, null, { builtIn: false })
  assert.match(builtIn.tokens?.["ui-font"] ?? "", /Instrument Sans/)
  assert.equal(thirdParty.tokens?.["ui-font"], undefined, "third-party Apps keep public palette contract only")

  const fetchedUrls: string[] = []
  const fakeWindow = {
    fetch: async (url: string) => {
      fetchedUrls.push(url)
      return {
        ok: true,
        arrayBuffer: async () => new Uint8Array([0x77, 0x4f, 0x46, 0x32]).buffer,
      }
    },
  } as unknown as Window & typeof globalThis

  assert.equal(getCachedBuiltInAppFontFaces(builtIn.tokens).length, 0)
  const faces = await loadBuiltInAppFontFaces(builtIn.tokens, fakeWindow)
  assert.equal(faces.length, 2, "Instrument Sans loads latin + latin-ext faces")
  assert.equal(faces.every(f => f.family === "Instrument Sans" && f.format === "woff2" && f.dataUrl.startsWith("data:font/woff2;base64,")), true)
  assert.equal(fetchedUrls.length, 2)

  // Second call hits the synchronous in-memory cache without re-fetching.
  const cached = getCachedBuiltInAppFontFaces(builtIn.tokens)
  assert.equal(cached.length, 2)
  await loadBuiltInAppFontFaces(builtIn.tokens, fakeWindow)
  assert.equal(fetchedUrls.length, 2)

  // Custom system-only font stack needs no bundled shell font faces.
  const systemFaces = await loadBuiltInAppFontFaces({ "ui-font": "system-ui, sans-serif" }, fakeWindow)
  assert.equal(systemFaces.length, 0)
})

test("row 2550: partial cache hit still fetches newly requested family, and superseded deferred fetch never overwrites newer look", async t => {
  resetBuiltInAppFontCacheForTest()
  t.after(() => resetBuiltInAppFontCacheForTest())

  const resolvers = new Map<string, () => void>()
  const fetchedUrls: string[] = []
  const fakeWindow = {
    fetch: (url: string) => {
      fetchedUrls.push(url)
      return new Promise(resolve => {
        const done = () => resolve({
          ok: true,
          arrayBuffer: async () => new Uint8Array([0x77, 0x4f, 0x46, 0x32]).buffer,
        })
        if (url.includes("instrument-sans")) {
          done()
        } else {
          resolvers.set(url, done)
        }
      })
    },
  } as unknown as Window & typeof globalThis

  // Warm Instrument Sans only.
  const deliverer = createBuiltInAppThemeDeliverer()
  const sent: AppViewTheme[] = []
  const sink = { setTheme: async (theme: AppViewTheme) => { sent.push(theme) } }
  await loadBuiltInAppFontFaces({ "ui-font": '"Instrument Sans", sans-serif' }, fakeWindow)
  assert.equal(fetchedUrls.length, 2)

  // Transition adding Bitstream Vera Sans while keeping cached Instrument Sans: must fetch Vera too.
  const veraTheme: AppViewTheme = {
    base: "light",
    look: "opal-light",
    tokens: { "ui-font": '"Bitstream Vera Sans", "Instrument Sans", sans-serif' },
  }
  const pendingUpdate = deliverer.deliverUpdate(veraTheme, [sink], () => true, fakeWindow)
  assert.ok(pendingUpdate, "partial cache hit must still load uncached Vera faces")
  assert.equal(sent.length, 1)
  assert.equal(sent[0]!.fontFaces?.length, 2, "immediate update carries already-cached Instrument Sans")
  for (const fn of resolvers.values()) fn()
  resolvers.clear()
  await pendingUpdate
  assert.equal(sent.length, 2)
  assert.equal(sent[1]!.fontFaces?.length, 4, "completed update delivers both cached Instrument Sans and newly fetched Bitstream Vera Sans")
  const families = new Set(sent[1]!.fontFaces?.map(f => f.family))
  assert.deepEqual([...families].sort(), ["Bitstream Vera Sans", "Instrument Sans"])

  // Now test superseded deferred fetch: start loading uncached Bitstream Vera Sans Mono on Theme A,
  // then switch to Theme B (Opal Dark, system-ui) before the Mono fetch finishes.
  const themeA: AppViewTheme = {
    base: "light",
    look: "opal-light",
    tokens: { "ui-font": '"Instrument Sans", sans-serif', "mono-font": '"Bitstream Vera Sans Mono", monospace' },
  }
  const themeB: AppViewTheme = {
    base: "dark",
    look: "opal-dark",
    tokens: { "ui-font": "system-ui, sans-serif" },
  }
  const pendingA = deliverer.deliverUpdate(themeA, [sink], () => true, fakeWindow)
  assert.ok(pendingA, "uncached Mono face triggers deferred fetch")
  const pendingB = deliverer.deliverUpdate(themeB, [sink], () => true, fakeWindow)
  assert.equal(pendingB, null, "system-ui needs no bundled fonts")
  const countAfterB = sent.length
  assert.equal(sent.at(-1)?.look, "opal-dark")

  // Finish the older Theme A font fetch -> must be discarded without overwriting Theme B.
  for (const fn of resolvers.values()) fn()
  resolvers.clear()
  await pendingA
  assert.equal(sent.length, countAfterB, "superseded Theme A completion must not overwrite newer Theme B")
  assert.equal(sent.at(-1)?.look, "opal-dark")
})

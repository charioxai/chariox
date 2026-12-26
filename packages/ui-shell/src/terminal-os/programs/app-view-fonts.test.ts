// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { builtInLook } from "@chariox/terminal-os-model"

import { appViewThemeOf } from "../theme-paint.js"
import {
  getCachedBuiltInAppFontFaces,
  loadBuiltInAppFontFaces,
  resetBuiltInAppFontCacheForTest,
} from "./app-view-fonts.js"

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

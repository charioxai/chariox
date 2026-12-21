// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: locateNode()/findNode() in mirror-locator.ts must not redirect
// recovery typing to the first element when a document has duplicate id attributes, must refuse
// ambiguous post-resync duplicate ids, and must locate inputs nested >4 shadow roots deep.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/mirror-locator.ts')],
  bundle: true, format: 'iife', globalName: 'MirrorLocator', write: false,
})

test('MP-08/MP-10 Row 1449: mirror-locator handles duplicate ids safely and locates deep (>4) Shadow DOM inputs', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><div id="root"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    // 1. Duplicate id="email" in same document: locating the second input must find the second input, never the first.
    const root = document.getElementById('root')
    root.innerHTML = '<div class="mobile"><input id="email" data-which="first"></div><div class="desktop"><input id="email" data-which="second"></div>'
    const inputs = root.querySelectorAll('input')
    const secondLoc = MirrorLocator.locateNode(document, inputs[1])
    const foundSecond = secondLoc ? MirrorLocator.findNode(document, secondLoc) : null

    // 2. Originally unique id="search" that becomes duplicated at a different path after resync must return null (never wrong field).
    const wrap = document.createElement('div')
    wrap.innerHTML = '<section><input id="search" data-which="orig"></section>'
    root.append(wrap)
    const searchLoc = MirrorLocator.locateNode(document, wrap.querySelector('#search'))
    // 2a. Still unique after moving into a wrapper -> resolves cleanly!
    wrap.innerHTML = '<div class="new-wrap"><section><input id="search" data-which="moved"></section></div>'
    const foundMovedUnique = searchLoc ? MirrorLocator.findNode(document, searchLoc) : null
    // 2b. Duplicated after resync at a different path -> must refuse (null), not pick the first duplicate.
    wrap.innerHTML = '<div class="a"><input id="search" data-which="dup1"></div><div class="b"><input id="search" data-which="dup2"></div>'
    const foundAmbiguousDup = searchLoc ? MirrorLocator.findNode(document, searchLoc) : null

    // 3. Deep Shadow DOM (6 levels of open ShadowRoots).
    let host = document.createElement('div')
    host.id = 'deep-outer'
    root.append(host)
    for (let i = 0; i < 6; i++) {
      const sr = host.attachShadow({ mode: 'open' })
      const next = document.createElement(i === 5 ? 'input' : 'div')
      if (i === 5) next.setAttribute('data-which', 'deep-input')
      sr.append(next)
      host = next
    }
    const deepLoc = MirrorLocator.locateNode(document, host)
    const foundDeep = deepLoc ? MirrorLocator.findNode(document, deepLoc) : null

    return {
      secondWho: foundSecond?.getAttribute?.('data-which') ?? null,
      movedUniqueWho: foundMovedUnique?.getAttribute?.('data-which') ?? null,
      ambiguousDupWho: foundAmbiguousDup?.getAttribute?.('data-which') ?? null,
      deepFound: foundDeep === host,
    }
  })

  assert.deepEqual(out, {
    secondWho: 'second',
    movedUniqueWho: 'moved',
    ambiguousDupWho: null,
    deepFound: true,
  })
})

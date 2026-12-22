// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: verify adoptedStyleSheets preserve CSSStyleSheet instances and loaded @font-face
// FontFace objects across unrelated resource hydration and adopted-sheet updates (document + shadow).
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Mirror', write: false,
})

// Valid minimal TrueType font (same binary used by mirror2AbsentFont, mapped cleanly for load verification).
const FONT_B64 = 'AAEAAAAKAIAAAwAgT1MvMkTfQ5sAAAEoAAAAYGNtYXAAPQCxAAABkAAAAFBnbHlmAAAAAAAAAegAAAABaGVhZFdhoeAAAACsAAAANmhoZWEDIf86AAAA5AAAACRobXR4AAAAAAAAAYgAAAAGbG9jYQAAAAAAAAHgAAAABm1heHAAAwACAAABCAAAACBuYW1lyF5UQAAAAewAAADYcG9zdG52ed4AAALEAAAALAABAAAAAQAA+Kk0lF8PPPUAAwPoAAAAAHwlsIAAAAAAfCWwgAAAAAAAAAAAAAAAAwACAAAAAAAAAAEAAAMg/zgAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAABAAEAAAACAAAAAAAAAAAAAgAAAAAAAAAAAAAAAAAAAAAAAwAAAZAABQAEAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAgAAAAAAAAAAAAAAPz8/PwAA/////wMg/zgAAAMgAMgAAAAAAAAAAAAAAAAAAAAgAAAAAAAAAAAAAAAAAAMAAAADAAAAHAADAAEAAAAcAAMACgAAADQABAAYAAAAAgACAAAAAP//AAD//wABAAAADAAAAAAAHAAAAAAAAAABABD//wAQ//8AAAABAAAAAAAAAAAAAAAAAAAACgB+AAEAAAAAAAEADAAAAAEAAAAAAAIABwAMAAEAAAAAAAMADAAAAAEAAAAAAAQADAAAAAEAAAAAAAYACwATAAMAAQQJAAEAGAAeAAMAAQQJAAIADgA2AAMAAQQJAAMAGAAeAAMAAQQJAAQAGAAeAAMAAQQJAAYAFgBETWlycm9yIEVtcHR5UmVndWxhck1pcnJvckVtcHR5AE0AaQByAHIAbwByACAARQBtAHAAdAB5AFIAZQBnAHUAbABhAHIATQBpAHIAcgBvAHIARQBtAHAAdAB5AAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAgAAAQIFZW1wdHk='
const fontBytes = Buffer.from(FONT_B64, 'base64')
const rFont = { key: 'r1', resource_id: createHash('sha256').update(fontBytes).digest('hex'), mime_type: 'font/ttf', data_base64: FONT_B64 }

const svgResource = (key, fill) => {
  const bytes = Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="${fill}"/></svg>`)
  return { key, resource_id: createHash('sha256').update(bytes).digest('hex'), mime_type: 'image/svg+xml', data_base64: bytes.toString('base64') }
}

test('Row 1449: adoptedStyleSheets preserve CSSStyleSheet instances and loaded @font-face objects when unrelated resources hydrate or sibling sheets change', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 600, height: 400 }, deviceScaleFactor: 2 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{width:600px;height:400px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const rImg1 = svgResource('r2', '#11aa44')
  const rImg2 = svgResource('r3', '#2244dd')
  const rFont2 = { key: 'r4', resource_id: createHash('sha256').update(fontBytes).digest('hex'), mime_type: 'font/ttf', data_base64: FONT_B64 }

  const out = await page.evaluate(async ({ rFont, rFont2, rImg1, rImg2 }) => {
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async () => ({ accepted: true }))
    await r.ready()
    const base = {
      wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1',
      css_width: 600, css_height: 400, device_scale_factor: 2,
      scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
    }
    const sheetA = '@font-face{font-family:"AdoptedOne";src:url("mr:r1") format("truetype")} @font-face{font-family:"AdoptedTwo";src:url("mr:r4") format("truetype")} .hero{font-family:"AdoptedOne",sans-serif;background-image:url("mr:r2");& .nested{background-image:url("mr:r2");color:rgb(1, 2, 3)}}'
    const sheetAUpdated = '@font-face{font-family:"AdoptedOne";src:url("mr:r1") format("truetype")} @font-face{font-family:"AdoptedTwo";src:url("mr:r4") format("truetype")} .hero{font-family:"AdoptedOne",sans-serif;background-image:url("mr:r2");& .nested{background-image:url("mr:r2");color:rgb(4, 5, 6)}}'
    const sheetB = '.card{color:rgb(10, 20, 30)}'
    const shadowSheet = '@font-face{font-family:"ShadowOne";src:url("mr:r1") format("truetype")} .badge{font-family:"ShadowOne",sans-serif;background-image:url("mr:r3")}'
    await r.apply({
      ...base, base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
      resources: [rFont],
      nodes: [
        { id: 'n1', kind: 'document', parent: null, adopted: [sheetA, sheetB] },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'body', parent: 'n2' },
        { id: 'n5', kind: 'element', tag: 'div', parent: 'n4', attrs: { id: 'hero', class: 'hero' } },
        { id: 'n6', kind: 'text', parent: 'n5', text: 'Hero' },
        { id: 'n14', kind: 'element', tag: 'span', parent: 'n5', attrs: { id: 'nested', class: 'nested' } },
        { id: 'n15', kind: 'text', parent: 'n14', text: 'Nested' },
        { id: 'n7', kind: 'element', tag: 'div', parent: 'n4', attrs: { id: 'card', class: 'card' } },
        { id: 'n8', kind: 'text', parent: 'n7', text: 'Card' },
        { id: 'n9', kind: 'element', tag: 'div', parent: 'n4', attrs: { id: 'extra', class: 'extra' } },
        { id: 'n10', kind: 'element', tag: 'div', parent: 'n4', attrs: { id: 'host' } },
        { id: 'n11', kind: 'shadow', parent: 'n10', adopted: [shadowSheet] },
        { id: 'n12', kind: 'element', tag: 'span', parent: 'n11', attrs: { id: 'badge', class: 'badge' } },
        { id: 'n13', kind: 'text', parent: 'n12', text: 'Badge' },
      ],
    })
    const d = r.frame.contentDocument
    const faceBefore = [...d.fonts].find(f => f.family.includes('AdoptedOne'))
    await faceBefore?.load()
    const shadow = d.getElementById('host').shadowRoot
    const docSheet0 = d.adoptedStyleSheets[0]
    const docSheet1 = d.adoptedStyleSheets[1]
    const shadowSheet0 = shadow.adoptedStyleSheets[shadow.adoptedStyleSheets.length - 1]
    const loadedBefore = faceBefore?.status

    // Packet 2: unrelated image resources r2 (document + nested CSS rule) and r3 (shadow) hydrate.
    await r.apply({ ...base, base_sequence: 1, sequence: 2, reset: false, resources: [rImg1, rImg2], ops: [] })
    const faceAfterHydrate = [...d.fonts].find(f => f.family.includes('AdoptedOne'))
    const afterHydrate = {
      sameDocSheet0: d.adoptedStyleSheets[0] === docSheet0,
      sameDocSheet1: d.adoptedStyleSheets[1] === docSheet1,
      sameShadowSheet0: shadow.adoptedStyleSheets[shadow.adoptedStyleSheets.length - 1] === shadowSheet0,
      sameFace: faceAfterHydrate === faceBefore,
      faceStatus: faceAfterHydrate?.status ?? null,
      heroBgHasData: d.defaultView.getComputedStyle(d.getElementById('hero')).backgroundImage.includes('data:image/svg+xml'),
      nestedBgHasData: d.defaultView.getComputedStyle(d.getElementById('nested')).backgroundImage.includes('data:image/svg+xml'),
      nestedColorBefore: d.defaultView.getComputedStyle(d.getElementById('nested')).color,
      badgeBgHasData: d.defaultView.getComputedStyle(shadow.getElementById('badge')).backgroundImage.includes('data:image/svg+xml'),
    }

    // Packet 3: sibling @font-face r4 hydrates in-place on the same CSSStyleSheet.
    await r.apply({ ...base, base_sequence: 2, sequence: 3, reset: false, resources: [rFont2], ops: [] })
    const faceTwo = [...d.fonts].find(f => f.family.includes('AdoptedTwo'))
    await faceTwo?.load()
    const faceOneAfterSibling = [...d.fonts].find(f => f.family.includes('AdoptedOne'))
    const afterSiblingFont = {
      sameDocSheet0: d.adoptedStyleSheets[0] === docSheet0,
      sameDocSheet1: d.adoptedStyleSheets[1] === docSheet1,
      faceOneStatus: faceOneAfterSibling?.status ?? null,
      faceTwoStatus: faceTwo?.status ?? null,
    }

    // Packet 4: op 'adopted' appends a third sheet (e.g. scriptFonts / dynamic constructed sheet).
    const sheetC = '.extra{opacity:0.5}'
    await r.apply({ ...base, base_sequence: 3, sequence: 4, reset: false, ops: [{ op: 'adopted', id: 'n1', sheets: [sheetA, sheetB, sheetC] }] })
    const faceAfterAppend = [...d.fonts].find(f => f.family.includes('AdoptedOne'))
    const afterAppend = {
      sameDocSheet0: d.adoptedStyleSheets[0] === docSheet0,
      sameDocSheet1: d.adoptedStyleSheets[1] === docSheet1,
      sameFace: faceAfterAppend === faceOneAfterSibling,
      faceStatus: faceAfterAppend?.status ?? null,
      extraOpacity: d.defaultView.getComputedStyle(d.getElementById('extra')).opacity,
      cardColor: d.defaultView.getComputedStyle(d.getElementById('card')).color,
    }

    // Packet 5: op 'adopted' updates a nested declaration inside sheetA while dropping sheetB.
    await r.apply({ ...base, base_sequence: 4, sequence: 5, reset: false, ops: [{ op: 'adopted', id: 'n1', sheets: [sheetAUpdated, sheetC] }] })
    const faceAfterDrop = [...d.fonts].find(f => f.family.includes('AdoptedOne'))
    const afterDrop = {
      sameDocSheet0: d.adoptedStyleSheets[0] === docSheet0,
      sameFace: faceAfterDrop === faceOneAfterSibling,
      faceStatus: faceAfterDrop?.status ?? null,
      nestedColorAfter: d.defaultView.getComputedStyle(d.getElementById('nested')).color,
      nestedBgStillData: d.defaultView.getComputedStyle(d.getElementById('nested')).backgroundImage.includes('data:image/svg+xml'),
      cardColor: d.defaultView.getComputedStyle(d.getElementById('card')).color,
      extraOpacity: d.defaultView.getComputedStyle(d.getElementById('extra')).opacity,
    }

    r.close()
    return { loadedBefore, afterHydrate, afterSiblingFont, afterAppend, afterDrop }
  }, { rFont, rFont2, rImg1, rImg2 })

  await page.close()
  assert.equal(out.loadedBefore, 'loaded', 'fixture: AdoptedOne must load before hydration')
  assert.deepEqual(out.afterHydrate, {
    sameDocSheet0: true,
    sameDocSheet1: true,
    sameShadowSheet0: true,
    sameFace: true,
    faceStatus: 'loaded',
    heroBgHasData: true,
    nestedBgHasData: true,
    nestedColorBefore: 'rgb(1, 2, 3)',
    badgeBgHasData: true,
  })
  assert.deepEqual(out.afterSiblingFont, {
    sameDocSheet0: true,
    sameDocSheet1: true,
    faceOneStatus: 'loaded',
    faceTwoStatus: 'loaded',
  })
  assert.deepEqual(out.afterAppend, {
    sameDocSheet0: true,
    sameDocSheet1: true,
    sameFace: true,
    faceStatus: 'loaded',
    extraOpacity: '0.5',
    cardColor: 'rgb(10, 20, 30)',
  })
  assert.deepEqual(out.afterDrop, {
    sameDocSheet0: true,
    sameFace: true,
    faceStatus: 'loaded',
    nestedColorAfter: 'rgb(4, 5, 6)',
    nestedBgStillData: true,
    cardColor: 'rgb(0, 0, 0)',
    extraOpacity: '0.5',
  })
})

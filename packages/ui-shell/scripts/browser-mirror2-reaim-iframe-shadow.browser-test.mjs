// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: reaim accounts for iframe padding and non-uniform Y scale in
// scopeAndCoords/hitAtPoint, and allows flatParent climb from child Shadow DOM hit to light targetRoot.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-reaim.ts')],
  bundle: true, format: 'iife', globalName: 'Reaim', write: false,
})

test('MP-08/MP-10 Row 1449: reaim handles padded/scaled iframes and Shadow DOM child hits inside light targets', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: `<!doctype html>
      <style>
        *{box-sizing:border-box}
        body{margin:10px;font:14px/20px sans-serif}
        #padFrame{display:block;width:260px;height:140px;padding:24px 32px;border:4px solid #333}
        #scaleFrame{display:block;width:200px;height:160px;border:0;transform-origin:0 0;transform:scale(1,0.5)}
        .row{margin:6px 0}
        a.act{display:inline-flex;align-items:center;gap:6px;padding:4px 8px}
      </style>
      <iframe id="padFrame" srcdoc="<!doctype html><style>body{margin:0;font:14px/20px sans-serif}a{display:block;height:24px;margin:4px 0}</style><a class=dup href='#1' data-k='1'>Open</a><a class=dup href='#2' data-k='2'>Open</a>"></iframe>
      <iframe id="scaleFrame" srcdoc="<!doctype html><style>body{margin:0;font:14px/20px sans-serif}.sp{height:90px}a{display:block;height:24px;margin:4px 0}</style><div class=sp></div><a class=dup href='#a' data-k='a'>Item</a><a class=dup href='#b' data-k='b'>Item</a>"></iframe>
      <div class="row"><a class="act" href="#go" data-k="first"><span class="ic"></span> Go</a></div>
      <div class="row"><a class="act" href="#go" data-k="second"><span class="ic"></span> Go</a></div>
      <div id="foreignHost"></div>` })
    : route.abort())
  await page.goto('https://viewer.invalid/', { waitUntil: 'load' })
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    // 1) Padded iframe with duplicate links: aim.at must reflect iframe paddingLeft/paddingTop (not land in padding)
    const padFrame = document.getElementById('padFrame')
    const padBox = padFrame.getBoundingClientRect()
    const padLinks = padFrame.contentDocument.querySelectorAll('a.dup')
    const targetPad = padLinks[1]
    const rPad = targetPad.getBoundingClientRect()
    const aimPad = Reaim.aimOf(targetPad, [rPad.left + 10, rPad.top + 10], document)
    const expectedPadAt = [padBox.left + padFrame.clientLeft + 32 + rPad.left + 10, padBox.top + padFrame.clientTop + 24 + rPad.top + 10]
    const resPad = Reaim.reaim(document, aimPad, true)

    // 2) Non-uniformly Y-scaled iframe (scale(1, 0.5)) with link below visual bottom of unscaled Y (y ~ 128 -> visual 64)
    const scaleFrame = document.getElementById('scaleFrame')
    const scaleLinks = scaleFrame.contentDocument.querySelectorAll('a.dup')
    const targetScale = scaleLinks[1]
    const rScale = targetScale.getBoundingClientRect()
    const aimScale = Reaim.aimOf(targetScale, [rScale.left + 10, rScale.top + 10], document)
    const resScale = Reaim.reaim(document, aimScale, true)

    // 3) Duplicate light-DOM <a class="act"> containing a Shadow DOM icon: clicking over the shadow icon must reaim to the exact <a>
    const icons = document.querySelectorAll('.ic')
    for (const ic of icons) {
      const sr = ic.attachShadow({ mode: 'open' })
      sr.innerHTML = '<span class="glyph" style="display:inline-block;width:16px;height:16px">★</span>'
    }
    const secondLink = document.querySelectorAll('a.act')[1]
    const secondIc = secondLink.querySelector('.ic')
    const secondGlyph = secondIc.shadowRoot.querySelector('.glyph')
    const rGlyph = secondGlyph.getBoundingClientRect()
    const aimShadowChild = Reaim.aimOf(secondLink, [rGlyph.left + 8, rGlyph.top + 8], document)
    const resShadowChild = Reaim.reaim(document, aimShadowChild, true)
    // 3b) Same-tag shadow child (<span class="glyph">) inside light <span class="ic"> must climb to light <span class="ic"> in targetRoot
    const aimSameTagSpan = Reaim.aimOf(secondIc, [rGlyph.left + 8, rGlyph.top + 8], document)
    const resSameTagSpan = Reaim.reaim(document, aimSameTagSpan, true)

    // 4) Negative control: an unrelated Shadow DOM element under the point (outside targetRoot) must STILL be rejected
    const foreignHost = document.getElementById('foreignHost')
    const foreignSr = foreignHost.attachShadow({ mode: 'open' })
    foreignSr.innerHTML = '<div id="fdiv" style="width:80px;height:24px">Foreign</div>'
    const fbox = foreignSr.getElementById('fdiv').getBoundingClientRect()
    const aimForeign = { ...aimShadowChild, at: [fbox.left + 10, fbox.top + 10] }
    const resForeign = Reaim.reaim(document, aimForeign, true)

    return {
      padAtErr: [Math.abs(aimPad.at[0] - expectedPadAt[0]), Math.abs(aimPad.at[1] - expectedPadAt[1])],
      padK: typeof resPad === 'object' ? resPad.element.getAttribute('data-k') : resPad,
      padX: typeof resPad === 'object' ? Math.round(resPad.x) : null,
      padY: typeof resPad === 'object' ? Math.round(resPad.y) : null,
      scaleK: typeof resScale === 'object' ? resScale.element.getAttribute('data-k') : resScale,
      shadowK: typeof resShadowChild === 'object' ? resShadowChild.element.getAttribute('data-k') : resShadowChild,
      sameTagIsLightIc: typeof resSameTagSpan === 'object' && resSameTagSpan.element === secondIc,
      foreignRes: resForeign,
    }
  })

  assert.ok(out.padAtErr[0] <= 1 && out.padAtErr[1] <= 1, `aimPad.at must include iframe padding (error=${JSON.stringify(out.padAtErr)})`)
  assert.equal(out.padK, '2', 'padded iframe reaim must hit the second duplicate link')
  assert.ok(out.padX !== null && Math.abs(out.padX - 10) <= 1, `padded iframe local x must stay ~10, got ${out.padX}`)
  assert.ok(out.padY !== null && Math.abs(out.padY - 10) <= 1, `padded iframe local y must stay ~10, got ${out.padY}`)
  assert.equal(out.scaleK, 'b', 'Y-scaled iframe reaim must hit the second duplicate link even when unscaled Y exceeds visual height')
  assert.equal(out.shadowK, 'second', 'reaim over child Shadow DOM icon inside duplicate light <a> must resolve to that <a>')
  assert.equal(out.sameTagIsLightIc, true, 'reaim over same-tag Shadow <span> inside duplicate light <span> must climb to light <span> in targetRoot')
  assert.equal(typeof out.foreignRes, 'string', 'unrelated Shadow DOM hit outside targetRoot must still be rejected')
})

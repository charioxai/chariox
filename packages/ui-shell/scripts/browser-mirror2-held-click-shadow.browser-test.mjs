// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: held-click capture, state diagnostics, and replay pierce open
// ShadowRoots, follow assignedSlot to enclosing Shadow interactive controls, and find shifted
// unique Shadow DOM targets while safely dropping ambiguous matches.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  stdin: { contents: "export * from './held-click.js'; export * from '../kernel/mirror-input-page.js'", resolveDir: src('../src/kernel-browser'), loader: 'ts' },
  bundle: true, format: 'iife', globalName: 'HeldMod', write: false,
})

test('MP-08/MP-10 Row 1449: held-click captures and replays Shadow DOM, slotted, and shifted Shadow DOM controls safely', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>body{margin:0}#layers{position:relative;width:500px;height:400px}</style><div id="layers"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    const layers = document.getElementById('layers')
    const mountPage = (inert, shiftPx = 0) => {
      const frame = document.createElement('iframe')
      frame.style.cssText = 'position:absolute;left:0;top:0;width:500px;height:400px;border:0;visibility:visible'
      frame.inert = inert
      HeldMod.notePageFrame(frame, inert ? 'old' : 'new')
      layers.appendChild(frame)
      const doc = frame.contentDocument
      doc.open()
      doc.write(`<!doctype html><html><body style="margin:0;padding-top:${shiftPx}px">
        <div id="navHost" style="padding:8px"></div>
        <div id="slotHost" style="padding:8px"><span id="slotText">Subscribe</span></div>
        <div id="customBtn" role="button" style="margin:8px;width:140px;height:36px"></div>
        <div id="dupHost1" style="padding:8px"></div>
        <div id="dupHost2" style="padding:8px"></div>
      </body></html>`)
      doc.close()

      const srNav = doc.getElementById('navHost').attachShadow({ mode: 'open' })
      srNav.innerHTML = '<button id="saveBtn" style="width:120px;height:36px">Save</button><button id="shiftBtn" style="margin-left:12px;width:120px;height:36px">Continue</button>'

      const srSlot = doc.getElementById('slotHost').attachShadow({ mode: 'open' })
      srSlot.innerHTML = '<button id="subBtn" style="width:140px;height:36px"><slot></slot></button>'

      const srCustom = doc.getElementById('customBtn').attachShadow({ mode: 'open' })
      srCustom.innerHTML = '<style>:host{display:block;color:red}</style><span id="customLabel">Launch</span>'

      const srDup1 = doc.getElementById('dupHost1').attachShadow({ mode: 'open' })
      srDup1.innerHTML = '<button style="width:100px;height:32px">Duplicate</button>'
      const srDup2 = doc.getElementById('dupHost2').attachShadow({ mode: 'open' })
      srDup2.innerHTML = '<button style="width:100px;height:32px">Duplicate</button>'

      const clicks = { save: 0, shift: 0, sub: 0, custom: 0, dup: 0 }
      srNav.getElementById('saveBtn').addEventListener('click', () => { clicks.save++ })
      srNav.getElementById('shiftBtn').addEventListener('click', () => { clicks.shift++ })
      srSlot.getElementById('subBtn').addEventListener('click', () => { clicks.sub++ })
      doc.getElementById('customBtn').addEventListener('click', () => { clicks.custom++ })
      srDup1.querySelector('button').addEventListener('click', () => { clicks.dup++ })
      srDup2.querySelector('button').addEventListener('click', () => { clicks.dup++ })
      return { frame, doc, srNav, srSlot, srCustom, srDup1, clicks }
    }

    HeldMod.notePageSite('old', 'https://a.example/one')
    HeldMod.notePageSite('new', 'https://a.example/two')
    const oldPage = mountPage(true, 0)
    const center = el => { const r = el.getBoundingClientRect(); return { clientX: r.left + r.width / 2, clientY: r.top + r.height / 2 } }
    const clickEv = pt => new MouseEvent('click', { button: 0, clientX: pt.clientX, clientY: pt.clientY })

    // 1. Capture held click on Shadow DOM #saveBtn, slotted #slotText inside Shadow #subBtn, custom role=button with shadow style+label, Shadow #shiftBtn, and ambiguous Shadow Duplicate.
    const heldSave = HeldMod.captureHeldClick(layers, clickEv(center(oldPage.srNav.getElementById('saveBtn'))), 1000)
    const heldSub = HeldMod.captureHeldClick(layers, clickEv(center(oldPage.doc.getElementById('slotText'))), 1000)
    const heldCustom = HeldMod.captureHeldClick(layers, clickEv(center(oldPage.srCustom.getElementById('customLabel'))), 1000)
    const heldShift = HeldMod.captureHeldClick(layers, clickEv(center(oldPage.srNav.getElementById('shiftBtn'))), 1000)
    const heldDup = HeldMod.captureHeldClick(layers, clickEv(center(oldPage.srDup1.querySelector('button'))), 1000)

    oldPage.frame.remove()

    // 2. Replay unshifted clicks into live new document.
    const liveSame = mountPage(false, 0)
    const replayedSave = heldSave ? HeldMod.replayHeldClick(liveSame.frame, heldSave, 1100) : false
    const replayedSub = heldSub ? HeldMod.replayHeldClick(liveSame.frame, heldSub, 1100) : false
    const replayedCustom = heldCustom ? HeldMod.replayHeldClick(liveSame.frame, heldCustom, 1100) : false
    const sameClicks = { ...liveSame.clicks }
    liveSame.frame.remove()

    // 3. Replay shifted clicks (+80 px down) into live new document: unique Shadow #shiftBtn must replay; ambiguous Shadow Duplicate must drop!
    const liveShifted = mountPage(false, 80)
    const shiftState = heldShift ? HeldMod.heldClickState(liveShifted.frame, { ...heldShift, src: 'shown' }) : ''
    const replayedShift = heldShift ? HeldMod.replayHeldClick(liveShifted.frame, heldShift, 1100) : false
    const replayedDup = heldDup ? HeldMod.replayHeldClick(liveShifted.frame, heldDup, 1100) : false
    const shiftedClicks = { ...liveShifted.clicks }
    liveShifted.frame.remove()

    // 4. Shifted page exceeding the 20,000-element deep scan budget with matching buttons on opposite
    // sides of the limit must refuse uniqueness-based replay rather than clicking the first match.
    const liveHuge = mountPage(false, 80)
    const hugeDoc = liveHuge.doc
    const hugeBefore = hugeDoc.createElement('button')
    hugeBefore.textContent = 'OverLimit'
    let hugeClicks = 0
    hugeBefore.addEventListener('click', () => { hugeClicks++ })
    hugeDoc.body.prepend(hugeBefore)
    const filler = hugeDoc.createDocumentFragment()
    for (let i = 0; i < 20_050; i++) filler.appendChild(hugeDoc.createElement('span'))
    hugeDoc.body.appendChild(filler)
    const hugeAfter = hugeDoc.createElement('button')
    hugeAfter.textContent = 'OverLimit'
    hugeAfter.addEventListener('click', () => { hugeClicks++ })
    hugeDoc.body.appendChild(hugeAfter)
    const heldHuge = { x: 450, y: 380, tag: 'button', text: 'OverLimit', href: null, label: null, id: null, at: 1000, src: 'shown' }
    const hugeState = HeldMod.heldClickState(liveHuge.frame, heldHuge)
    const replayedHuge = HeldMod.replayHeldClick(liveHuge.frame, heldHuge, 1100)
    liveHuge.frame.remove()

    return {
      heldSave: heldSave && { tag: heldSave.tag, id: heldSave.id, text: heldSave.text },
      heldSub: heldSub && { tag: heldSub.tag, id: heldSub.id, text: heldSub.text },
      heldCustom: heldCustom && { tag: heldCustom.tag, id: heldCustom.id, text: heldCustom.text },
      replayedSave, replayedSub, replayedCustom, sameClicks,
      shiftState, replayedShift, replayedDup, shiftedClicks,
      hugeState, replayedHuge, hugeClicks,
    }
  })

  assert.deepEqual(out.heldSave, { tag: 'button', id: 'saveBtn', text: 'Save' }, `must capture inner Shadow button, not host (${JSON.stringify(out.heldSave)})`)
  assert.deepEqual(out.heldSub, { tag: 'button', id: 'subBtn', text: 'Subscribe' }, `must resolve slotted span to enclosing Shadow button (${JSON.stringify(out.heldSub)})`)
  assert.deepEqual(out.heldCustom, { tag: 'div', id: 'customBtn', text: 'Launch' }, `must resolve custom role=button shadow label without <style> CSS text (${JSON.stringify(out.heldCustom)})`)
  assert.equal(out.replayedSave, true)
  assert.equal(out.replayedSub, true)
  assert.equal(out.replayedCustom, true)
  assert.equal(out.sameClicks.save, 1, 'replayed click must hit Shadow #saveBtn')
  assert.equal(out.sameClicks.sub, 1, 'replayed click must hit Shadow #subBtn')
  assert.equal(out.sameClicks.custom, 1, 'replayed click must hit #customBtn')
  assert.ok(out.shiftState.includes('same=1'), `heldClickState must count unique shifted Shadow target (${out.shiftState})`)
  assert.equal(out.replayedShift, true, 'shifted unique Shadow DOM button must replay')
  assert.equal(out.shiftedClicks.shift, 1)
  assert.equal(out.replayedDup, false, 'shifted ambiguous Shadow DOM buttons must safely drop')
  assert.equal(out.shiftedClicks.dup, 0)
  assert.ok(out.hugeState.includes('same=1+'), `incomplete scan must mark count with + (${out.hugeState})`)
  assert.equal(out.replayedHuge, false, 'incomplete scan must refuse uniqueness-based replay when duplicate may lie past scan limit')
  assert.equal(out.hugeClicks, 0)
})

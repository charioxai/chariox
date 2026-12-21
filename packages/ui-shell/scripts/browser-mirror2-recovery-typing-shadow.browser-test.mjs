// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: recovery-typing pierces open ShadowRoots and same-origin iframes
// for direct held clicks, window-point recovery clicks (including slotted Shadow controls and
// bordered/padded child iframe coordinates), and focus restoration on cancel.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel-browser/recovery-typing.ts')],
  bundle: true, format: 'iife', globalName: 'RecMod', write: false,
})
const locBundle = await build({
  entryPoints: [src('../src/kernel/mirror-locator.ts')],
  bundle: true, format: 'iife', globalName: 'LocMod', write: false,
})

test('MP-08/MP-10 Row 1449: recovery-typing pierces Shadow DOM and same-origin iframes for clicks and focus restore', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>body{margin:0}#root{position:relative;width:600px;height:500px}#wrap{position:relative;width:600px;height:500px}</style><div id="root"><div id="wrap"></div></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.addScriptTag({ content: locBundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    const root = document.getElementById('root')
    const wrap = document.getElementById('wrap')
    const mountFrame = () => {
      const frame = document.createElement('iframe')
      frame.style.cssText = 'position:absolute;left:0;top:0;width:600px;height:500px;border:0'
      wrap.appendChild(frame)
      const doc = frame.contentDocument
      doc.open()
      doc.write(`<!doctype html><html><body style="margin:0;padding:10px">
        <div id="inputHost" style="margin-bottom:8px"></div>
        <div id="btnHost" style="margin-bottom:8px"></div>
        <div id="slotHost" style="margin-bottom:8px"><span id="slotLabel">Accept</span></div>
        <iframe id="child" style="display:block;width:240px;height:120px;border:10px solid transparent;padding:6px;box-sizing:content-box"></iframe>
      </body></html>`)
      doc.close()
      const srInput = doc.getElementById('inputHost').attachShadow({ mode: 'open' })
      srInput.innerHTML = '<input id="srInput" type="text" style="width:160px;height:28px">'
      const srBtn = doc.getElementById('btnHost').attachShadow({ mode: 'open' })
      srBtn.innerHTML = '<button id="srBtn" style="width:120px;height:36px">ShadowGo</button>'
      const srSlot = doc.getElementById('slotHost').attachShadow({ mode: 'open' })
      srSlot.innerHTML = '<button id="slotBtn" style="width:140px;height:36px"><slot></slot></button>'
      const child = doc.getElementById('child')
      const childDoc = child.contentDocument
      childDoc.open()
      childDoc.write('<!doctype html><html><body style="margin:0;padding:20px"><button id="innerBtn" style="width:100px;height:40px">Inner</button></body></html>')
      childDoc.close()
      return { frame, doc, srInput, srBtn, srSlot, child, childDoc }
    }

    const held = mountFrame()
    // Focus inner Shadow DOM input before starting recovery capture.
    const srInputEl = held.srInput.getElementById('srInput')
    srInputEl.focus()
    const heldPins = []
    const off = RecMod.captureRecoveryTyping(held.frame, wrap, (action, pin) => {
      heldPins.push({ action, pin })
    })

    const frameRect = held.frame.getBoundingClientRect()
    const centerInOuter = el => {
      const r = el.getBoundingClientRect()
      return { x: frameRect.left + r.left + r.width / 2, y: frameRect.top + r.top + r.height / 2 }
    }
    const innerCenterInOuter = () => {
      const cr = held.child.getBoundingClientRect()
      const ir = held.childDoc.getElementById('innerBtn').getBoundingClientRect()
      // border=10 + padding=6 on #child
      return { x: frameRect.left + cr.left + 16 + ir.left + ir.width / 2, y: frameRect.top + cr.top + 16 + ir.top + ir.height / 2 }
    }

    // 1. Direct held-page click on Shadow #srBtn and nested iframe #innerBtn.
    const ptSrBtn = centerInOuter(held.srBtn.getElementById('srBtn'))
    wrap.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, button: 0, clientX: ptSrBtn.x, clientY: ptSrBtn.y }))
    const ptInner = innerCenterInOuter()
    wrap.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, button: 0, clientX: ptInner.x, clientY: ptInner.y }))

    // 2. Window-point recovery clicks via holdRecoveryClick on slotted #slotLabel and nested iframe #innerBtn.
    const ptSlot = centerInOuter(held.doc.getElementById('slotLabel'))
    const handledSlot = RecMod.holdRecoveryClick(root, new MouseEvent('click', { bubbles: true, cancelable: true, button: 0, clientX: ptSlot.x, clientY: ptSlot.y }))
    const handledInnerWin = RecMod.holdRecoveryClick(root, new MouseEvent('click', { bubbles: true, cancelable: true, button: 0, clientX: ptInner.x, clientY: ptInner.y }))

    // Mount an identical replacement mirror frame and resolve all 4 pinned clicks via LocMod.findNode.
    const repl = mountFrame()
    const resolveOnRepl = locator => {
      const node = LocMod.findNode(repl.doc, locator)
      return node && node.nodeType === 1 ? node.id || node.localName : null
    }
    const resolved = heldPins.map(({ pin }) => pin ? pin(resolveOnRepl, repl.frame) : null)

    // 3. End recovery back onto the original held frame: focus must return to Shadow #srInput, not #inputHost!
    off(held.frame)
    const restoredActive = {
      docActive: held.doc.activeElement?.id ?? null,
      shadowActive: held.srInput.activeElement?.id ?? null,
    }

    repl.frame.remove()
    held.frame.remove()
    return { handledSlot, handledInnerWin, resolved, restoredActive }
  })

  assert.equal(out.handledSlot, true)
  assert.equal(out.handledInnerWin, true)
  assert.equal(out.resolved.length, 4)
  assert.equal(out.resolved[0]?.node_id, 'srBtn', `direct held click must pierce ShadowRoot (${JSON.stringify(out.resolved[0])})`)
  assert.ok(out.resolved[0].x > 40 && out.resolved[0].x < 80 && out.resolved[0].y > 10 && out.resolved[0].y < 26)
  assert.equal(out.resolved[1]?.node_id, 'innerBtn', `direct held click must pierce same-origin iframe (${JSON.stringify(out.resolved[1])})`)
  assert.ok(out.resolved[1].x > 35 && out.resolved[1].x < 65 && out.resolved[1].y > 10 && out.resolved[1].y < 30, `nested iframe direct click offset must be local to innerBtn (${JSON.stringify(out.resolved[1])})`)
  assert.equal(out.resolved[2]?.node_id, 'slotBtn', `window-point click on slotted text must resolve enclosing Shadow button (${JSON.stringify(out.resolved[2])})`)
  assert.equal(out.resolved[3]?.node_id, 'innerBtn', `window-point click must pierce same-origin iframe (${JSON.stringify(out.resolved[3])})`)
  assert.ok(out.resolved[3].x > 35 && out.resolved[3].x < 65 && out.resolved[3].y > 10 && out.resolved[3].y < 30, `nested iframe window-point offset must be local to innerBtn (${JSON.stringify(out.resolved[3])})`)
  assert.deepEqual(out.restoredActive, { docActive: 'inputHost', shadowActive: 'srInput' }, `cancel recovery must restore focus to inner Shadow input (${JSON.stringify(out.restoredActive)})`)
})

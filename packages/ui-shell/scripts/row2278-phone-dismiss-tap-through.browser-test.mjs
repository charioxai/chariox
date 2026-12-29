// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2278: real-Chrome 390-wide touch verification that closing a phone overlay, floating assistant, or menu
// never taps through to controls underneath, and never blocks an immediate second real tap.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const CHROME = process.env.CHROMIUM_EXECUTABLE || '/opt/google/chrome/chrome'

const HARNESS_ENTRY = `
import React, { useLayoutEffect, useRef, useState } from "react"
import { createRoot } from "react-dom/client"
import PhoneFloatingWindow from "./src/terminal-os/phone-floating-window.js"
import { Overlay } from "./src/terminal-os/overlay.js"
import { useChoiceMenu } from "./src/terminal-os/use-choice-menu.js"
import { useFastTouchTap } from "./src/terminal-os/use-fast-touch-tap.js"

const memStorage = (() => {
  const m = new Map()
  return { read: k => m.get(k) ?? null, write: (k, v) => m.set(k, v), remove: k => m.delete(k) }
})()

function UnderlyingCalendar({ onOpen }: { onOpen: () => void }) {
  const homeRef = useRef<HTMLDivElement>(null)
  useFastTouchTap(homeRef, true, ".desktop-tile", ".desktop-home")
  return (
    <div ref={homeRef} className="desktop-home" style={{ position: "fixed", inset: 0, zIndex: 1 }}>
      <button
        id="calendar-tile"
        type="button"
        className="desktop-tile"
        onClick={onOpen}
        style={{ position: "fixed", left: "12px", top: "460px", width: "96px", height: "96px", background: "#dbeafe", border: "1px solid #2563eb" }}
      >
        Calendar
      </button>
      <button
        id="backdrop-under-tile"
        type="button"
        className="desktop-tile"
        onClick={onOpen}
        style={{ position: "fixed", left: "140px", top: "120px", width: "120px", height: "120px", background: "#dcfce7", border: "1px solid #16a34a" }}
      >
        Notes
      </button>
    </div>
  )
}

export function mountScenario(container: HTMLElement, scenario: "assistant" | "overlay" | "menu") {
  ;(window as unknown as Record<string, unknown>).__calendarOpens = 0
  ;(window as unknown as Record<string, unknown>).__closed = 0
  const bumpOpen = () => {
    ;(window as unknown as Record<string, number>).__calendarOpens += 1
  }
  const bumpClose = () => {
    ;(window as unknown as Record<string, number>).__closed += 1
  }

  function AssistantScenario() {
    const [open, setOpen] = useState(true)
    useLayoutEffect(() => {
      // Position the floating assistant header directly over #calendar-tile (x=12..108, y=460..556).
      const el = document.querySelector<HTMLElement>(".phone-assistant")
      if (el) {
        el.style.position = "fixed"
        el.style.left = "12px"
        el.style.right = "12px"
        el.style.top = "460px"
        el.style.height = "260px"
        el.style.zIndex = "50"
        el.style.background = "#fff"
        el.style.border = "1px solid #ccc"
        const hdr = el.querySelector<HTMLElement>("header")
        if (hdr) {
          hdr.style.display = "flex"
          hdr.style.alignItems = "center"
          hdr.style.height = "48px"
        }
        const closeBtn = el.querySelector<HTMLElement>('button[aria-label="Close"]')
        const cal = document.getElementById("calendar-tile")
        if (closeBtn) {
          closeBtn.style.width = "48px"
          closeBtn.style.height = "48px"
          if (cal) {
            const r = closeBtn.getBoundingClientRect()
            cal.style.left = Math.round(r.left) + "px"
            cal.style.top = Math.round(r.top) + "px"
          }
        }
      }
    }, [open])
    return (
      <div className="terminal-os">
        <div className="shell variant-a">
          <UnderlyingCalendar onOpen={bumpOpen} />
          {open ? (
            <PhoneFloatingWindow
              name="assistant"
              storage={memStorage as never}
              className="phone-assistant"
              label="Assistant"
              openSequence={1}
              onClose={() => { bumpClose(); setOpen(false) }}
              labels={{ close: "Close", maximize: "Full", shrink: "Mini", show: "Show" }}
              title={() => <span>Assistant</span>}
              contentClassName="assistant-thread"
              contentKey="a1"
            >
              {() => <div>Assistant conversation</div>}
            </PhoneFloatingWindow>
          ) : null}
        </div>
      </div>
    )
  }

  function OverlayScenario() {
    const [open, setOpen] = useState(true)
    return (
      <div className="terminal-os">
        <style>{
          ".shell-overlay[hidden]{display:none!important}.shell-overlay{position:fixed;inset:0;z-index:50;background:rgba(0,0,0,0.3);display:flex;align-items:flex-end}.test-sheet{width:100%;height:260px;background:#fff}"
        }</style>
        <div className="shell variant-a">
          <UnderlyingCalendar onOpen={bumpOpen} />
          <Overlay
            open={open}
            label="Test sheet"
            className="test-sheet"
            onClose={() => { bumpClose(); setOpen(false) }}
          >
            <div>Sheet body</div>
          </Overlay>
        </div>
      </div>
    )
  }

  function MenuScenario() {
    const [open, setOpen] = useState(true)
    const [anchorEl, setAnchorEl] = useState<HTMLButtonElement | null>(null)
    const menuRef = useRef<HTMLDivElement>(null)
    useChoiceMenu(open ? anchorEl : null, menuRef, () => { bumpClose(); setOpen(false) })
    return (
      <div className="terminal-os">
        <div className="shell variant-a">
          <UnderlyingCalendar onOpen={bumpOpen} />
          <button ref={setAnchorEl} type="button" style={{ position: "fixed", left: "12px", top: "12px", zIndex: 40 }}>Menu</button>
          {open ? (
            <div ref={menuRef} role="menu" style={{ position: "fixed", left: "12px", top: "56px", width: "160px", height: "80px", background: "#fff", border: "1px solid #ccc", zIndex: 50 }}>
              <button type="button" role="menuitem">Item 1</button>
            </div>
          ) : null}
        </div>
      </div>
    )
  }

  const root = createRoot(container)
  root.render(
    scenario === "assistant" ? <AssistantScenario />
      : scenario === "overlay" ? <OverlayScenario />
      : <MenuScenario />,
  )
  return () => root.unmount()
}
`

const bundle = await build({
  stdin: { contents: HARNESS_ENTRY, resolveDir: src('..'), loader: 'tsx', sourcefile: 'row2278-harness.tsx' },
  bundle: true,
  format: 'iife',
  globalName: 'Row2278',
  write: false,
  jsx: 'automatic',
  define: { 'process.env.NODE_ENV': '"production"' },
})

const wait = ms => new Promise(resolve => setTimeout(resolve, ms))

async function tapTouch(cdp, x, y, id = 1) {
  await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y, id }] })
  await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
}

test('Row 2278: closing phone Assistant X, Overlay backdrop, and choice menu via real Chrome touch never taps through and never blocks the next real tap', { timeout: 30_000 }, async t => {
  const browser = await chromium.launch({
    executablePath: CHROME,
    headless: true,
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())

  const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true, deviceScaleFactor: 1 })
  t.after(() => ctx.close())

  async function openScenario(scenario) {
    const page = await ctx.newPage()
    await page.setContent('<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><style>html,body,#root{margin:0;padding:0;width:100%;height:100%;overflow:hidden}</style></head><body><div id="root"></div></body></html>')
    await page.addScriptTag({ content: bundle.outputFiles[0].text })
    await page.evaluate(s => window.Row2278.mountScenario(document.getElementById('root'), s), scenario)
    await wait(60)
    const cdp = await ctx.newCDPSession(page)
    return { page, cdp }
  }

  // 1) Overlay backdrop over #backdrop-under-tile (x=140..260, y=120..240)
  await t.test('Overlay backdrop touch dismiss does not tap through to underlying tile', async () => {
    const { page, cdp } = await openScenario('overlay')
    const box = await page.evaluate(() => {
      const b = document.getElementById('backdrop-under-tile').getBoundingClientRect()
      return { x: Math.round(b.left + b.width / 2), y: Math.round(b.top + b.height / 2) }
    })
    await tapTouch(cdp, box.x, box.y, 1)
    await wait(80)
    const afterDismiss = await page.evaluate(() => ({ closed: window.__closed, opens: window.__calendarOpens }))
    assert.equal(afterDismiss.closed, 1, 'overlay must close on backdrop touch tap')
    assert.equal(afterDismiss.opens, 0, `overlay backdrop touch dismiss must NOT tap through to underlying tile, got ${JSON.stringify(afterDismiss)}`)

    // Immediate next real tap (0ms extra wait after dismiss settled) must activate the underlying tile.
    await tapTouch(cdp, box.x, box.y, 2)
    await wait(80)
    const afterSecond = await page.evaluate(() => ({ closed: window.__closed, opens: window.__calendarOpens }))
    assert.equal(afterSecond.opens, 1, `immediate second real tap must open underlying tile, got ${JSON.stringify(afterSecond)}`)
    await page.close()
  })

  // 2) Un-scrimmed choice menu dismissed by tapping outside directly over #backdrop-under-tile
  await t.test('Choice menu outside touch dismiss does not tap through to underlying tile', async () => {
    const { page, cdp } = await openScenario('menu')
    const box = await page.evaluate(() => {
      const b = document.getElementById('backdrop-under-tile').getBoundingClientRect()
      return { x: Math.round(b.left + b.width / 2), y: Math.round(b.top + b.height / 2) }
    })
    await tapTouch(cdp, box.x, box.y, 3)
    await wait(80)
    const afterDismiss = await page.evaluate(() => ({ closed: window.__closed, opens: window.__calendarOpens }))
    assert.equal(afterDismiss.closed, 1, 'choice menu must close on outside touch tap')
    assert.equal(afterDismiss.opens, 0, `outside touch dismiss must NOT tap through to underlying tile, got ${JSON.stringify(afterDismiss)}`)

    await tapTouch(cdp, box.x, box.y, 4)
    await wait(80)
    const afterSecond = await page.evaluate(() => ({ closed: window.__closed, opens: window.__calendarOpens }))
    assert.equal(afterSecond.opens, 1, `immediate second real tap after menu dismiss must open underlying tile, got ${JSON.stringify(afterSecond)}`)
    await page.close()
  })

  // 3) PhoneFloatingWindow X button over #calendar-tile — including when touchstart is non-cancelable
  //    (as during momentum scroll / active compositor gesture on real phones) so browser synthesizes click.
  await t.test('PhoneFloatingWindow X does not tap through when touchstart is non-cancelable', async () => {
    const { page, cdp } = await openScenario('assistant')
    const box = await page.evaluate(() => {
      const b = document.querySelector('.phone-assistant button[aria-label="Close"]').getBoundingClientRect()
      return { x: Math.round(b.left + b.width / 2), y: Math.round(b.top + b.height / 2) }
    })
    // Simulate a non-cancelable touchstart (cancelable: false) followed by real pointerup/touchend/click:
    // on main 4fd4dff43a4, PhoneFloatingWindow's pointerup calls button.click() which unmounts the panel
    // before the browser's compatibility click fires at (x, y) on #calendar-tile!
    await page.evaluate(async ({ x, y }) => {
      const btn = document.querySelector('.phone-assistant button[aria-label="Close"]')
      const touch = new Touch({ identifier: 9, target: btn, clientX: x, clientY: y, pageX: x, pageY: y })
      btn.dispatchEvent(new TouchEvent('touchstart', { bubbles: true, cancelable: false, touches: [touch], targetTouches: [touch], changedTouches: [touch] }))
      btn.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true, isPrimary: true, pointerId: 9, pointerType: 'touch', button: 0, clientX: x, clientY: y }))
      btn.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, cancelable: true, isPrimary: true, pointerId: 9, pointerType: 'touch', button: 0, clientX: x, clientY: y }))
      // Flush React's state update (as Chromium does between pointerup and the synthesized compatibility click task).
      await new Promise(resolve => setTimeout(resolve, 0))
      const hitAtEnd = document.elementFromPoint(x, y)
      const endTouch = new Touch({ identifier: 9, target: hitAtEnd, clientX: x, clientY: y, pageX: x, pageY: y })
      const te = new TouchEvent('touchend', { bubbles: true, cancelable: true, touches: [], targetTouches: [], changedTouches: [endTouch] })
      const cancelled = !hitAtEnd.dispatchEvent(te)
      if (!cancelled) {
        const hitAtClick = document.elementFromPoint(x, y)
        hitAtClick.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, detail: 1, clientX: x, clientY: y }))
      }
    }, box)
    await wait(80)
    const afterNonCancelable = await page.evaluate(() => ({ closed: window.__closed, opens: window.__calendarOpens }))
    assert.equal(afterNonCancelable.closed, 1, 'Assistant X must close the floating window')
    assert.equal(afterNonCancelable.opens, 0, `Assistant X must NOT tap through to Calendar underneath when touchstart is non-cancelable, got ${JSON.stringify(afterNonCancelable)}`)

    // And an immediate real touch tap at the same coordinates must open Calendar cleanly!
    await tapTouch(cdp, box.x, box.y, 10)
    await wait(80)
    const afterSecond = await page.evaluate(() => ({ closed: window.__closed, opens: window.__calendarOpens }))
    assert.equal(afterSecond.opens, 1, `immediate second real tap after Assistant X close must open Calendar, got ${JSON.stringify(afterSecond)}`)
    await page.close()
  })

  // 4) Normal real-Chrome CDP touch tap on PhoneFloatingWindow X over #calendar-tile + immediate second real tap
  await t.test('PhoneFloatingWindow X real CDP touch tap closes without tapping through and allows immediate second tap', async () => {
    const { page, cdp } = await openScenario('assistant')
    const box = await page.evaluate(() => {
      const b = document.querySelector('.phone-assistant button[aria-label="Close"]').getBoundingClientRect()
      return { x: Math.round(b.left + b.width / 2), y: Math.round(b.top + b.height / 2) }
    })
    await tapTouch(cdp, box.x, box.y, 11)
    await wait(80)
    const afterDismiss = await page.evaluate(() => ({ closed: window.__closed, opens: window.__calendarOpens }))
    assert.equal(afterDismiss.closed, 1, 'Assistant X must close on real CDP touch tap')
    assert.equal(afterDismiss.opens, 0, `Assistant X real CDP touch tap must NOT tap through to Calendar, got ${JSON.stringify(afterDismiss)}`)

    await tapTouch(cdp, box.x, box.y, 12)
    await wait(80)
    const afterSecond = await page.evaluate(() => ({ closed: window.__closed, opens: window.__calendarOpens }))
    assert.equal(afterSecond.opens, 1, `immediate second real CDP touch tap must open Calendar, got ${JSON.stringify(afterSecond)}`)
    await page.close()
  })
})

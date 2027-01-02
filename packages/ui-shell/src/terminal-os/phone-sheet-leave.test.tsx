// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { layers } from "@chariox/terminal-os-model"
import { appearanceStyles } from "./appearance/appearance-styles.js"
import PhoneSheetControls from "./phone-sheet-controls.js"
import { createSheetDrag } from "./phone-sheet-drag.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { AgentsPanelSlot, type AgentsPanelState } from "./agents-panel-slot.js"

/** A phone shell over a window. `open` puts a surface in it as React would, and returns what closes it. */
function phone(t: TestContext) {
  const before = window.matchMedia, page = document.createElement("div")
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  window.matchMedia = ((query: string) => ({ matches: !query.includes(": reduce"), media: query })) as typeof window.matchMedia
  Object.assign(window.HTMLElement.prototype, { animate: () => ({}) })
  page.className = "terminal-os"; page.innerHTML = '<div class="shell" data-phone-window="true"></div>'; document.body.append(page)
  const shell = page.firstElementChild as HTMLElement
  t.after(() => { window.matchMedia = before; delete (window.HTMLElement.prototype as { animate?: unknown }).animate; page.remove() })
  const open = async (html: string, host: HTMLElement = shell) => {
    const holder = document.createElement("div"); holder.innerHTML = html
    const layer = holder.firstElementChild as HTMLElement, sheet = layer.matches(".shell-overlay") ? layer.firstElementChild as HTMLElement : layer
    host.append(layer)
    const root = createRoot(sheet)
    await act(async () => root.render(<PhoneSheetControls back={() => {}} />))
    return { layer, sheet, close: async () => { await act(async () => { root.unmount(); layer.remove() }) }, hide: async () => { await act(async () => { root.render(null); layer.hidden = true }) } }
  }
  return { shell, open }
}

test("row 1394: a menu over a sheet leaves above that sheet, with its shade under it, at the height and place it had", async t => {
  const { shell, open } = phone(t)
  const below = await open('<div class="shell-overlay"><div aria-modal="true"></div></div>')
  const menu = await open('<div class="provider-menu" role="menu"></div>')
  assert.equal(menu.layer.style.getPropertyValue("--phone-sheet-level"), "2")
  menu.sheet.style.setProperty("--phone-sheet-top", "20px"); menu.sheet.style.setProperty("--phone-sheet-height", "300px")
  await menu.close()
  const scrim = shell.querySelector<HTMLElement>(".phone-menu-scrim")!, order = [...shell.children]
  assert.equal(scrim.dataset.leaving, ""); assert.equal(menu.layer.dataset.leaving, "")
  assert.ok(order.indexOf(below.layer) < order.indexOf(scrim) && order.indexOf(scrim) < order.indexOf(menu.layer), "the shade lies between the sheet and its menu")
  assert.equal(menu.layer.style.getPropertyValue("--phone-sheet-level"), "1", "as high as the sheet below, and later in the page")
  assert.equal(scrim.style.zIndex, "var(--z-sheet)")
  assert.deepEqual([menu.sheet.dataset.phoneSheet, menu.sheet.dataset.phoneWindowSheet, menu.sheet.style.getPropertyValue("--phone-sheet-top"), menu.sheet.style.getPropertyValue("--phone-sheet-height")], ["", "true", "20px", "300px"])
  await below.close()
  assert.equal(below.layer.style.getPropertyValue("--phone-sheet-level"), "0"); assert.equal(below.layer.dataset.hasPhoneSheet, "true")
})

test("row 1394: a sheet pulled down takes its shade along, and leaves with movement again the next time", async t => {
  const { open } = phone(t)
  const { layer, sheet, close } = await open('<div class="shell-overlay"><div aria-modal="true"></div></div>')
  Object.defineProperty(sheet, "offsetHeight", { value: 400 })
  let dismissed = 0
  const drag = createSheetDrag(() => ({ sheet, scrim: null }), () => { dismissed += 1 })
  const at = (clientY: number, timeStamp: number) => ({ clientY, timeStamp, pointerId: 1, isPrimary: true, button: 0, target: sheet, currentTarget: {} }) as never
  drag.onPointerDown(at(0, 0)); drag.onPointerMove(at(200, 100)); drag.onPointerUp(at(200, 110))
  assert.equal(layer.dataset.sheetDismissing, ""); assert.equal(layer.style.backgroundColor, "")
  sheet.dispatchEvent(Object.assign(new window.Event("transitionend"), { propertyName: "transform" }))
  assert.equal(dismissed, 1); assert.equal(layer.dataset.sheetDismissing, undefined); assert.equal(sheet.dataset.sheetGone, "")
  await close()
  assert.equal(layer.dataset.leaving, undefined, "it is already gone"); assert.equal(sheet.dataset.sheetGone, undefined)
})

test("row 1394: a sheet grabbed on its way in is in its place at once and follows the finger", async t => {
  const { open } = phone(t)
  const { sheet, close } = await open('<div class="shell-overlay"><div aria-modal="true"></div></div>')
  let coming = true
  Object.assign(sheet, { getAnimations: () => coming ? [{ finish: () => { coming = false } }] : [] })
  const drag = createSheetDrag(() => ({ sheet, scrim: null }), () => {})
  const at = (clientY: number, timeStamp: number) => ({ clientY, timeStamp, pointerId: 1, isPrimary: true, button: 0, target: sheet, currentTarget: {} }) as never
  drag.onPointerDown(at(0, 0)); assert.equal(coming, false, "the running way in would hold the sheet against the finger")
  drag.onPointerMove(at(40, 20)); assert.equal(sheet.style.transform, "translate3d(0, 40px, 0)")
  drag.cancel(); await close()
})

test("row 1394: a menu in the layer of the sheet that opened it leaves by itself, and that sheet keeps its look", async t => {
  const { open } = phone(t)
  const below = await open('<div class="shell-overlay"><div aria-modal="true"></div></div>')
  const menu = await open('<div class="provider-menu" role="menu"></div>', below.layer)
  await menu.close()
  assert.equal(menu.layer.dataset.leaving, ""); assert.equal(below.layer.querySelector<HTMLElement>(".phone-menu-scrim")?.dataset.leaving, "")
  assert.deepEqual([below.layer.dataset.leaving, below.layer.dataset.hasPhoneSheet, below.layer.style.getPropertyValue("--phone-sheet-level"), below.sheet.dataset.phoneSheet], [undefined, "true", "1", ""])
  await below.close()
})

test("row 1394: a sheet its owner only hides leaves with its Back bar in place", async t => {
  const { open } = phone(t)
  const { layer, sheet, hide } = await open('<div class="shell-overlay"><div aria-modal="true"></div></div>')
  await hide()
  assert.equal(layer.dataset.leaving, ""); assert.ok(sheet.firstElementChild?.matches(".phone-sheet-controls"))
  layer.dispatchEvent(new window.Event("animationend"))
  assert.ok(sheet.querySelector(".phone-sheet-controls") === null); assert.deepEqual([layer.dataset.leaving, layer.dataset.hasPhoneSheet, sheet.dataset.phoneSheet], [undefined, undefined, undefined])
})

test("row 1394: a dialog leaves in the phone look it had, also when its owner takes away all it stood in", async t => {
  const { open } = phone(t), owner = document.createElement("div"); document.body.append(owner)
  const holder = document.createElement("div"); owner.append(holder)
  holder.innerHTML = '<dialog class="ds-modal"></dialog>'
  const dialog = holder.firstElementChild as HTMLElement, { sheet, close } = await open('<div class="ds-modal-inner"></div>', dialog)
  assert.equal(dialog.dataset.hasPhoneSheet, "true")
  const closing = close(); dialog.remove(); owner.remove(); await closing
  t.after(() => dialog.remove())
  assert.ok(dialog.parentElement === document.body); assert.equal(dialog.dataset.leaving, ""); assert.equal(dialog.inert, true)
  assert.equal(dialog.dataset.hasPhoneSheet, "true"); assert.equal(sheet.dataset.phoneSheet, "")
  dialog.dispatchEvent(new window.Event("animationend")); assert.equal(dialog.isConnected, false)
})

test("row 1394: the Start panel moves out above its shade, and only once", async t => {
  const { shell } = phone(t), root = createRoot(shell)
  const show = (open: boolean) => act(async () => root.render(<AgentsPanelSlot compact start={() => null} panel={{ open, controls: { phone: {}, width: "compact", pinned: false, close: () => {} } } as unknown as AgentsPanelState}>{() => <div className="agents-list">Rooms</div>}</AgentsPanelSlot>))
  t.after(() => act(async () => root.unmount()))
  await show(true)
  const panel = shell.querySelector("[data-phone-start-panel]")!, shade = shell.querySelector(".phone-agents-backdrop")!
  await show(false)
  const left = [...shell.querySelectorAll("[data-leaving]")]
  assert.ok(left.length === 2 && left[0] === shade && left[1] === panel); assert.ok(left.every(part => (part as HTMLElement).inert && part.getAttribute("aria-hidden") === "true"))
  await show(true); assert.equal(shell.querySelectorAll("[data-phone-start-panel]:not([data-leaving])").length, 1, "Start opens again while the old one leaves")
  for (const part of left) part.dispatchEvent(new window.Event("animationend"))
  assert.equal(shell.querySelectorAll("[data-leaving]").length, 0); assert.equal(shell.querySelectorAll("[data-phone-start-panel]").length, 1)
})

test("row 1394: the Start panel leaves with its list where the person had scrolled it, also when that list came later", async t => {
  const { shell } = phone(t), root = createRoot(shell), places: number[] = []
  const show = (open: boolean, list: string) => act(async () => root.render(<AgentsPanelSlot compact start={() => null} panel={{ open, controls: { phone: {}, width: "compact", pinned: false, close: () => {} } } as unknown as AgentsPanelState}>{() => <div key={list} className="agents-list" data-list={list} />}</AgentsPanelSlot>))
  t.after(() => act(async () => root.unmount()))
  await show(true, "first"); await show(true, "whole")
  Object.defineProperty(shell.querySelector("[data-list=whole]"), "scrollTop", { get: () => 240, set: (top: number) => { places.push(top) } })
  await show(false, "whole")
  assert.deepEqual(places, [240])
})

test("row 1394: a menu pulled down over a sheet fades its own shade and leaves the one of that sheet", t => {
  const { shell } = phone(t); shell.innerHTML = '<div class="shell-overlay"><div aria-modal="true"></div><div class="phone-menu-scrim"></div><div class="provider-menu" role="menu"></div></div>'
  const layer = shell.firstElementChild as HTMLElement, [, scrim, menu] = [...layer.children] as HTMLElement[]
  Object.defineProperty(menu!, "offsetHeight", { value: 400 })
  const drag = createSheetDrag(() => ({ sheet: menu!, scrim: scrim! }), () => {})
  const at = (clientY: number, timeStamp: number) => ({ clientY, timeStamp, pointerId: 1, isPrimary: true, button: 0, target: menu, currentTarget: {} }) as never
  drag.onPointerDown(at(0, 0)); drag.onPointerMove(at(200, 100)); drag.onPointerUp(at(200, 110))
  assert.equal(scrim!.style.opacity, "0"); assert.equal(layer.dataset.sheetDismissing, undefined)
  drag.cancel()
})

function layerValue(styles: string, element: HTMLElement): number {
  const inline = element.style.zIndex.trim()
  let declared = inline
  if (!declared) {
    for (const [, selector, body] of styles.replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      const value = /(?:^|;)\s*z-index:\s*([^;]+)/.exec(body!)?.[1]?.trim()
      if (value === undefined || /::|@/.test(selector!)) continue
      if (element.matches(selector!.trim())) declared = value
    }
  }
  const token = /^var\(--([\w-]+)\)$/.exec(declared)?.[1]
  assert.ok(token && token in layers, `expected bare named layer token on ${element.className}, got ${JSON.stringify(declared)}`)
  return layers[token as keyof typeof layers]
}

test("row 3035: every phone bottom-sheet menu sits on a higher named layer than its shade, also when nested or leaving", async t => {
  const { shell, open } = phone(t)
  // 1) Level-1 menu over Room/Desk (e.g. prompt-plus-menu, room-view-open-menu, dock-tile-menu)
  const first = await open('<div class="provider-menu prompt-plus-menu" role="menu"></div>')
  assert.equal(first.layer.style.getPropertyValue("--phone-sheet-level"), "1")
  const firstScrim = shell.querySelector<HTMLElement>(".phone-menu-scrim")!
  assert.ok(layerValue(phoneWorkSheetStyles, first.sheet) > layerValue(phoneWorkSheetStyles, firstScrim),
    `level-1 menu (${layerValue(phoneWorkSheetStyles, first.sheet)}) must sit strictly above its shade (${layerValue(phoneWorkSheetStyles, firstScrim)})`)

  // 2) Nested submenu over a menu: lower menu drops to --z-sheet, new scrim shades it, top submenu stays on --z-menu
  const nested = await open('<div class="provider-menu agent-option-submenu" role="menu"></div>')
  const scrims = [...shell.querySelectorAll<HTMLElement>(".phone-menu-scrim")]
  assert.equal(scrims.length, 2)
  assert.equal(layerValue(phoneWorkSheetStyles, first.sheet), layers["z-sheet"], "covered lower menu drops to z-sheet")
  assert.equal(layerValue(phoneWorkSheetStyles, scrims[1]!), layers["z-sheet"], "nested menu shade stays on z-sheet")
  assert.ok(layerValue(phoneWorkSheetStyles, nested.sheet) > layerValue(phoneWorkSheetStyles, scrims[1]!),
    "nested submenu sits strictly above its shade and above the covered lower menu")
  await nested.close()
  assert.ok(layerValue(phoneWorkSheetStyles, first.sheet) > layerValue(phoneWorkSheetStyles, firstScrim),
    "lower menu returns strictly above its shade after nested submenu closes")
  await first.close()

  // 3) Appearance bottom-sheet menus (import / colour / own-theme) also sit strictly above .appearance-phone-scrim
  shell.innerHTML = '<div class="appearance-phone-scrim"></div><div class="provider-menu" role="menu" data-import-menu></div><div class="provider-menu" role="dialog" data-colour-picker></div><div class="provider-menu" role="menu" data-own-theme-menu></div>'
  const appScrim = shell.querySelector<HTMLElement>(".appearance-phone-scrim")!
  for (const attr of ["[data-import-menu]", "[data-colour-picker]", "[data-own-theme-menu]"]) {
    const panel = shell.querySelector<HTMLElement>(attr)!
    assert.ok(layerValue(appearanceStyles, panel) > layerValue(appearanceStyles, appScrim),
      `${attr} must sit strictly above .appearance-phone-scrim`)
  }
})

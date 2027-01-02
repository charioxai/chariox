// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { readdirSync, readFileSync } from "node:fs"
import test from "node:test"
import { batteryModeStyles, setBatteryMode } from "./battery-mode.js"
import { afterLeaving, leaveMoving, stopLeaving } from "./phone-leave.js"
import { phoneKeyboardStyles } from "./phone-keyboard/keyboard-styles.js"
import { phoneModelSheetStyles } from "./phone-model-sheet.js"
import { phoneQuickStyles } from "./phone-quick-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { terminalOsStyles } from "./styles.js"

/** What the rules for this element say about one property, in the order of the stylesheet. */
function declared(styles: string, element: Element, property: string): string[] {
  const found: string[] = []
  for (const [, selector, body] of styles.replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    const value = new RegExp(`(?:^|;)\\s*${property}:\\s*([^;]+)`).exec(body!)?.[1]
    if (value === undefined || /::|@/.test(selector!)) continue
    if (element.matches(selector!.trim())) found.push(value.trim())
  }
  return found
}

/** One closed sheet: the owner calls leaveMoving and then takes the layer out, as React does. */
async function close(mode: "normal" | "saving", still = false) {
  setBatteryMode(document, mode)
  const host = document.createElement("div"), layer = document.createElement("div"), next = document.createElement("button")
  layer.innerHTML = '<div aria-modal="true" data-phone-sheet></div>'; host.append(layer, next); document.body.append(host)
  const before = window.matchMedia
  window.matchMedia = ((query: string) => ({ matches: query.includes(": reduce") === still, media: query })) as typeof window.matchMedia
  Object.assign(layer, { animate: () => ({}) })
  leaveMoving(layer); layer.remove()
  await Promise.resolve(); window.matchMedia = before; setBatteryMode(document, "normal")
  return { host, layer }
}

test("row 1394: a closed phone sheet moves out without taking a touch, and is gone at the end of its movement", async () => {
  const { host, layer } = await close("normal")
  try {
    assert.ok(host.contains(layer), "it goes back for its movement")
    assert.equal(layer.inert, true); assert.equal(layer.getAttribute("aria-hidden"), "true"); assert.equal(layer.dataset.leaving, "")
    assert.ok(host.querySelector("[aria-modal]") === null, "it is no open dialog any more")
    layer.firstElementChild!.dispatchEvent(new window.Event("animationend", { bubbles: true })); assert.ok(host.contains(layer), "the end of a part is not its end")
    layer.dispatchEvent(new window.Event("animationend")); assert.ok(!host.contains(layer))
  } finally { host.remove() }
})

test("row 1394: in the battery saving mode a closed phone sheet is just gone", async () => {
  const { host, layer } = await close("saving")
  assert.ok(!host.contains(layer)); host.remove()
})

test("row 1394: where the person wants no movement a closed surface is just gone, and what it shows is free at once", async () => {
  const { host, layer } = await close("normal", true)
  assert.ok(!host.contains(layer)); host.remove()
  const before = window.matchMedia, freed: string[] = []
  try {
    window.matchMedia = ((query: string) => ({ matches: query.includes(": reduce"), media: query })) as typeof window.matchMedia
    afterLeaving(document, () => freed.push("no movement"))
    window.matchMedia = ((query: string) => ({ matches: false, media: query })) as typeof window.matchMedia
    setBatteryMode(document, "saving"); afterLeaving(document, () => freed.push("saving")); setBatteryMode(document, "normal")
    afterLeaving(document, () => freed.push("moves"))()
  } finally { window.matchMedia = before; setBatteryMode(document, "normal") }
  assert.deepEqual(freed, ["no movement", "saving"])
})

test("row 1394: in the saving mode and without movement the keyboard is gone at once, also above a dialog beside the interface", () => {
  const dialog = document.createElement("dialog"); dialog.innerHTML = '<div class="phone-inapp-kbd" hidden></div>'; document.body.append(dialog)
  const keyboard = dialog.firstElementChild!
  try {
    setBatteryMode(document, "saving")
    assert.ok(declared(batteryModeStyles, keyboard, "transition").includes("none")); assert.equal(declared(batteryModeStyles, dialog, "--move-duration").length, 1)
    setBatteryMode(document, "normal")
    assert.deepEqual(declared(batteryModeStyles, keyboard, "transition"), []); assert.deepEqual(declared(batteryModeStyles, dialog, "--move-duration"), [])
    assert.match(phoneKeyboardStyles, /@media \(prefers-reduced-motion: reduce\) \{ \.phone-inapp-kbd, \.phone-inapp-kbd\[hidden\] \{ transition: none; \} \}/)
  } finally { setBatteryMode(document, "normal"); dialog.remove() }
})

test("row 1394: no style holds or outranks the way out of a phone surface", () => {
  const styles = terminalOsStyles.replace(/\/\*[\s\S]*?\*\//g, "")
  const gone = document.createElement("div"); gone.className = "terminal-os"
  gone.innerHTML = '<div class="shell"><div class="shell-overlay" hidden inert data-leaving><div data-phone-sheet><i></i></div></div></div>'; document.body.append(gone)
  try {
    for (const element of gone.querySelectorAll(".shell-overlay, .shell-overlay *")) assert.deepEqual(declared(styles, element, "animation-play-state"), [], "a surface on its way out is inert or hidden, and a paused one stays until the time limit")
  } finally { gone.remove() }
  assert.match(phoneShellStyles, /\.terminal-os \.shell \.shell-overlay\.phone-switcher-layer\[data-leaving\] \{[^}]*animation: phone-switcher-leaves/, "the window list has its own way out, stronger than that of the sheets")
})

test("row 1394: no style holds or outranks the way in of a phone sheet", () => {
  const source = new URL("../../src/", import.meta.url), held: string[] = []
  for (const file of readdirSync(source, { recursive: true, encoding: "utf8" })) {
    if (!/\.tsx?$/.test(file) || /\.test\./.test(file)) continue
    for (const [, selectors, body] of readFileSync(new URL(file, source), "utf8").replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/([^{}`;]+)\{([^{}]*)\}/g)) {
      const animation = /(?:^|;)\s*animation(?:-name)?:\s*([^;]+)/.exec(body!)?.[1]
      if (!animation || /^phone-sheet-(comes|leaves)\b/.test(animation)) continue
      for (const selector of selectors!.split(/,(?![^(]*\))/)) if (/\[data-phone-sheet\]|\.shell-overlay\s*>|\S\s+\.ds-modal-inner$/.test(selector.trim().replaceAll(":not([data-phone-sheet])", "")) && !selector.includes(":not([data-phone-sheet])")) held.push(`${file}: ${selector.trim()}`)
    }
  }
  assert.deepEqual(held, [], "a sheet comes in by an animation, so a rule that turns it off or puts another in its place makes the sheet just stand there")
})

test("row 1394: every phone sheet has the one shade of the design tokens, starts at the screen's edge and leaves together with its shade", () => {
  assert.match(phoneWorkSheetStyles, /\.shell-overlay\[data-has-phone-sheet="true"\]::before \{[^}]*background: var\(--sheet-shade\);[^}]*will-change: opacity;/)
  assert.doesNotMatch(phoneWorkSheetStyles, /@keyframes phone-shade-(?:comes|leaves) \{[^}]*background-color/, "phone shade animations must stay compositor-only opacity without full-screen background-color repaints (row 2476)")
  assert.match(phoneWorkSheetStyles, /@keyframes phone-sheet-comes \{ 0% \{ opacity: 0\.01; transform: none; \} 0\.1% \{ opacity: 1; transform: translate3d\(0, var\(--sheet-way, 100dvh\), 0\); \} \}/, "drawn unseen in its place first, then up from the edge")
  const curve = (name: string) => new RegExp(`animation: ${name} var\\(--move-duration\\) (cubic-bezier\\([^)]*\\))`).exec(phoneWorkSheetStyles)?.[1]
  assert.ok(curve("phone-sheet-leaves")); assert.equal(curve("phone-shade-leaves"), curve("phone-sheet-leaves"))
})

test("row 1394: every kind of phone sheet and menu moves out and lets every touch through while it does", () => {
  const page = document.createElement("div"); page.className = "terminal-os"
  const kinds = {
    "a full sheet": '<div class="shell-overlay" data-has-phone-sheet="true" data-leaving><div class="overview-sheet" role="dialog" data-phone-sheet data-moves></div></div>',
    "a sheet its owner only hides": '<div class="shell-overlay" hidden data-has-phone-sheet="true" data-leaving><div class="workflow-settings" role="dialog" data-phone-sheet data-moves></div></div>',
    "a short sheet": '<div class="shell-overlay" data-has-phone-sheet="true" data-leaving><div class="short-sheet" role="dialog" data-phone-sheet data-moves></div></div>',
    "a menu": '<div class="phone-menu-scrim" data-leaving></div><div class="provider-menu" role="menu" data-phone-sheet data-leaving data-moves></div>',
    "a panel that is no menu": '<div class="provider-menu files-panel" data-phone-sheet data-leaving data-moves></div>',
    "the account menu": '<div class="session-flyout-panel room-window-settings-menu" role="menu" data-phone-sheet data-leaving data-moves></div>',
  }
  document.body.append(page)
  try {
    for (const [kind, html] of Object.entries(kinds)) {
      page.innerHTML = `<div class="shell">${html}</div>`
      for (const part of page.querySelectorAll(".shell *")) assert.equal(declared(phoneWorkSheetStyles, part, "pointer-events").at(-1), "none", `${kind}: ${part.className} takes no touch`)
      assert.match(declared(phoneWorkSheetStyles, page.querySelector("[data-moves]")!, "animation").at(-1) ?? "", /^phone-sheet-leaves /, `${kind} moves out`)
      for (const shade of page.querySelectorAll(".shell-overlay")) assert.match(declared(phoneWorkSheetStyles, shade, "animation").at(-1) ?? "", /^phone-dialog-stays /, `${kind}: overlay stays for animationend while ::before fades`)
      for (const scrim of page.querySelectorAll(".phone-menu-scrim")) assert.match(declared(phoneWorkSheetStyles, scrim, "animation").at(-1) ?? "", /^phone-shade-leaves /, `${kind}: its scrim goes with it`)
      assert.deepEqual([...page.querySelectorAll("[hidden]")].flatMap(node => declared(terminalOsStyles, node, "display")).filter(value => value === "none"), [], `${kind} is seen on its way out`)
    }
  } finally { page.remove() }
})

test("row 1394: quick settings leave below the phone's status bar, where they were open", () => {
  const page = document.createElement("div"); page.className = "terminal-os"; page.dataset.phoneStatusBar = "true"
  page.innerHTML = '<dialog class="phone-quick" data-leaving></dialog>'; document.body.append(page)
  try {
    const margins = declared(phoneShellStyles, page.firstElementChild!, "margin-top")
    assert.deepEqual(margins, ["var(--phone-status-height)"])
    assert.match(phoneShellStyles, /dialog:is\(:modal, \[data-leaving\]\)::backdrop \{ top: var\(--phone-status-height\); \}/)
    assert.deepEqual(declared(phoneQuickStyles, page.firstElementChild!, "pointer-events"), ["none"])
  } finally { page.remove() }
})

test("row 1394: a sheet its owner only hides moves out too, and comes back whole when it is opened again on the way", async () => {
  const host = document.createElement("div"), layer = document.createElement("div"); host.append(layer); document.body.append(host)
  const before = window.matchMedia; window.matchMedia = ((query: string) => ({ matches: !query.includes(": reduce"), media: query })) as typeof window.matchMedia
  Object.assign(layer, { animate: () => ({}) }); let dressed = 0
  const hide = async () => { leaveMoving(layer, { dress: () => { dressed += 1; return () => { dressed -= 1 } } }); layer.hidden = true; await Promise.resolve() }
  const clean = () => { assert.ok(host.contains(layer)); assert.equal(layer.inert, false); assert.equal(layer.hasAttribute("aria-hidden"), false); assert.equal(layer.dataset.leaving, undefined); assert.equal(dressed, 0) }
  try {
    await hide(); assert.equal(layer.dataset.leaving, ""); assert.equal(layer.inert, true); assert.equal(dressed, 1)
    layer.dispatchEvent(new window.Event("animationend")); clean()
    await hide(); layer.hidden = false; stopLeaving(layer); clean()
    leaveMoving(layer); await Promise.resolve(); clean()
  } finally { window.matchMedia = before; host.remove() }
})

test("row 1394: the line of a rounded phone sheet has the same width on every side, or each of its pictures needs extra drawing passes", () => {
  const page = document.createElement("div"); page.className = "terminal-os"
  page.innerHTML = '<div class="shell"><div class="shell-overlay"><div class="overview-sheet" data-phone-sheet></div><div class="short-sheet" data-phone-sheet></div></div><div class="provider-menu" role="menu" data-phone-sheet></div><div class="session-flyout-panel" data-phone-sheet></div></div>'
  document.body.append(page)
  try {
    for (const sheet of page.querySelectorAll("[data-phone-sheet]")) {
      assert.deepEqual(declared(phoneWorkSheetStyles, sheet, "border"), ["var(--rule)"], sheet.className)
      for (const side of ["border-top", "border-bottom", "border-inline", "border-left", "border-right", "border-width"]) assert.deepEqual(declared(phoneWorkSheetStyles, sheet, side), [], `${sheet.className} ${side}`)
      assert.deepEqual(declared(phoneWorkSheetStyles, sheet, "border-bottom-color"), ["transparent !important"])
      assert.deepEqual(declared(phoneWorkSheetStyles, sheet, "width"), ["calc(100% + var(--px) * 2) !important"], "the side lines stand outside the screen")
    }
  } finally { page.remove() }
})

test("row 1394: every style file that places a rounded phone sheet itself keeps its side lines outside the screen", () => {
  const source = new URL("../../src/", import.meta.url), placed: string[] = []
  for (const file of readdirSync(source, { recursive: true, encoding: "utf8" })) {
    if (!/\.tsx?$/.test(file) || /\.test\./.test(file)) continue
    for (const [, selector, body] of readFileSync(new URL(file, source), "utf8").replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/([^{}`;]+)\{([^{}]*)\}/g)) {
      // The rule of a surface inside a sheet, of a pseudo-element or of the square dialog places no rounded sheet.
      if (!/\[data-phone-sheet\]\)?$/.test(selector!.trim()) || /dialog\.ds-modal/.test(selector!)) continue
      const rule = `${file}: ${selector!.trim()}`
      for (const [, property, value] of body!.matchAll(/(?:^|;)\s*([a-z-]+)\s*:\s*([^;]+)/g)) {
        if (property === "inset") { placed.push(file); assert.equal(value!.replace(/var\([^()]*\)/g, "v").replace(/calc\([^()]*\)/g, side => side === "calc(v * -1)" ? "outside" : "v").split(/\s+/)[1], "outside", rule) }
        if (property === "width") assert.equal(value!.trim(), "calc(100% + var(--px) * 2) !important", rule)
        if (/^(left|right|inset-inline.*|margin-(left|right|inline.*)|border-(top|right|bottom|left|inline|block|width)(-width)?)$/.test(property!)) assert.fail(`${rule} sets ${property}`)
        if (property === "border") assert.equal(value!.trim(), "var(--rule)", rule)
      }
    }
  }
  assert.deepEqual(placed.sort(), ["terminal-os/notification-center/notification-center-styles.ts", "terminal-os/phone-work-sheet-styles.ts", "terminal-os/programs/app-view-styles.ts", "terminal-os/programs/files/files-styles.ts", "terminal-os/uninstall-app-confirm-styles.ts"])
})

test("row 1394: the Start panel, the model sheet and the screenshot editor's dialog move out with their shade, take no touch and have a line of one width", () => {
  const page = document.createElement("div"); page.className = "terminal-os"
  page.innerHTML = '<div class="shell variant-a"><div class="agents-panel-host"><div class="phone-agents-backdrop" data-leaving data-shade></div><aside class="agents-panel" data-phone-start-panel="true" data-leaving data-moves></aside></div>'
    + '<div class="phone-model-sheet-scrim" data-leaving><div class="phone-model-sheet-backdrop" data-shade></div><div class="phone-model-sheet" data-moves></div></div></div>'
    + '<dialog class="ds-modal screenshot-editor" data-has-phone-sheet="true" data-leaving><div class="ds-modal-inner" data-phone-sheet data-moves></div></dialog>'
  document.body.append(page)
  const styles = phoneShellStyles + phoneWorkSheetStyles + phoneModelSheetStyles, last = (node: Element, property: string) => declared(styles, node, property).at(-1) ?? ""
  const curve = (animation: string) => /cubic-bezier\([^)]*\)/.exec(animation)?.[0]
  try {
    for (const surface of page.querySelectorAll("[data-moves]")) {
      assert.match(last(surface, "animation"), /^phone-(start|model-sheet|sheet)-leaves /, surface.className)
      assert.equal(last(surface.closest("[data-leaving]")!, "pointer-events"), "none", surface.className)
    }
    const [start, model] = page.querySelectorAll("[data-moves]"), [startShade, modelShade] = page.querySelectorAll("[data-shade]")
    for (const [surface, shade] of [[start!, startShade!], [model!, modelShade!]] as const) {
      assert.match(last(shade, "animation"), /-shade-leaves /); assert.equal(curve(last(shade, "animation")), curve(last(surface, "animation")))
      assert.equal(last(shade, "background"), "var(--sheet-shade)")
      assert.deepEqual([last(surface, "border"), last(surface, "border-top"), last(surface, "border-bottom-color")], ["var(--rule)", "", "transparent !important"])
    }
    const dialog = page.querySelector("dialog")!
    assert.equal(last(dialog, "display"), "grid", "a closed dialog is seen on its way out"); assert.match(last(dialog, "animation"), /^phone-dialog-stays /)
    assert.match(phoneWorkSheetStyles, /dialog\.ds-modal\[data-leaving\]::backdrop \{ animation: phone-dialog-shade-leaves/)
  } finally { page.remove() }
})

test("row 2590: phone window switcher preview preserves normal start alignment instead of inheriting center alignment", () => {
  const page = document.createElement("div"); page.className = "terminal-os"
  page.innerHTML = '<div class="phone-switcher"><div class="phone-switcher-surface"><div class="phone-cards"><article class="phone-card"><div class="phone-card-screen"><div class="phone-card-preview"><div data-preview-window="w1"><p>About</p></div></div></div></article></div><p class="phone-switcher-empty">No open windows</p></div></div>'
  document.body.append(page)
  try {
    const switcher = page.querySelector(".phone-switcher")!
    const preview = page.querySelector(".phone-card-preview")!
    const empty = page.querySelector(".phone-switcher-empty")!
    assert.deepEqual(declared(phoneShellStyles, switcher, "text-align"), [], ".phone-switcher must not impose text-align: center on previewed windows")
    assert.equal(declared(phoneShellStyles, preview, "text-align").at(-1), "start", ".phone-card-preview must establish normal start text alignment")
    assert.equal(declared(phoneShellStyles, empty, "text-align").at(-1), "center", ".phone-switcher-empty keeps centered empty-state text")
  } finally { page.remove() }
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { runInNewContext } from "node:vm"

import type { ResolvedPersonDoc } from "@chariox/terminal-domain"

import { builtInLook, lookKit, lookResetStorageName, lookStorageKey, lookStorageName } from "./person-look.js"
import { lookOfDocument } from "./person-look-document.js"
import { resetLookEvent, skinFirstColour, skinFirstPaintScript } from "./skin-first-paint.js"
import { themeColour, themes } from "./themes.js"

type KeyInit = { key: string; altKey?: boolean; shiftKey?: boolean; metaKey?: boolean; ctrlKey?: boolean }

/** Runs the boot script on a page whose storage holds `saved` (or refuses), on a Mac or a PC, in light or dark mode. */
const boot = (saved: Record<string, string> | "denied", options: { readonly mac?: boolean; readonly dark?: boolean } = {}) => {
  const properties = new Map<string, string>()
  const stored = new Map(saved === "denied" ? [] : Object.entries(saved))
  const dataset: Record<string, string> = {}
  const listeners: { readonly listener: (event: unknown) => void; readonly capture: unknown }[] = []
  const sent: { readonly type: string; readonly detail: unknown }[] = []
  const storage = {
    getItem: (name: string) => { if (saved === "denied") throw new Error("denied"); return stored.get(name) ?? null },
    setItem: (name: string, value: string) => { if (saved === "denied") throw new Error("denied"); stored.set(name, value) },
  }
  runInNewContext(skinFirstPaintScript(), {
    localStorage: storage,
    document: { documentElement: { style: { setProperty: (name: string, value: string) => properties.set(name, value) }, dataset } },
    navigator: { platform: options.mac === false ? "Linux x86_64" : "MacIntel", userAgent: "" },
    matchMedia: (query: string) => ({ matches: query.includes("dark") && options.dark === true }),
    addEventListener: (type: string, listener: (event: unknown) => void, capture: unknown) => { if (type === "keydown") listeners.push({ listener, capture }) },
    dispatchEvent: (event: { type: string; detail: unknown }) => { sent.push({ type: event.type, detail: event.detail }) },
    CustomEvent: class { constructor(readonly type: string, init: { detail: unknown }) { Object.assign(this, { detail: init.detail }) } },
  })
  const press = (init: KeyInit) => {
    const event = { altKey: false, shiftKey: false, metaKey: false, ctrlKey: false, ...init, prevented: false, stopped: false, preventDefault() { this.prevented = true }, stopImmediatePropagation() { this.stopped = true } }
    for (const { listener } of listeners) listener(event)
    return event
  }
  return { properties: () => Object.fromEntries(properties), dataset, stored, sent, press, capture: listeners.map(entry => entry.capture) }
}
const skinOf = (id: string) => ({ "--skin-page": themeColour(id, "desktop"), "--skin-scheme": themeColour(id, "desktop") && themes.find(theme => theme.id === id)!.base, "--skin-ink": themeColour(id, "ink"), "--skin-muted": themeColour(id, "muted"), "--skin-line": themeColour(id, "line") })

test("B2 the boot paint wears the look copy: a built-in theme's skin and scheme, before anything is requested", () => {
  for (const theme of themes) {
    const page = boot({ [lookStorageName]: lookStorageKey.serialize(builtInLook(theme.id)) })
    assert.deepEqual(page.properties(), skinOf(theme.id), theme.id)
    assert.equal(page.dataset.theme, theme.base)
  }
})

test("B2 the boot paint wears a theme of the person's own and its overrides, resolved", () => {
  const document: ResolvedPersonDoc = {
    themes: { mine: { name: "Mine", base: "dark", tokens: { global: { desktop: "#010203", ink: "#fefefe", muted: "url(https://evil.example/x)" }, services: {} }, assets: { fonts: {}, cursors: {}, tiles: {} } } },
    appearance: { active: "mine", overrides: { mine: { line: "#123456" } } },
    layout: { desktop: { dock: { apps: {} } }, phone: { dock: { apps: {} } } },
  }
  const look = lookOfDocument(document, lookKit)
  assert.ok(!JSON.stringify(look).includes("url("), "a value that is not of its token's type is never painted")
  const page = boot({ [lookStorageName]: lookStorageKey.serialize(look) })
  assert.deepEqual(page.properties(), { "--skin-page": "#010203", "--skin-scheme": "dark", "--skin-ink": "#fefefe", "--skin-muted": "#685f58", "--skin-line": "#123456" })
  assert.equal(page.dataset.theme, "dark")
})

test("B2 no copy, a damaged one or unreadable storage paints as Original and leaves the page's scheme alone", () => {
  for (const saved of [{}, { [lookStorageName]: "{not json" }, { [lookStorageName]: JSON.stringify({ theme: "tokyo-nights" }) }, "denied"] as readonly (Record<string, string> | "denied")[]) {
    const page = boot(saved)
    assert.deepEqual(page.properties(), skinOf("original"), JSON.stringify(saved))
    assert.equal(skinOf("original")["--skin-page"], skinFirstColour("original"))
    assert.equal(page.dataset.theme, undefined)
  }
})

for (const { platform, mac, keys, other } of [
  { platform: "Mac", mac: true, keys: { key: "Backspace", altKey: true, shiftKey: true, metaKey: true }, other: { key: "Backspace", altKey: true, shiftKey: true } },
  { platform: "Windows and Linux", mac: false, keys: { key: "Backspace", altKey: true, shiftKey: true }, other: { key: "Backspace", altKey: true, shiftKey: true, metaKey: true } },
]) test(`B2 Reset look on ${platform}: the boot script's capture listener paints the device's default at once and leaves the reset for the shell`, () => {
  for (const dark of [false, true]) {
    const broken = lookStorageKey.serialize({ ...builtInLook("nord"), theme: "broken", skin: ["#000000", "#000000", "#000000", "#000000"] })
    const page = boot({ [lookStorageName]: broken }, { mac, dark })
    assert.deepEqual(page.capture, [true], "a capture-phase listener, so nothing on the page sees the key first")
    const ignored = page.press(other)
    assert.equal(ignored.prevented, false, "the other OS's chord is not Reset look here")
    assert.equal(page.stored.get(lookResetStorageName), undefined)
    const event = page.press(keys)
    assert.ok(event.prevented && event.stopped, "the key goes no further")
    const id = dark ? "catppuccin-mocha" : "original"
    assert.deepEqual(page.properties(), skinOf(id))
    assert.equal(page.dataset.theme, dark ? "dark" : "light")
    assert.deepEqual(lookStorageKey.parse(page.stored.get(lookStorageName)!), builtInLook(id), "the next first paint is the default too")
    assert.equal(page.stored.get(lookResetStorageName), id, "the person-doc client writes the entries")
    assert.deepEqual(page.sent, [{ type: resetLookEvent, detail: id }])
  }
})

test("B2 Reset look still paints the default when storage is refused", () => {
  const page = boot("denied", { mac: false, dark: true })
  page.press({ key: "Backspace", altKey: true, shiftKey: true })
  assert.deepEqual(page.properties(), skinOf("catppuccin-mocha"))
  assert.deepEqual(page.sent, [{ type: resetLookEvent, detail: "catppuccin-mocha" }])
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The shell a browser gets without a local kernel session: the machines it paired, and the pairing itself. The page starts through the
// real `mount`; only the relay links are the test's.
import "@chariox/ui-shell/terminal-os/test-dom"
import { captureUiErrors } from "@chariox/ui-shell/terminal-os/test-ui-errors"
import { FakeKernel } from "@chariox/ui-shell/terminal-os/shell-test-support"
import { createSelfHostedControlPlane, type StoredKernel } from "@chariox/control-plane-none"
import type { KernelId, KernelLink, KernelLinkStatus } from "@chariox/terminal-domain"
import { browserClientStorage } from "@chariox/ui-web-platform/browser-client-storage"
import type { browserKernelLinks } from "@chariox/ui-web-platform/browser-kernel-links"
import { fakeIndexedDb } from "@chariox/ui-web-platform/fake-indexeddb.testing"
import { indexedDbResourcePersistence, personDocDatabase } from "@chariox/ui-web-platform/indexeddb-resource-persistence"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { mount } from "./mount.js"

const relay_url = "wss://relay.example"
const linkText = (relay_token: string) => `chariox-terminal-pair-v1.${Buffer.from(JSON.stringify({ relay_url, relay_token, target_daemon_id: "kernel-1", terminal_id: "terminal-1" })).toString("base64url")}`
const pairingLink = linkText("fixture")
const joined = { TerminalPairingLinkJoined: { pairing: { public_key_thumbprint: "fixture", target_daemon_id: "kernel-1", relay_url } } }
const sessions = { SessionsListed: { sessions: [{ id: "room-1", alias: "Paired Room" }] } }

/** A kernel that is ready at once and answers every request with `answer`. */
function answeringKernel(answer: (request: object) => Promise<unknown>): KernelLink {
  const status: KernelLinkStatus = { state: "ready", protocol: null }
  return {
    kernelId: "kernel-1" as KernelId, status: () => status, onStatus: () => () => {}, onEvent: () => () => {},
    watchRoomList: async () => {}, watchResources: async () => [], watchSession: async () => {}, unwatchSession: async () => {}, close: async () => {},
    async send<T>(request: object) { return await answer(request) as T },
  }
}

const noCarriers: readonly [] = []

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })

/** A window loads its code when it opens, which takes as long as this computer is busy: goes on as soon as `selector` matches. */
async function appears(doc: Document, selector: string): Promise<HTMLElement> {
  for (const end = Date.now() + 45_000; Date.now() < end;) {
    const found = doc.querySelector<HTMLElement>(selector)
    if (found) return found
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)) })
  }
  return assert.fail(`nothing matches ${selector}`)
}

async function openPage(t: TestContext, kernel: KernelLink, { paired = false, desktopHost, local = false, indexedDB, url = "http://127.0.0.1:44123/terminal" }: { readonly paired?: boolean; readonly desktopHost?: object; readonly local?: boolean; readonly indexedDB?: IDBFactory; readonly url?: string } = {}) {
  const dom = new JSDOM('<!doctype html><html><body><div id="app"></div></body></html>', { pretendToBeVisual: true, url })
  const page = { window: dom.window, document: dom.window.document, HTMLElement: dom.window.HTMLElement, Node: dom.window.Node, MutationObserver: dom.window.MutationObserver, HTMLDialogElement: dom.window.HTMLDialogElement, IS_REACT_ACT_ENVIRONMENT: true, __charioxDesktopHost: desktopHost, indexedDB }
  const before = Object.fromEntries(Object.keys(page).map(name => [name, Object.getOwnPropertyDescriptor(globalThis, name)]))
  Object.assign(globalThis, page)
  Object.assign(dom.window, {
    matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
    IntersectionObserver: class { observe() {} unobserve() {} disconnect() {} },
  })
  dom.window.HTMLElement.prototype.scrollIntoView = () => {}
  dom.window.HTMLDialogElement.prototype.showModal = function () { this.open = true }
  dom.window.HTMLDialogElement.prototype.close = function () { this.open = false }
  // What the browser keeps is the only thing the page and the test share, as after a reload.
  const stored = () => createSelfHostedControlPlane(browserClientStorage())
  if (paired) { const plane = stored(); plane.addKernel(pairingLink); plane.markPaired("kernel-1") }
  const opened: string[] = []
  const openLinks = (() => ({
    // The client never connects: a browser drawn from it stays at its first state.
    open: (kernelId: string) => { opened.push(kernelId); return Object.assign(kernel, { client: new Promise(() => {}) }) },
    publicKeyThumbprint: async () => "fixture",
    display: {},
    linkCarriers: { snapshot: () => noCarriers, subscribe: () => () => {}, setMode: async () => {} },
  })) as unknown as typeof browserKernelLinks
  const session = local ? {
    principal: "local-ui:kernel-1", accountOrigin: undefined, localKernelId: "kernel-1" as KernelId, openKernelLink: () => kernel, display: {},
    identity: { ensureSession: async () => {}, principal: async () => "local-ui:kernel-1", lastPrincipal: () => "local-ui:kernel-1", generation: () => 1, userId: () => null },
    directory: { list: async () => [{ kernelId: "kernel-1" as KernelId, displayName: "This device", issuer: "kernel", presence: "online" }], onChanged: () => () => {} },
    linkCarriers: { snapshot: () => noCarriers, subscribe: () => () => {}, setMode: async () => {} },
  } as unknown as Parameters<typeof mount>[1] : null
  let stop = () => {}
  await act(async () => { stop = await mount(dom.window.document, session, openLinks) })
  t.after(async () => {
    await act(async () => { stop() })
    for (const [name, descriptor] of Object.entries(before)) {
      if (descriptor) Object.defineProperty(globalThis, name, descriptor)
      else delete (globalThis as Record<string, unknown>)[name]
    }
    dom.window.close()
  })
  const doc = dom.window.document
  const click = async (selector: string) => {
    const target = await appears(doc, selector)
    await act(async () => { target.click() })
  }
  const type = async (selector: string, value: string) => {
    const field = doc.querySelector<HTMLTextAreaElement | HTMLInputElement>(selector)
    assert.ok(field, `nothing matches ${selector}`)
    const prototype = field instanceof dom.window.HTMLTextAreaElement ? dom.window.HTMLTextAreaElement.prototype : dom.window.HTMLInputElement.prototype
    await act(async () => { Object.getOwnPropertyDescriptor(prototype, "value")!.set!.call(field, value); field.dispatchEvent(new dom.window.Event("input", { bubbles: true })) })
  }
  const submit = () => act(async () => { doc.querySelector<HTMLFormElement>("form.settings-add-kernel")!.requestSubmit() })
  const addButton = () => doc.querySelector<HTMLButtonElement>("form.settings-add-kernel button[type='submit']")!
  return { doc, opened, appears: (selector: string) => appears(doc, selector), click, type, submit, addButton, kernels: () => stored().kernels(), openPairing: () => click("[data-action='add-this-machine']") }
}

test("WT-03: the first page offers one Add this machine entry, which opens pairing", async t => {
  const page = await openPage(t, answeringKernel(async () => sessions))
  await page.appears("[data-action='add-this-machine']")
  assert.deepEqual([...page.doc.querySelectorAll(".window-title")].map(title => title.textContent), ["Settings"])
  assert.equal(page.doc.querySelector("[data-settings-section='machines']")?.getAttribute("aria-current"), "true")
  assert.deepEqual([...page.doc.querySelectorAll("[data-action='add-this-machine']")].map(entry => entry.textContent), ["Add this machine"])
  assert.equal(page.doc.querySelector("#pairing-link") === null, true)
  await page.openPairing()
  const dialog = page.doc.querySelector("[role='dialog'][aria-label='Add this machine']")
  assert.ok(dialog)
  assert.ok(dialog.querySelector("#pairing-link"))
  assert.ok(dialog.querySelector("#relay-client-token"))
  await act(async () => { dialog.dispatchEvent(new page.doc.defaultView!.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })) })
  assert.equal(page.doc.querySelector("[role='dialog'][aria-label='Add this machine']") === null, true)
})

test("WT-03: a machine added in Settings is paired, kept, and then listed as the Navigator sees it", async t => {
  const page = await openPage(t, answeringKernel(async request => "JoinTerminalPairingLink" in request ? joined : sessions))
  await page.openPairing()
  await page.type("#pairing-link", pairingLink)
  await page.submit()
  await page.appears("[data-settings-kernel='kernel-1']:not([data-pairing])")
  assert.equal(page.kernels()[0]?.admission.state, "paired")
  const row = page.doc.querySelector("[data-settings-kernel='kernel-1']")
  assert.match(row?.textContent ?? "", /kernel-1/)
  assert.equal(row?.getAttribute("data-pairing"), null)
})

test("WT-03: a refused pairing link shows no reason beside the machine, is logged, and the machine can be removed", async t => {
  const logged = captureUiErrors(t)
  const page = await openPage(t, answeringKernel(async request => { if ("JoinTerminalPairingLink" in request) throw new Error("pairing link already used"); return sessions }))
  await page.openPairing()
  await page.type("#pairing-link", pairingLink)
  await page.submit()
  await page.appears("[data-settings-kernel='kernel-1'][data-pairing='refused']")
  const row = page.doc.querySelector("[data-settings-kernel='kernel-1']")
  assert.equal(row?.getAttribute("data-pairing"), "refused")
  assert.doesNotMatch(row?.textContent ?? "", /pairing link already used/)
  assert.match(logged.text(), /pairing link already used/)
  await page.click("[data-action='remove-kernel']")
  assert.equal(page.doc.querySelector("[data-settings-kernel]") === null, true)
  assert.deepEqual(page.kernels(), [])
})

test("WT-03: Add machine stays disabled until the pasted text is a pairing link, so a refusal never needs a message", async t => {
  const page = await openPage(t, answeringKernel(async () => sessions))
  await page.openPairing()
  assert.equal(page.addButton().disabled, true, "nothing pasted")
  await page.type("#pairing-link", "https://example.com")
  assert.equal(page.addButton().disabled, true, "not a pairing link")
  await page.submit()
  assert.deepEqual(page.kernels(), [])
  assert.equal(page.doc.querySelector("form.settings-add-kernel [role='alert']") === null, true)
  await page.type("#pairing-link", pairingLink.slice(0, -4))
  assert.equal(page.addButton().disabled, true, "a damaged link")
  await page.type("#pairing-link", pairingLink)
  assert.equal(page.addButton().disabled, false, "a pairing link")
})

test("WT-03: a scoped relay's link waits for its client token before the machine can be added", async t => {
  const page = await openPage(t, answeringKernel(async () => sessions))
  await page.openPairing()
  await page.type("#pairing-link", linkText("operator-client-token-required"))
  assert.equal(page.addButton().disabled, true, "no client token yet")
  await page.type("#relay-client-token", "client-token")
  assert.equal(page.addButton().disabled, false)
})

test("WT-03: a machine paired earlier opens the shell without the Settings first page", async t => {
  const page = await openPage(t, answeringKernel(async () => sessions), { paired: true })
  await settle()
  assert.equal(page.doc.querySelector("[data-settings-window]") === null, true)
  assert.ok(page.opened.includes("kernel-1"))
})

for (const owner of [true, false]) test(`row 1508: a paired machine's Room ${owner ? "offers its owner" : "does not offer a guest"} the Terminal, without a local session`, async t => {
  const kernel = new FakeKernel("kernel-1" as KernelId)
  kernel.viewerOwnsRoom = owner
  const page = await openPage(t, kernel, { paired: true })
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 572 }) })
  await settle()
  await page.click("[data-desktop-tile-key='room:kernel-1:room-1'] .desktop-tile-open")
  // Whose Room it is comes with the Room's own answer, as its turns do; before it, no menu offers the Terminal to anyone.
  await page.appears("[data-room-pane='agent-1'] [data-turn-id]")
  await page.click("[data-action='open-room-view']")
  const items = [...page.doc.querySelectorAll(".room-view-open-menu [role='menuitem']")].map(item => item.textContent)
  assert.ok(items.length > 0, "the Open menu is drawn")
  assert.equal(items.includes("Terminal"), owner, `the Open menu offers ${items.join(", ")}`)
})

test("row 1372: the Browser App shows the paired machine's own browser, not a placeholder", async t => {
  const kernel = new FakeKernel("kernel-1" as KernelId)
  const page = await openPage(t, kernel, { paired: true })
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 572 }) })
  await settle()
  await page.click("[data-dock-item='browser']")
  await page.appears("[data-browser-window]")
  const browser = page.doc.querySelector("[data-browser-window]")
  assert.ok(browser, "the Browser window is open")
  assert.equal(browser.getAttribute("data-browser-kernel"), "kernel-1")
  assert.equal(browser.getAttribute("data-browser-owner"), "person")
})

test("the desktop app's own machine opens the shell at once, with its browser, and needs no pairing", async t => {
  const kernel = new FakeKernel("kernel-1" as KernelId)
  const localKernel: Omit<StoredKernel, "admission"> = { kernelId: "kernel-1", displayName: "This computer", relayUrl: "ws://127.0.0.1:44123", relayToken: "fixture", terminalId: "terminal-1" }
  const page = await openPage(t, kernel, { desktopHost: { kind: "chariox-desktop", controlPlane: "local", localKernel } })
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 572 }) })
  await settle()
  assert.equal(page.doc.querySelector("[data-settings-window]") === null, true)
  assert.equal(kernel.requests.some(request => typeof request === "object" && "JoinTerminalPairingLink" in request), false)
  assert.equal(page.kernels()[0]?.admission.state, "paired")
  await page.click("[data-dock-item='browser']")
  await page.appears("[data-browser-window]")
  assert.equal(page.doc.querySelector("[data-browser-window]")?.getAttribute("data-browser-kernel"), "kernel-1")
})

for (const local of [true, false]) test(`row 1570: ${local ? "the device's own page" : "the page of paired machines"} deletes what an earlier owner left in the browser and keeps its own`, async t => {
  const own = local ? "local-ui:kernel-1" : "self-hosted"
  const browser = fakeIndexedDb()
  const record = (principal: string) => ({ principal, kernel: null, resource: "row-1570", params: "", data: [], revision: null, fetchedAt: 1, confirmedAt: 1, schema: 1 })
  await indexedDbResourcePersistence(browser.factory, () => null).write([own, "local-ui:kernel-0"].map(principal => ({ kind: "put" as const, record: record(principal) })))
  const people = personDocDatabase(browser.factory)
  const saved = (await people.open()).transaction([people.store], "readwrite").objectStore(people.store).put({ principal: "local-ui:kernel-0" })
  await new Promise(resolve => { saved.onsuccess = resolve })
  const owners = (store?: string) => [...new Set([...browser.rows(store).values()].map(row => row.principal))]
  assert.deepEqual([owners(), owners(people.store)], [[own, "local-ui:kernel-0"], ["local-ui:kernel-0"]])
  await openPage(t, answeringKernel(async () => sessions), { local, paired: !local, indexedDB: browser.factory })
  await settle()
  assert.deepEqual(owners(), [own], "only the records of this page's owner are left")
  assert.equal(owners(people.store).includes("local-ui:kernel-0"), false, "the earlier owner's settings are gone too")
  assert.ok([...browser.rows().values()].some(row => row.resource === "row-1570"), "this page's own record is kept")
})

test("row 1807: local page without a Cloud address explains plainly that sign-in is not set up on this machine", async t => {
  const kernel = new FakeKernel("kernel-1" as KernelId)
  const page = await openPage(t, kernel, { local: true })
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 572 }) })
  await settle()
  await page.click("[data-dock-item='settings']")
  await settle()
  await page.click("[data-settings-section='machines']")
  await settle()
  const section = page.doc.querySelector<HTMLElement>("[data-cloud-account='unconfigured']")
  assert.ok(section, "Settings > Machines shows the unconfigured Account section when no Cloud address is set")
  assert.match(section.textContent ?? "", /Signing in is not set up on this machine/i)
  assert.doesNotMatch(section.textContent ?? "", /CHARIOX_CLOUD_API_URL|kernel\.env|staging/i)
  assert.equal(section.querySelector("[data-action='open-cloud-account']"), null, "no unhelpful Cloud link when sign-in is not set up on this machine")
})

test("row 1807: non-local Connect an account link routes through ShellLink in kiosk mode", async t => {
  const page = await openPage(t, answeringKernel(async () => sessions), { url: "http://127.0.0.1:44123/terminal?kiosk=1" })
  await settle()
  const link = page.doc.querySelector<HTMLElement>("[data-action='open-cloud-account']")
  assert.ok(link, "Connect an account entry is rendered in Settings > Machines")
  assert.equal(link.getAttribute("href"), null, "kiosk ShellLink omits DOM href instead of rendering a bare <a>")
  assert.equal(link.getAttribute("role"), "link", "kiosk ShellLink keeps accessible role=link")
})

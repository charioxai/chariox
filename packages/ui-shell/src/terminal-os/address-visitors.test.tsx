// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1997: the owner lets the agents of an address's visitors use single things. Everything is off at the start.
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import type { AgentRef, Navigator, PublicAddress, RoomBanner, VisitorPermissions } from "@chariox/terminal-domain"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { RoomWork } from "./room-work.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const agent = { kernelId: "k", sessionId: "s1", agentId: "a1" } as AgentRef
const off: VisitorPermissions = { change_files: false, apps: false, browser: false }
const address = (visitorAccess?: VisitorPermissions): RoomBanner => ({ id: "trigger:t1", triggerId: "t1", triggerEnabled: true, label: "HTTP", text: "GET and POST /", counts: "0 fired", ...(visitorAccess ? { visitorAccess } : {}) })
const withPublicAddress = (publicAddress: PublicAddress): RoomBanner => ({ ...address(off), publicAddress })
const query = <T extends HTMLElement>(selector: string) => document.querySelector<T>(selector)
const states = () => Object.fromEntries([...document.querySelectorAll<HTMLElement>("[data-visitor-permission]")].map(row => [row.dataset.visitorPermission!, row.getAttribute("aria-checked")]))
const press = (selector: string) => act(async () => query(selector)!.click())
const sentence = () => query("[data-visitor-access]")?.textContent

async function pane(t: TestContext, options: { readonly phone?: boolean; readonly readOnly?: boolean; readonly refused?: string | null; readonly protocol?: number; readonly change?: (request: { visitor_access: Record<string, boolean> }) => Promise<Record<string, unknown>> } = {}) {
  const matchMedia = window.matchMedia
  window.matchMedia = ((media: string) => ({ matches: options.phone === true && media.includes("max-width: 700px"), media, onchange: null, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}, dispatchEvent: () => false })) as typeof window.matchMedia
  t.mock.method(console, "error", () => {})
  const host = document.createElement("div"); host.className = "shell"
  document.body.append(host)
  const root = createRoot(host), changes: Array<Record<string, boolean>> = []
  t.after(async () => { await act(async () => root.unmount()); host.remove(); window.matchMedia = matchMedia })
  const queueChanges = { get: () => [], subscribe: () => () => {} }
  const navigator = {
    prompts: { queueChanges },
    kernels: { get: () => ({ byId: { k: { name: "studio", connectivity: { state: "connected", protocol: options.protocol ?? 1096 } } } }) },
    requestKernel: async (_kernel: string, request: Record<string, any>) => {
      if (request.ReadAgentVisitorAccess) return { AgentVisitorAccessRead: { refused: options.refused ?? null } }
      const { visitor_access } = request.UpdateAgentTrigger
      changes.push(visitor_access)
      return options.change ? options.change(request.UpdateAgentTrigger) : { AgentTriggerUpdated: { trigger: { source: { visitor_access: { ...off, ...visitor_access } } } } }
    },
  } as unknown as Navigator
  const show = (banner: RoomBanner, readOnly = options.readOnly === true) => act(async () => root.render(<RoomWork navigator={navigator} agent={agent} name="desk" banners={[banner]} readOnly={readOnly} />))
  return { show, changes }
}

test("the address opens with everything off, and one press turns on one thing at once", async t => {
  const { show, changes } = await pane(t)
  await show(address(off))
  assert.deepEqual(states(), {}, "nothing is open before the owner asks")
  await press("[data-action=address-visitors]")
  assert.deepEqual(states(), { change_files: "false", apps: "false", browser: "false" }, "only what this machine offers, all off")
  for (const row of document.querySelectorAll("[data-visitor-permission]")) assert.ok(document.getElementById(row.getAttribute("aria-describedby")!)?.textContent?.endsWith("."), "each says what it means in a sentence")
  await press("[data-visitor-permission=apps]")
  assert.deepEqual(states(), { change_files: "false", apps: "true", browser: "false" })
  assert.deepEqual(changes, [{ apps: true }], "only the pressed one is sent")
  await show(address({ ...off, apps: true }))
  await show(address(off))
  assert.equal(states().apps, "false", "once the machine has it, the machine's word counts, also when somebody else turns it off")
})

test("a second switch pressed before the machine answered the first keeps both", async t => {
  const answers: Array<() => void> = []
  const { show, changes } = await pane(t, { change: request => new Promise(done => answers.push(() => done({ AgentTriggerUpdated: { trigger: { source: { visitor_access: { ...off, ...request.visitor_access } } } } }))) })
  await show(address(off))
  await press("[data-action=address-visitors]")
  await press("[data-visitor-permission=apps]")
  await press("[data-visitor-permission=browser]")
  assert.deepEqual(states(), { change_files: "false", apps: "true", browser: "true" })
  assert.deepEqual(changes, [{ apps: true }, { browser: true }])
  await show(address({ ...off, apps: true }))
  assert.deepEqual(states(), { change_files: "false", apps: "true", browser: "true" })
  await act(async () => answers.forEach(answer => answer()))
})

test("a switch goes back when the machine refuses, or answers without having done it", async t => {
  for (const change of [async () => { throw Error("offline") }, async () => ({ AgentTriggerUpdated: { trigger: { source: { visitor_access: off } } } }), async () => ({ AgentTriggerUpdated: { trigger: {} } })]) await t.test(change.toString(), async inner => {
    const { show } = await pane(inner, { change })
    await show(address(off))
    await press("[data-action=address-visitors]")
    await press("[data-visitor-permission=browser]")
    assert.equal(states().browser, "false")
  })
})

test("the sentence above the switches is true with everything off and on, and pressing one does not change it", async t => {
  const { show } = await pane(t)
  await show(address(off))
  await press("[data-action=address-visitors]")
  const before = sentence()
  assert.equal(before, "Each person who uses this address gets their own agent. These agents can read this folder, and anything more only if you turn it on here. Programs that call this address share one agent.")
  await press("[data-visitor-permission=change_files]")
  assert.equal(states().change_files, "true")
  assert.equal(sentence(), before, "nothing moves under the pointer")
})

test("where no people are answered there is nothing to switch, only the reason", async t => {
  const { show } = await pane(t, { refused: "this agent works on another computer" })
  await show(address(off))
  await press("[data-action=address-visitors]")
  assert.equal(sentence(), "Only programs can use this address: this agent works on another computer.")
  assert.deepEqual(states(), {})
})

test("a machine without this choice, and somebody who only reads, get no Visitors button", async t => {
  const own = await pane(t)
  await own.show(address())
  assert.equal(query("[data-action=address-visitors]"), null)
  assert.ok(query("[data-action=toggle-trigger]"), "the rest of the row stays")
  const reading = await pane(t, { readOnly: true })
  await reading.show(address(off))
  assert.equal(document.querySelectorAll("[data-action=address-visitors]").length, 0)
})

test("a menu whose button went away stays closed when the button comes back", async t => {
  const { show } = await pane(t)
  await show(address(off))
  await press("[data-action=address-visitors]")
  assert.ok(sentence())
  await show(address(off), true)
  assert.equal(sentence(), undefined)
  await show(address(off), false)
  assert.ok(query("[data-action=address-visitors]"))
  assert.equal(sentence(), undefined, "it would hang at a button that is no longer there")
})

test("on a phone the switches lie in the address's own sheet", async t => {
  const { show, changes } = await pane(t, { phone: true })
  await show(address(off))
  assert.equal(query("[data-action=address-visitors]"), null)
  await press("[data-action=inspect-work]")
  assert.deepEqual(Object.keys(states()), ["change_files", "apps", "browser"])
  assert.ok(query("[data-visitor-permission=apps]")!.closest("[data-work-detail]"), "no second sheet over the first")
  await press("[data-visitor-permission=apps]")
  assert.equal(states().apps, "true")
  assert.deepEqual(changes, [{ apps: true }])
})

// Row 2091: strangers at a public address.
const publicUrl = "https://cloud.example/agent-triggers/desk/"
const everybody = () => query("[data-open-to-everybody]")?.getAttribute("aria-checked")
const givenAddress = () => query("[data-public-address]")?.textContent

async function publicPane(t: TestContext, answer: (open: boolean) => Promise<Record<string, unknown>>, protocol?: number) {
  const asked: unknown[] = []
  const { show } = await pane(t, { ...(protocol ? { protocol } : {}), change: request => {
    const { open_to_everybody } = request as unknown as { open_to_everybody: boolean }
    asked.push(request)
    return answer(open_to_everybody)
  } })
  return { show, asked }
}

test("an address is closed until its owner opens it, then shows what to give away", async t => {
  let done = (_: Record<string, unknown>) => {}
  const { show, asked } = await publicPane(t, () => new Promise(resolve => { done = resolve }))
  await show(withPublicAddress({ open: false }))
  await press("[data-action=address-visitors]")
  assert.equal(everybody(), "false")
  assert.equal(givenAddress(), undefined)
  assert.match(query("[data-open-to-everybody]")!.nextElementSibling!.textContent!, /You pay for the turns/)
  await press("[data-open-to-everybody]")
  assert.equal(everybody(), "true")
  assert.equal(givenAddress(), "Getting the address…")
  assert.deepEqual(asked, [{ session_id: "s1", trigger_id: "t1", open_to_everybody: true }], "nothing else changes with it")
  await act(async () => done({ AgentTriggerUpdated: { trigger: { open_to_everybody: true, public_url: publicUrl } } }))
  await show(withPublicAddress({ open: true, url: publicUrl }))
  assert.ok(givenAddress()?.startsWith(publicUrl))
  await press("[data-open-to-everybody]")
  assert.equal(everybody(), "false")
  assert.equal(givenAddress(), undefined, "a closed address is not offered")
})

test("the address copies", async t => {
  const copied: string[] = [], before = Object.getOwnPropertyDescriptor(globalThis.navigator, "clipboard")
  Object.defineProperty(globalThis.navigator, "clipboard", { configurable: true, value: { writeText: async (text: string) => { copied.push(text) } } })
  t.after(() => { if (before) Object.defineProperty(globalThis.navigator, "clipboard", before); else delete (globalThis.navigator as { clipboard?: unknown }).clipboard })
  const { show } = await publicPane(t, async () => ({}))
  await show(withPublicAddress({ open: true, url: publicUrl }))
  await press("[data-action=address-visitors]")
  await press("[data-action=copy-public-address]")
  assert.deepEqual(copied, [publicUrl])
  assert.equal(query("[data-action=copy-public-address]")!.textContent, "Copied")
})

test("the switch goes back when Cloud or the machine refuses", async t => {
  for (const answer of [async () => { throw Error("Chariox Cloud cannot be reached") }, async () => ({ AgentTriggerUpdated: { trigger: {} } })]) await t.test(answer.toString(), async inner => {
    const { show } = await publicPane(inner, answer)
    await show(withPublicAddress({ open: false }))
    await press("[data-action=address-visitors]")
    await press("[data-open-to-everybody]")
    assert.equal(everybody(), "false")
    assert.equal(givenAddress(), undefined)
  })
})

test("a machine without Cloud says that it has no address", async t => {
  const { show } = await publicPane(t, async () => ({}))
  await show(withPublicAddress({ open: true }))
  await press("[data-action=address-visitors]")
  assert.match(givenAddress()!, /not connected to Chariox Cloud/)
})

test("an older machine would refuse the change, so it has no switch", async t => {
  for (const [protocol, expected] of [[1095, undefined], [1096, "false"]] as const) await t.test(String(protocol), async inner => {
    const { show } = await publicPane(inner, async () => ({}), protocol)
    await show(withPublicAddress({ open: false }))
    await press("[data-action=address-visitors]")
    assert.equal(everybody(), expected)
    assert.deepEqual(Object.keys(states()), ["change_files", "apps", "browser"], "the single permissions stay")
  })
})

test("an already-open public address stays visible while visitors are refused so the owner can close it", async t => {
  const closed: boolean[] = []
  const { show } = await pane(t, {
    refused: "visitors' agents can only be kept apart from your files with Claude",
    change: async (request: Record<string, any>) => {
      closed.push(request.open_to_everybody)
      return { AgentTriggerUpdated: { trigger: { open_to_everybody: request.open_to_everybody } } }
    },
  })
  await show(withPublicAddress({ open: true, url: "https://chariox.example/agent-triggers/d1/" }))
  await press("[data-action=address-visitors]")
  assert.match(sentence()!, /Only programs can use this address/)
  assert.equal(everybody(), "true", "open public switch stays visible even when visitors are refused")
  assert.deepEqual(states(), {}, "visitor permission switches remain hidden while refused")
  await press("[data-open-to-everybody]")
  assert.deepEqual(closed, [false], "owner can close the open address while visitors are refused")
})

test("toggling Open to everybody updates the switch in place without unmounting or moving keyboard focus", async t => {
  const { show } = await publicPane(t, async open => ({
    AgentTriggerUpdated: { trigger: { open_to_everybody: open, public_url: "https://chariox.example/agent-triggers/d1/" } },
  }))
  await show({
    ...withPublicAddress({ open: true, url: "https://chariox.example/agent-triggers/d1/" }),
    visitorAccess: { change_files: true, apps: false, browser: false },
  })
  await press("[data-action=address-visitors]")
  const beforeButton = document.querySelector<HTMLButtonElement>("[data-open-to-everybody]")!
  beforeButton.focus()
  assert.equal(document.activeElement, beforeButton)
  await press("[data-open-to-everybody]")
  const afterClose = document.querySelector<HTMLButtonElement>("[data-open-to-everybody]")!
  assert.equal(afterClose, beforeButton, "toggling off must not unmount/remount the Open to everybody switch")
  assert.equal(document.activeElement, beforeButton, "focus stays on Open to everybody when turned off with Change files checked")
  assert.equal(everybody(), "false")
  await press("[data-open-to-everybody]")
  const afterReopen = document.querySelector<HTMLButtonElement>("[data-open-to-everybody]")!
  assert.equal(afterReopen, beforeButton, "toggling back on keeps the same switch element")
  assert.equal(document.activeElement, beforeButton)
  assert.equal(everybody(), "true")
})

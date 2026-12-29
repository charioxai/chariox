// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { createStore, type KernelId, type KernelLink, type OutlineKernel } from "@chariox/terminal-domain"
import { uiSurfaceMinimumProtocolVersion } from "@chariox/terminal-domain/dist/ui-surface/ui-surface-minimum.js"

import { LOCAL_DAEMON_PROTOCOL_VERSION } from "@chariox/kernel-client/kernel-types"
import { OpenSoftwareUpdateContext } from "../open-surface-contexts.js"
import { ReloadNotice } from "../reload-notice.js"
import { UiSurface, uiSurfaceKernels } from "./ui-surface.js"
import { noPresence, type UiPresence } from "../ui-actions/ui-presence.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })

function makeOutlineKernel(id: string, state: "connected" | "reconnecting", protocol: number): OutlineKernel {
  return {
    id: id as KernelId,
    name: id,
    shared: false,
    connectivity: { state, protocol },
    availability: { listed: true },
    projects: [],
    roomList: { state: "ready" },
  } as unknown as OutlineKernel
}

test("Row 1466: UiSurface diffs retain/release per kernel so outline churn never tears down or re-registers unchanged or refused kernels", async t => {
  const dom = new JSDOM(`<!doctype html><html><body><div id="host"></div><div id="root"></div></body></html>`, { url: "https://chariox.test/" })
  ;(dom.window as unknown as { matchMedia?: unknown }).matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} })
  const prev = {
    window: globalThis.window,
    document: globalThis.document,
    HTMLElement: globalThis.HTMLElement,
    Element: globalThis.Element,
    Node: globalThis.Node,
    IS_REACT_ACT_ENVIRONMENT: (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT,
  }
  Object.assign(globalThis, {
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    Element: dom.window.Element,
    Node: dom.window.Node,
    IS_REACT_ACT_ENVIRONMENT: true,
  })
  const root = createRoot(dom.window.document.getElementById("root")!)
  const errorSpy = t.mock.method(console, "error", () => {})
  const debugSpy = t.mock.method(console, "debug", () => {})
  t.after(async () => {
    await act(async () => { root.unmount() })
    dom.window.close()
    Object.assign(globalThis, prev)
  })

  const registers = new Map<string, number>()
  const unregisters = new Map<string, number>()
  const navigator = {
    roomNotice: createStore<string | null>(null),
    openViewLink(kernelId: KernelId): KernelLink {
      return {
        openUiSurface: async () => "sub-1",
        onEvent: () => () => {},
        send: async (req: Record<string, unknown>) => {
          if ("RegisterUiSurface" in req) {
            registers.set(kernelId, (registers.get(kernelId) ?? 0) + 1)
            if (kernelId === "l22-c0") {
              const err = Object.assign(new Error("ui_action_mismatch on app.open"), { code: "ui_action_mismatch" })
              throw err
            }
            return { UiSurfaceRegistered: { surface_id: `uis-${kernelId}` } }
          }
          if ("UnregisterUiSurface" in req) {
            unregisters.set(kernelId, (unregisters.get(kernelId) ?? 0) + 1)
            return {}
          }
          return {}
        },
        close: async () => {},
      } as unknown as KernelLink
    },
  }

  const host = dom.window.document.getElementById("host")!
  const presence = createStore<UiPresence>(noPresence)
  const renderWith = async (outline: OutlineKernel[]) => {
    await act(async () => {
      root.render(
        <UiSurface
          panelShows={createStore(null)}
          host={host}
          navigator={navigator}
          outline={outline}
          enabled={true}
          context={null}
          snapshot={null}
          presence={presence}
        />,
      )
    })
    await settle()
  }

  // Initial outline: a kernel of the minimum protocol with another catalogue (refuses RegisterUiSurface) + healthy kernel A
  await renderWith([
    makeOutlineKernel("l22-c0", "connected", uiSurfaceMinimumProtocolVersion),
    makeOutlineKernel("l22-a", "connected", uiSurfaceMinimumProtocolVersion),
  ])
  assert.equal(registers.get("l22-c0"), 1)
  assert.equal(registers.get("l22-a"), 1)
  assert.equal(unregisters.get("l22-a") ?? 0, 0)

  // Outline churn: kernel B connects, then disconnects, then outline reorders.
  await renderWith([
    makeOutlineKernel("l22-a", "connected", uiSurfaceMinimumProtocolVersion),
    makeOutlineKernel("l22-c0", "connected", uiSurfaceMinimumProtocolVersion),
    makeOutlineKernel("l22-b", "connected", uiSurfaceMinimumProtocolVersion),
  ])
  await renderWith([
    makeOutlineKernel("l22-c0", "connected", uiSurfaceMinimumProtocolVersion),
    makeOutlineKernel("l22-a", "connected", uiSurfaceMinimumProtocolVersion),
  ])
  // Even if l22-c0 briefly drops and reconnects at the same protocol, it must not re-register or re-log!
  await renderWith([
    makeOutlineKernel("l22-c0", "reconnecting", uiSurfaceMinimumProtocolVersion),
    makeOutlineKernel("l22-a", "connected", uiSurfaceMinimumProtocolVersion),
  ])
  await renderWith([
    makeOutlineKernel("l22-c0", "connected", uiSurfaceMinimumProtocolVersion),
    makeOutlineKernel("l22-a", "connected", uiSurfaceMinimumProtocolVersion),
  ])

  assert.equal(registers.get("l22-c0"), 1, "refused C0 kernel must register only once across outline churn and reconnect at same protocol")
  assert.equal(registers.get("l22-a"), 1, "unchanged healthy kernel A must never be torn down or re-registered when other kernels change")
  assert.equal(unregisters.get("l22-a") ?? 0, 0, "unchanged healthy kernel A must never be unregistered")
  assert.equal(registers.get("l22-b"), 1, "newly added kernel B registered once")
  assert.equal(unregisters.get("l22-b"), 1, "removed kernel B unregistered once")

  const registerFailLogs = [...errorSpy.mock.calls, ...debugSpy.mock.calls]
    .map(c => c.arguments.map(String).join(" "))
    .filter(line => line.includes("ui_surface_register_failed"))
  assert.equal(registerFailLogs.length, 1, `expected exactly 1 ui_surface_register_failed log, got ${registerFailLogs.length}`)
})

const kernel = (id: string, protocol: number): OutlineKernel => ({ id: id as KernelId, connectivity: { state: "connected", protocol } }) as unknown as OutlineKernel

test("a kernel before 1099 holds another shell catalogue, so the tab never registers with it", () => {
  assert.deepEqual(uiSurfaceKernels([kernel("landing-17", 1023), kernel("v0.1.0", 1051), kernel("row-2204", 1099)]), ["row-2204"])
})

test("Row 2572: ui_action_mismatch auto-reloads once (guarded against loops), respects typing drafts, and shows a persistent Reload notice", async t => {
  const dom = new JSDOM(`<!doctype html><html><body><div class="shell" id="host"><textarea data-prompt-input></textarea><div id="root"></div></div></body></html>`, { url: "https://chariox.test/" })
  ;(dom.window as unknown as { matchMedia?: unknown }).matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} })
  const prev = {
    window: globalThis.window,
    document: globalThis.document,
    HTMLElement: globalThis.HTMLElement,
    Element: globalThis.Element,
    Node: globalThis.Node,
    IS_REACT_ACT_ENVIRONMENT: (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT,
  }
  Object.assign(globalThis, {
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    Element: dom.window.Element,
    Node: dom.window.Node,
    IS_REACT_ACT_ENVIRONMENT: true,
  })
  const root = createRoot(dom.window.document.getElementById("root")!)
  t.mock.method(console, "error", () => {})
  t.mock.method(console, "debug", () => {})
  t.after(async () => {
    await act(async () => { root.unmount() })
    dom.window.close()
    Object.assign(globalThis, prev)
  })

  const newerMachine = LOCAL_DAEMON_PROTOCOL_VERSION + 1
  const updates: KernelId[] = []
  let rejectMismatch = true
  let reloads = 0
  const eventListeners = new Set<(event: import("@chariox/terminal-domain").KernelEventRecord) => void>()
  const statusListeners = new Set<(status: import("@chariox/terminal-domain").KernelLinkStatus) => void>()
  let linkStatus: import("@chariox/terminal-domain").KernelLinkStatus = { state: "ready", protocol: newerMachine }
  const navigator = {
    roomNotice: createStore<string | null>(null),
    openViewLink(): KernelLink {
      return {
        openUiSurface: async () => "sub-1",
        status: () => linkStatus,
        onStatus: (listener: (status: import("@chariox/terminal-domain").KernelLinkStatus) => void) => {
          statusListeners.add(listener)
          return () => { statusListeners.delete(listener) }
        },
        onEvent: (listener: (event: import("@chariox/terminal-domain").KernelEventRecord) => void) => {
          eventListeners.add(listener)
          return () => { eventListeners.delete(listener) }
        },
        send: async (req: Record<string, unknown>) => {
          if ("RegisterUiSurface" in req) {
            if (rejectMismatch) {
              throw Object.assign(new Error("settings.open: input schema differs; reload the page"), { code: "ui_action_mismatch" })
            }
            return { UiSurfaceRegistered: { surface_id: "uis-studio" } }
          }
          return {}
        },
        close: async () => {},
      } as unknown as KernelLink
    },
  }
  const host = dom.window.document.getElementById("host")!
  const promptInput = dom.window.document.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const guardKey = `chariox:ui-surface-mismatch-reload:studio:${newerMachine}`
  const renderOnce = async (protocol = newerMachine) => {
    await act(async () => {
      root.render(
        <OpenSoftwareUpdateContext.Provider value={id => updates.push(id)}>
          <UiSurface
            ReloadNotice={ReloadNotice}
            panelShows={createStore(null)}
            host={host}
            navigator={navigator}
            outline={[makeOutlineKernel("studio", "connected", protocol)]}
            enabled={true}
            context={null}
            snapshot={null}
            presence={createStore<UiPresence>(noPresence)}
            onReloadPage={() => { reloads += 1 }}
          />
        </OpenSoftwareUpdateContext.Provider>,
      )
    })
    await settle()
  }

  // The page just loaded. A preceding release of the kernel rejects settings.open.
  linkStatus = { state: "ready", protocol: LOCAL_DAEMON_PROTOCOL_VERSION - 1 }
  await renderOnce(linkStatus.protocol!)
  const machineNotice = dom.window.document.querySelector("[data-reload-notice]")!
  assert.ok(machineNotice, "mismatch notice must render in dedicated notice row")
  assert.equal(dom.window.document.querySelector(".toast"), null, "mismatch notice must not render as an overlaying .toast")
  assert.equal(reloads, 0, "an older machine cannot be fixed by reloading this page")
  assert.doesNotMatch(machineNotice.textContent ?? "", /reload/i)
  assert.match(machineNotice.textContent ?? "", /update.*studio/i)
  assert.equal(machineNotice.querySelector("[data-action='shell.reload']"), null)
  const update = machineNotice.querySelector<HTMLButtonElement>("[data-action='settings.open']")!
  await act(async () => update.click())
  assert.deepEqual(updates, ["studio"])

  // Equal protocol numbers cannot explain a catalogue disagreement.
  await act(async () => root.render(null))
  linkStatus = { state: "ready", protocol: LOCAL_DAEMON_PROTOCOL_VERSION }
  await renderOnce(LOCAL_DAEMON_PROTOCOL_VERSION)
  const unknown = dom.window.document.querySelector("[data-reload-notice]")!
  assert.ok(unknown, "catalogue disagreement notice must render in dedicated notice row")
  assert.equal(dom.window.document.querySelector(".toast"), null, "mismatch notice must not render as an overlaying .toast")
  assert.match(unknown.textContent ?? "", /studio.*different versions/i)
  assert.doesNotMatch(unknown.textContent ?? "", /reload|update|older|newer/i)
  assert.equal(reloads, 0)

  await act(async () => root.render(null))
  linkStatus = { state: "ready", protocol: newerMachine }
  // 1) Active draft in prompt bar: never yank the page with auto-reload, show the Reload notice right away.
  promptInput.value = "open sheets"
  await renderOnce()
  assert.equal(reloads, 0, "must not auto-reload while the person has an unsent prompt draft")
  assert.equal(dom.window.sessionStorage.getItem(guardKey), null)
  const draftNotice = dom.window.document.querySelector("[data-reload-notice]")
  assert.ok(draftNotice, "mismatch notice must show while draft suppresses auto-reload")
  assert.equal(dom.window.document.querySelector(".toast"), null, "Reload notice must not render as an overlaying .toast")
  assert.match(draftNotice.textContent ?? "", /page is older than studio.*Reload/i)
  const reloadBtn = draftNotice.querySelector<HTMLButtonElement>("button[data-action='shell.reload']")
  assert.ok(reloadBtn, "notice must include a Reload button")
  await act(async () => { reloadBtn.click() })
  assert.equal(reloads, 1, "clicking Reload triggers onReloadPage")

  // 2) Active calls (full-screen CallScreen/PhoneInCall AND compact desktop call dock/banner) suppress auto-reload even with empty prompt.
  for (const [label, html] of [
    ["full-screen CallScreen + PhoneInCall", `<dialog class="call-layer" open><div data-phone-incall="call-1" data-call-state="active"></div></dialog>`],
    ["compact desktop call dock", `<div data-person-call-dock-layer popover="manual"><div data-person-call-banner="call-2" data-call-banner-mode="compact"></div></div>`],
  ] as const) {
    await act(async () => { root.render(null) })
    await settle()
    promptInput.value = ""
    reloads = 0
    const callFixture = dom.window.document.createElement("div")
    callFixture.innerHTML = html
    dom.window.document.body.appendChild(callFixture)
    await renderOnce()
    assert.equal(reloads, 0, `${label} must suppress automatic reload`)
    assert.equal(dom.window.sessionStorage.getItem(guardKey), null, `${label} must not consume the idle reload guard`)
    assert.ok(dom.window.document.querySelector("[data-reload-notice] button[data-action='shell.reload']"), `${label} must still show the Reload notice`)
    callFixture.remove()
  }

  // Unmount to simulate a fresh page load with no draft or call.
  await act(async () => { root.render(null) })
  await settle()
  promptInput.value = ""
  reloads = 0

  // 3) Fresh idle tab: auto-reloads ONCE and records sessionStorage guard.
  await renderOnce()
  assert.equal(reloads, 1, "idle stale page auto-reloads once")
  assert.equal(dom.window.sessionStorage.getItem(guardKey), "1")

  // 4) Simulated reload where server still serves old bundle: must NOT reload-loop; shows persistent Reload notice.
  await act(async () => { root.render(null) })
  await settle()
  await renderOnce()
  assert.equal(reloads, 1, "second mount with guard set must not reload-loop")
  const fallbackNotice = dom.window.document.querySelector("[data-reload-notice]")
  assert.ok(fallbackNotice, "persistent Reload notice must show when mismatch remains after auto-reload")
  assert.match(fallbackNotice.textContent ?? "", /reload/i)
  assert.ok(fallbackNotice.querySelector("button[data-action='shell.reload']"))

  // 5) Relay disconnect/reconnect while the same mismatch persists must keep the reload guard and never reload again.
  await act(async () => {
    linkStatus = { state: "reconnecting", reason: "relay blip" }
    for (const listener of [...statusListeners]) listener(linkStatus)
    linkStatus = { state: "ready", protocol: newerMachine }
    for (const listener of [...statusListeners]) listener(linkStatus)
    for (const listener of [...eventListeners]) listener({ event: "transport_reconnect_completed" } as never)
  })
  await settle()
  assert.equal(reloads, 1, "reconnect while mismatch persists must NOT clear guard or auto-reload again")
  assert.equal(dom.window.sessionStorage.getItem(guardKey), "1", "reload guard stays set until registration succeeds")

  // 6) After page/kernel match (protocol upgrade + successful RegisterUiSurface), notice and guard clear.
  rejectMismatch = false
  await renderOnce(LOCAL_DAEMON_PROTOCOL_VERSION)
  assert.equal(dom.window.document.querySelector("[data-reload-notice]"), null, "notice clears once surface registers")
  assert.equal(dom.window.sessionStorage.getItem(guardKey), null, "reload guard clears once surface registers")
})

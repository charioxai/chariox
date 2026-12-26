// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { createStore, type KernelId, type KernelLink, type OutlineKernel } from "@chariox/terminal-domain"
import { uiSurfaceMinimumProtocolVersion } from "@chariox/terminal-domain/dist/ui-surface/ui-surface-minimum.js"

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

  let rejectMismatch = true
  let reloads = 0
  const navigator = {
    roomNotice: createStore<string | null>(null),
    openViewLink(): KernelLink {
      return {
        openUiSurface: async () => "sub-1",
        onEvent: () => () => {},
        send: async (req: Record<string, unknown>) => {
          if ("RegisterUiSurface" in req) {
            if (rejectMismatch) {
              throw Object.assign(new Error("app.open: input schema differs; reload the page"), { code: "ui_action_mismatch" })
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
  const guardKey = `chariox:ui-surface-mismatch-reload:studio:${uiSurfaceMinimumProtocolVersion}`
  const renderOnce = async (protocol = uiSurfaceMinimumProtocolVersion) => {
    await act(async () => {
      root.render(
        <UiSurface
          panelShows={createStore(null)}
          host={host}
          navigator={navigator}
          outline={[makeOutlineKernel("studio", "connected", protocol)]}
          enabled={true}
          context={null}
          snapshot={null}
          presence={createStore<UiPresence>(noPresence)}
          onReloadPage={() => { reloads += 1 }}
        />,
      )
    })
    await settle()
  }

  // 1) Active draft in prompt bar: never yank the page with auto-reload, show the Reload notice right away.
  promptInput.value = "open sheets"
  await renderOnce()
  assert.equal(reloads, 0, "must not auto-reload while the person has an unsent prompt draft")
  assert.equal(dom.window.sessionStorage.getItem(guardKey), null)
  const draftToast = dom.window.document.querySelector(".toast")
  assert.ok(draftToast, "mismatch notice must show while draft suppresses auto-reload")
  assert.match(draftToast.textContent ?? "", /studio.*different versions.*Reload/i)
  const reloadBtn = draftToast.querySelector<HTMLButtonElement>("button[data-action='shell.reload']")
  assert.ok(reloadBtn, "notice must include a Reload button")
  await act(async () => { reloadBtn.click() })
  assert.equal(reloads, 1, "clicking Reload triggers onReloadPage")

  // Unmount to simulate a fresh page load with no draft.
  await act(async () => { root.render(null) })
  await settle()
  promptInput.value = ""
  reloads = 0

  // 2) Fresh idle tab: auto-reloads ONCE and records sessionStorage guard.
  await renderOnce()
  assert.equal(reloads, 1, "idle stale page auto-reloads once")
  assert.equal(dom.window.sessionStorage.getItem(guardKey), "1")

  // 3) Simulated reload where server still serves old bundle: must NOT reload-loop; shows persistent Reload notice.
  await act(async () => { root.render(null) })
  await settle()
  await renderOnce()
  assert.equal(reloads, 1, "second mount with guard set must not reload-loop")
  const fallbackToast = dom.window.document.querySelector(".toast")
  assert.ok(fallbackToast, "persistent Reload notice must show when mismatch remains after auto-reload")
  assert.match(fallbackToast.textContent ?? "", /reload/i)
  assert.ok(fallbackToast.querySelector("button[data-action='shell.reload']"))

  // 4) After page/kernel match (protocol upgrade + successful RegisterUiSurface), notice and guard clear.
  rejectMismatch = false
  await renderOnce(uiSurfaceMinimumProtocolVersion + 1)
  assert.equal(dom.window.document.querySelector(".toast"), null, "notice clears once surface registers")
  assert.equal(dom.window.sessionStorage.getItem(guardKey), null, "reload guard clears once surface registers")
})
